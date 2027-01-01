//! Opt-in project sharing. The local MCP always reads its own store.
//! The Rex forward is a private, single-peer transport, not an HTTP admin endpoint.
use crate::rex_tty::normalize_store_path;
use aidememo_core::{
    AideMemo, AideMemoError, Config, FactInput, FactListOpts, FactType,
    privacy::{contains_local_secret, screen_fact_content},
    time::current_epoch_ms,
    types::{FactId, FactRecord},
};
use anyhow::{Context, Result, ensure};
use bpaf::*;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs::{self, File},
    io::{Read, Write},
    os::unix::{
        fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    time::Duration,
};

const LIMIT: usize = 4 * 1024 * 1024;
const IMPORT_TAG: &str = "rex-shared";
const INTERVAL: u64 = 30;

#[derive(Debug, Clone, Bpaf)]
pub enum ShareSub {
    /// List projects, last exchange and the current pane's sharing status
    #[bpaf(command("status"))]
    Status,
    /// Configure a single trusted peer. Repeat --source for each registered workspace.
    #[bpaf(command("setup"))]
    Setup {
        #[bpaf(long("role"), argument("primary|client"))]
        role: String,
        #[bpaf(long("source"), argument("PROJECT"), many)]
        sources: Vec<String>,
        /// Also exchange ordinary notes, claims, errors and patterns
        #[bpaf(long("include-notes"), switch)]
        include_notes: bool,
    },
    /// Run the primary listener or the reconnecting client
    #[bpaf(command("run"))]
    Run,
    /// Exchange approved projects once from the client
    #[bpaf(command("sync"))]
    Sync,
    /// Suspend transfers without changing local memory
    #[bpaf(command("pause"))]
    Pause,
    /// Resume transfers
    #[bpaf(command("resume"))]
    Resume,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Policy {
    projects: BTreeSet<String>,
    include_notes: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    store: PathBuf,
    role: String,
    policy: Policy,
    paused: bool,
}

impl Policy {
    fn permits(&self, project: &str, kind: FactType) -> bool {
        self.projects.contains(project)
            && (matches!(
                kind,
                FactType::Decision | FactType::Lesson | FactType::Convention
            ) || self.include_notes
                && matches!(
                    kind,
                    FactType::Note | FactType::Claim | FactType::Pattern | FactType::Error
                ))
    }

    fn common(&self, peer: &Self) -> Result<Self> {
        let projects: BTreeSet<_> = self
            .projects
            .intersection(&peer.projects)
            .cloned()
            .collect();
        ensure!(!projects.is_empty(), "no common project");
        Ok(Self {
            projects,
            include_notes: self.include_notes && peer.include_notes,
        })
    }
}

impl Settings {
    fn validate(&self, store: &Path, config: &Config) -> Result<()> {
        ensure!(
            self.store == store && store.is_file(),
            "incorrect or missing store"
        );
        ensure!(
            matches!(self.role.as_str(), "primary" | "client"),
            "expected primary or client"
        );
        ensure!(
            !self.policy.projects.is_empty(),
            "at least one --source is required"
        );
        for name in &self.policy.projects {
            ensure!(
                !name.is_empty()
                    && name.trim() == name
                    && !name.contains(['|', '*'])
                    && !name.eq_ignore_ascii_case("global")
                    && !name.starts_with("rex-")
                    && config
                        .projects
                        .get(name)
                        .and_then(|p| p.workspace.as_ref())
                        .is_some_and(|root| root.is_absolute())
                    && config
                        .project_path(name)
                        .is_some_and(|p| normalize_store_path(&p) == store),
                "expected a registered workspace on this store: {name}"
            );
        }
        Ok(())
    }
}

// A deliberately small wire type. Entity summaries, sessions, source paths,
// actor credentials, links, pins and the pending review queue never cross.
#[derive(Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct Item {
    project: String,
    kind: FactType,
    content: String,
    observed_at: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    replaces: Vec<String>,
}

// The digest describes the approved wire payload only. Never send local IDs,
// old text, or the fingerprints of unshared intermediate revisions.
fn version(project: &str, kind: FactType, content: &str, observed_at: u64) -> Result<String> {
    use std::fmt::Write;
    let hash = Sha256::digest(serde_json::to_vec(&(project, kind, content, observed_at))?);
    let mut hex = String::with_capacity(64);
    for byte in hash {
        write!(hex, "{byte:02x}")?;
    }
    Ok(hex)
}

fn source_filter(policy: &Policy) -> String {
    policy
        .projects
        .iter()
        .cloned()
        .collect::<Vec<_>>()
        .join("|")
}

fn replica_version(f: &FactRecord) -> Result<Option<String>> {
    if f.superseded_at.is_some()
        || f.pinned
        || f.source.is_some()
        || f.actor_id.is_some()
        || !f.entity_ids.is_empty()
        || f.tags.len() != 2
        || !f.tags.iter().any(|t| t == IMPORT_TAG)
        || f.updated_at != f.created_at
    {
        return Ok(None);
    }
    let (Some(project), Some(at)) = (f.source_id.as_deref(), f.observed_at) else {
        return Ok(None);
    };
    let key = version(project, f.fact_type, &f.content, at)?;
    Ok(f.tags
        .contains(&format!("rex-version:{key}"))
        .then_some(key))
}

fn eligible(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= 16384 && !contains_local_secret(text)
}

fn snapshot(
    wiki: &AideMemo,
    config: &Config,
    policy: &Policy,
    enabled: bool,
    versions: &mut BTreeMap<String, String>,
) -> Result<Vec<Item>> {
    let mut current = Vec::new();
    let mut parents: HashMap<FactId, Vec<FactRecord>> = HashMap::new();
    for f in wiki.fact_list(FactListOpts {
        source_id: Some(source_filter(policy)),
        current_only: !enabled,
        limit: None,
        ..Default::default()
    })? {
        let Some(project) = f.source_id.clone() else {
            continue;
        };
        if !policy.permits(&project, f.fact_type)
            || f.tags.iter().any(|tag| {
                [IMPORT_TAG, "private", "local-only", "no-share"]
                    .iter()
                    .any(|v| tag.eq_ignore_ascii_case(v))
            })
            || !eligible(&f.content)
        {
            continue;
        }
        if f.superseded_at.is_some() {
            if let Some(next) = f.superseded_by {
                parents.entry(next).or_default().push(f);
            }
        } else {
            current.push((project, f));
        }
    }
    let mut items = Vec::new();
    for (project, f) in current {
        let content = screen_fact_content(f.content, &config.privacy)?;
        if !eligible(&content) {
            continue;
        }
        let observed_at = f.observed_at.unwrap_or(f.created_at);
        let mut replaces = Vec::new();
        if enabled {
            let key = version(&project, f.fact_type, &content, observed_at)?;
            versions.insert(f.id.to_string(), key.clone());
            // Follow only eligible, same-project links, including offline hops.
            // Removing visited edges bounds the work even on malformed histories.
            let mut stack = vec![f.id];
            while let Some(id) = stack.pop() {
                for old in parents.remove(&id).unwrap_or_default() {
                    if old.source_id.as_ref() != Some(&project) {
                        continue;
                    }
                    stack.push(old.id);
                    if let Some(sent) = versions.get(&old.id.to_string())
                        && *sent != key
                        && *sent
                            == version(
                                &project,
                                old.fact_type,
                                &old.content,
                                old.observed_at.unwrap_or(old.created_at),
                            )?
                    {
                        replaces.push(sent.clone());
                    }
                }
            }
            replaces.sort();
            replaces.dedup();
        }
        items.push(Item {
            project,
            kind: f.fact_type,
            content,
            observed_at,
            replaces,
        });
    }
    Ok(items)
}

fn apply(wiki: &AideMemo, policy: &Policy, items: Vec<Item>, enabled: bool) -> Result<usize> {
    let mut inputs = Vec::with_capacity(items.len());
    let mut changes = Vec::new();
    let mut claimed = HashSet::new();
    for item in items {
        ensure!(
            policy.permits(&item.project, item.kind) && eligible(&item.content),
            "invalid shared memory"
        );
        let mut tags = vec![IMPORT_TAG.into()];
        if enabled {
            let key = version(&item.project, item.kind, &item.content, item.observed_at)?;
            tags.push(format!("rex-version:{key}"));
            for prior in &item.replaces {
                ensure!(
                    prior.len() == 64
                        && prior.bytes().all(|b| b.is_ascii_hexdigit())
                        && *prior != key
                        && claimed.insert(prior.clone()),
                    "invalid replacement"
                );
            }
            if !item.replaces.is_empty() {
                changes.push((inputs.len(), key, item.replaces));
            }
        } else {
            ensure!(item.replaces.is_empty(), "unnegotiated replacement");
        }
        inputs.push(FactInput {
            content: item.content,
            fact_type: Some(item.kind),
            source_id: Some(item.project),
            tags: Some(tags),
            observed_at: Some(item.observed_at),
            ..Default::default()
        });
    }
    // Insert the complete screened batch first. Replaying after a crash is
    // safe: dedup preserves IDs and only current, unchanged imports can move.
    let ids = wiki.fact_add_many(inputs)?;
    if changes.is_empty() {
        return Ok(0);
    }
    let mut replicas = HashMap::new();
    for f in wiki.fact_list(FactListOpts {
        source_id: Some(source_filter(policy)),
        current_only: true,
        limit: None,
        ..Default::default()
    })? {
        if let Some(key) = replica_version(&f)?
            && policy.permits(f.source_id.as_deref().unwrap_or_default(), f.fact_type)
        {
            replicas.insert(key, f);
        }
    }
    let mut count = 0;
    for (index, key, predecessors) in changes {
        let Some(new) = replicas.get(&key) else {
            continue;
        };
        if ids.get(index) != Some(&new.id) {
            continue;
        }
        for prior in predecessors {
            if let Some(old) = replicas.get(&prior)
                && old.source_id == new.source_id
                && wiki.supersede_if_unchanged(old, new)?
            {
                count += 1;
            }
        }
    }
    Ok(count)
}

fn send(stream: &mut UnixStream, value: &impl Serialize) -> Result<()> {
    let buf = serde_json::to_vec(value)?;
    ensure!(buf.len() <= LIMIT, "project exchange exceeds 4 MiB");
    stream.write_all(&(buf.len() as u32).to_be_bytes())?;
    stream.write_all(&buf)?;
    Ok(())
}

fn receive<T: DeserializeOwned>(stream: &mut UnixStream) -> Result<T> {
    let mut size = [0; 4];
    stream.read_exact(&mut size)?;
    let length = u32::from_be_bytes(size) as usize;
    ensure!(length <= LIMIT, "oversized project exchange");
    let mut data = vec![0; length];
    stream.read_exact(&mut data)?;
    Ok(serde_json::from_slice(&data)?)
}

fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().context("no parent")?)?;
    serde_json::to_writer(&mut tmp, value)?;
    tmp.persist(path)?;
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct Hello {
    #[serde(default)]
    replacements: bool,
    version: u8,
    policy: Policy,
    received: Option<[u8; 32]>,
}

#[derive(Serialize, Deserialize, Default)]
struct Receipt {
    #[serde(default)]
    sent_versions: BTreeMap<String, String>,
    #[serde(default)]
    replacements: bool,
    #[serde(default)]
    superseded: usize,
    received: Option<[u8; 32]>,
    at_ms: u64,
    include_notes: bool,
    sent: usize,
    accepted: usize,
    projects: BTreeSet<String>,
}

fn exchange(mut stream: UnixStream, dir: &Path, cfg: &Config, settings: &Settings) -> Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(8)))?;
    stream.set_write_timeout(Some(Duration::from_secs(8)))?;
    ensure!(!settings.paused, "sharing paused");
    let is_server = settings.role == "primary";
    let path = dir.join("receipt.json");
    let last: Receipt = if path.exists() {
        serde_json::from_slice(&fs::read(&path)?)?
    } else {
        Receipt::default()
    };
    let hello = Hello {
        replacements: true,
        version: 1,
        policy: settings.policy.clone(),
        received: last.received,
    };
    if !is_server {
        send(&mut stream, &hello)?;
    }
    let peer: Hello = receive(&mut stream)?;
    ensure!(peer.version == 1, "incompatible project sharing version");
    let policy = settings.policy.common(&peer.policy)?;
    if is_server {
        send(
            &mut stream,
            &Hello {
                policy: policy.clone(),
                ..hello
            },
        )?;
    }
    let wiki = AideMemo::open(&settings.store, cfg.clone())?;
    let mut sent_versions = last.sent_versions;
    let items = snapshot(&wiki, cfg, &policy, peer.replacements, &mut sent_versions)?;
    let digest = Some(Sha256::digest(serde_json::to_vec(&items)?).into());
    let outgoing = (peer.received != digest).then_some(items);
    let sent = outgoing.as_ref().map_or(0, Vec::len);
    if !is_server {
        send(&mut stream, &outgoing)?;
    }
    let incoming: Option<Vec<Item>> = receive(&mut stream)?;
    let accepted = incoming.as_ref().map_or(0, Vec::len);
    let mut superseded = 0;
    let received = if let Some(items) = incoming {
        let hash = Some(Sha256::digest(serde_json::to_vec(&items)?).into());
        superseded = apply(&wiki, &policy, items, peer.replacements)?;
        hash
    } else {
        last.received
    };
    if is_server {
        send(&mut stream, &outgoing)?;
        ensure!(receive::<bool>(&mut stream)?, "missing acknowledgement");
    } else {
        send(&mut stream, &true)?;
    }
    write_json(
        &path,
        &Receipt {
            sent_versions,
            replacements: peer.replacements,
            superseded,
            received,
            at_ms: current_epoch_ms(),
            include_notes: policy.include_notes,
            sent,
            accepted,
            projects: policy.projects,
        },
    )
}

fn directory() -> Result<PathBuf> {
    let home = super::rex_home_dir()?;
    let dir = home.join(".aidememo/rex-share");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    let m = dir.symlink_metadata()?;
    ensure!(
        m.is_dir() && m.mode() & 0o077 == 0 && m.uid() == home.metadata()?.uid(),
        "expected a private project share directory"
    );
    Ok(dir)
}

fn lock(dir: &Path, name: &str) -> Result<File> {
    let guard = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(name))?;
    guard.try_lock().context("project sharing is busy")?;
    Ok(guard)
}
fn settings(dir: &Path, store: &Path, cfg: &Config) -> Result<Settings> {
    let data: Settings = serde_json::from_slice(
        &fs::read(dir.join("config.json")).context("run rex share setup first")?,
    )?;
    data.validate(store, cfg)?;
    Ok(data)
}

fn sync(dir: &Path, store: &Path, server: Option<UnixStream>) -> Result<()> {
    let _lock = lock(dir, "exchange.lock")?;
    let cfg = Config::load()?;
    let cfg_share = settings(dir, store, &cfg)?;
    ensure!(
        server.is_some() == (cfg_share.role == "primary"),
        "sync must run on the client"
    );
    ensure!(!cfg_share.paused, "sharing paused");
    let stream = if let Some(stream) = server {
        stream
    } else {
        let path = dir.join("peer.sock");
        let meta = path.symlink_metadata().context("waiting for Rex forward")?;
        ensure!(
            meta.file_type().is_socket()
                && meta.uid() == dir.metadata()?.uid()
                && meta.mode() & 0o077 == 0,
            "expected a private Rex socket"
        );
        UnixStream::connect(path)?
    };
    exchange(stream, dir, &cfg, &cfg_share)
}

fn supervise(dir: &Path, store: &Path, primary: bool) -> Result<()> {
    let _lock = lock(dir, "service.lock")?;
    if primary {
        let socket = dir.join("primary.sock");
        if let Ok(meta) = socket.symlink_metadata() {
            ensure!(
                meta.file_type().is_socket() && UnixStream::connect(&socket).is_err(),
                "primary socket already in use"
            );
            fs::remove_file(&socket)?;
        }
        let listener = UnixListener::bind(&socket)?;
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
        for stream in listener.incoming() {
            if sync(dir, store, Some(stream?)).is_err() {
                tracing::debug!("project exchange incomplete");
            }
        }
    } else {
        loop {
            if sync(dir, store, None).is_err() {
                tracing::debug!("project exchange unavailable, will retry");
            }
            std::thread::sleep(Duration::from_secs(INTERVAL));
        }
    }
    Ok(())
}

fn status(dir: &Path, data: &Settings, config: &Config) -> Result<Value> {
    let file = dir.join("receipt.json");
    let receipt: Receipt = if file.exists() {
        serde_json::from_slice(&fs::read(file)?)?
    } else {
        Receipt::default()
    };
    let age = (receipt.at_ms > 0).then(|| current_epoch_ms().saturating_sub(receipt.at_ms) / 1000);
    let fresh = age.is_some_and(|s| s < INTERVAL * 3);
    let current = crate::rex_tty::env_nonempty("AIDEMEMO_SOURCE_ID")
        .and_then(|v| aidememo_core::types::primary_write_source_id(Some(&v)))
        .or_else(|| super::resolve_rex_scope(&data.store, config).write_source_id);
    let selected = current
        .as_ref()
        .is_some_and(|p| data.policy.projects.contains(p));
    let matched = selected
        && current
            .as_ref()
            .is_some_and(|p| receipt.projects.contains(p));
    let running = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("service.lock"))?;
    let running = match running.try_lock() {
        Ok(()) => false,
        Err(fs::TryLockError::WouldBlock) => true,
        Err(e) => anyhow::bail!(e),
    };
    Ok(json!({
        "configured":true, "role":data.role, "paused":data.paused, "running":running,
        "projects":data.policy.projects, "include_notes":data.policy.include_notes,
        "current_project":current, "selected":selected, "matched":matched,
        "last_exchange_ms":receipt.at_ms, "age_seconds":age,
        "recent_exchange":fresh && !data.paused, "last_projects":receipt.projects,
        "replacements":receipt.replacements,"superseded":receipt.superseded,
        "last_include_notes":receipt.include_notes, "sent":receipt.sent, "accepted":receipt.accepted
    }))
}

fn execute(sub: ShareSub, store: &Path, config: &Config) -> Result<Value> {
    let dir = directory()?;
    let path = dir.join("config.json");
    let store = normalize_store_path(store);
    if matches!(sub, ShareSub::Status) && !path.exists() {
        return Ok(json!({"configured":false}));
    }
    match sub {
        ShareSub::Setup {
            role,
            sources,
            include_notes,
        } => {
            let _guard = lock(&dir, "exchange.lock")?;
            let mut data = Settings {
                store: store.clone(),
                role,
                policy: Policy {
                    projects: sources.into_iter().collect(),
                    include_notes,
                },
                paused: false,
            };
            data.validate(&store, config)?;
            if path.exists() {
                let existing: Settings = serde_json::from_slice(&fs::read(&path)?)?;
                data.paused = existing.paused;
                ensure!(
                    existing.store == data.store && existing.role == data.role,
                    "share identity changed, stop and move the previous configuration first"
                );
            }
            write_json(&path, &data)?;
        }
        ShareSub::Pause | ShareSub::Resume => {
            let _guard = lock(&dir, "exchange.lock")?;
            let mut data = settings(&dir, &store, config)?;
            data.paused = matches!(sub, ShareSub::Pause);
            write_json(&path, &data)?;
        }
        ShareSub::Run => supervise(
            &dir,
            &store,
            settings(&dir, &store, config)?.role == "primary",
        )?,
        ShareSub::Sync => sync(&dir, &store, None)?,
        ShareSub::Status => {}
    }
    status(&dir, &settings(&dir, &store, config)?, config)
}

pub(super) fn run(sub: ShareSub, store: &Path, config: &Config) -> Result<String, AideMemoError> {
    let value = execute(sub, store, config)
        .map_err(|e| crate::cmd::internal_err("Rex project sharing", e))?;
    crate::to_pretty_json(&value, "rex share")
}
