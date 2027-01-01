//! Private, scoped review queue. No terminal capture or implicit commits.
use super::{MemorySub, capture, directory, env_nonempty, topology};
use aidememo_core::{
    AideMemo, Config, FactInput, FactType, privacy::screen_fact_content, time::current_epoch_ms,
    types::primary_write_source_id,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
};

#[derive(Serialize, Deserialize)]
struct Suggestion {
    id: ulid::Ulid,
    store: std::path::PathBuf,
    source_id: String,
    actor_id: Option<String>,
    created_at: u64,
    fact_type: FactType,
    summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reference: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    git_head: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pane: Option<String>,
}

// A checkout revision is a location hint, never proof of the decision.
// Resolve only the registered project and avoid inheriting Git redirections.
fn checkout_head(config: &Config, store: &Path, source: &str) -> Option<String> {
    use crate::cmd::project::{workspace_source, workspace_source_at};
    if workspace_source(config, store).as_deref() != Some(source) {
        return None;
    }
    let output = std::process::Command::new("git")
        .env_clear()
        .env("PATH", std::env::var_os("PATH")?)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args(["rev-parse", "--show-toplevel", "--verify", "HEAD"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let raw = std::str::from_utf8(&output.stdout).ok()?;
    let mut lines = raw.lines();
    let root = Path::new(lines.next()?).canonicalize().ok()?;
    let sha = lines.next()?;
    (lines.next().is_none()
        && matches!(sha.len(), 40 | 64)
        && sha.bytes().all(|b| b.is_ascii_hexdigit())
        && workspace_source_at(config, store, &root).as_deref() == Some(source))
    .then(|| sha.to_owned())
}

pub(super) fn run(sub: MemorySub, store: &Path, config: &Config) -> Result<Value> {
    let capturing = matches!(sub, MemorySub::Capture);
    if capturing && !super::local_review(config) {
        return Ok(json!({"queued":0}));
    }
    ensure!(
        !topology::is_rex_disabled() && store.is_file(),
        "an existing local memory store is required"
    );
    let scope = topology::resolve_rex_scope(store, config);
    let explicit = env_nonempty("AIDEMEMO_SOURCE_ID");
    let source = explicit
        .as_ref()
        .or(scope.write_source_id.as_ref())
        .map(String::as_str);
    let source = primary_write_source_id(source)
        .filter(|s| s != "*" && !s.eq_ignore_ascii_case("global"))
        .ok_or_else(|| {
            anyhow::anyhow!("a scoped pane, workspace or AIDEMEMO_SOURCE_ID is required")
        })?;
    let can_propose = super::local_review(config)
        && explicit.is_none()
        && scope.session_id.is_none()
        && scope.linked_sources.is_empty()
        && scope
            .window_id
            .as_ref()
            .is_some_and(|w| source == format!("rex-tab:{w}"));
    let target = |name: &str| {
        crate::cmd::project::valid_source(name)
            && !name.starts_with("rex-")
            && !name.starts_with('-')
            && config
                .projects
                .get(name)
                .is_some_and(|p| p.workspace.is_some())
            && config
                .project_path(name)
                .is_some_and(|p| super::normalize_store_path(&p) == store)
    };
    let (source, sub) = if let MemorySub::Promote { project, id } = sub {
        ensure!(
            can_propose,
            "select an unbound local tab with its own memory"
        );
        ensure!(
            target(&project),
            "choose a registered workspace on this store"
        );
        let wiki = AideMemo::open(store, config.clone())?;
        let fact = wiki.fact_get_scoped(&aidememo_core::FactId(id.parse()?), Some(&source))?;
        ensure!(
            fact.superseded_at.is_none()
                && fact.content.len() <= 8192
                && !fact
                    .tags
                    .iter()
                    .any(|t| ["private", "local-only", "no-share"]
                        .iter()
                        .any(|reserved| t.eq_ignore_ascii_case(reserved))),
            "only current, non-private tab facts can be proposed"
        );
        (
            project,
            MemorySub::Suggest {
                fact_type: Some(fact.fact_type.to_string()),
                summary: Some(fact.content),
                reference: fact.source.as_deref().and_then(capture::checked_reference),
            },
        )
    } else {
        (source, sub)
    };
    let dir = directory()?;
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("review.lock"))?;
    let belongs = |s: &Suggestion| s.store == store && s.source_id == source;
    let pending = || -> Result<Vec<Suggestion>> {
        let mut items = Vec::new();
        for entry in fs::read_dir(&dir)? {
            let path = entry?.path();
            if path.extension().is_some_and(|ext| ext == "suggestion") {
                let item: Suggestion = serde_json::from_slice(&fs::read(path)?)?;
                if belongs(&item) {
                    items.push(item);
                }
            }
        }
        items.sort_by_key(|item| item.id);
        Ok(items)
    };
    let publish = |fact_type, summary, reference, git_head| -> Result<ulid::Ulid> {
        let id = ulid::Ulid::new();
        let item = Suggestion {
            id,
            store: store.to_owned(),
            source_id: source.clone(),
            actor_id: env_nonempty("AIDEMEMO_ACTOR_ID"),
            created_at: current_epoch_ms(),
            fact_type,
            summary,
            reference,
            git_head,
            pane: env_nonempty("REX_BLOCK"),
        };
        let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
        tmp.write_all(&serde_json::to_vec(&item)?)?;
        tmp.persist_noclobber(dir.join(format!("{id}.suggestion")))?;
        Ok(id)
    };
    // Screen before locking. All three producers share capacity, scope and duplicate checks.
    let candidates = match sub {
        MemorySub::Capture => capture::candidates()?,
        MemorySub::Suggest {
            ref fact_type,
            ref summary,
            ref reference,
        } => {
            let text = match summary {
                Some(text) => text.clone(),
                None => {
                    use std::io::IsTerminal;
                    ensure!(
                        !std::io::stdin().is_terminal(),
                        "provide a summary or pipe it on stdin"
                    );
                    let mut text = String::new();
                    std::io::stdin().take(8193).read_to_string(&mut text)?;
                    text
                }
            };
            ensure!(
                text.len() <= 8192 && !text.trim().is_empty(),
                "provide 1–8192 bytes of text"
            );
            let kind = fact_type
                .as_deref()
                .map(FactType::parse)
                .unwrap_or_else(|| aidememo_core::extract::infer_fact_type(&text));
            ensure!(!matches!(kind, FactType::Unknown), "unknown fact type");
            let reference = reference
                .as_deref()
                .map(|r| {
                    capture::checked_reference(r)
                        .context("use a checked relative document path or commit")
                })
                .transpose()?;
            vec![capture::Candidate {
                kind,
                summary: text.trim().to_owned(),
                reference,
            }]
        }
        _ => Vec::new(),
    };
    if capturing || matches!(sub, MemorySub::Suggest { .. }) {
        let mut screened = Vec::new();
        for capture::Candidate {
            kind,
            summary,
            reference,
        } in candidates
        {
            ensure!(
                !aidememo_core::privacy::contains_local_secret(&summary),
                "sensitive suggestion rejected"
            );
            let summary = screen_fact_content(summary, &config.privacy)?;
            ensure!(!summary.trim().is_empty(), "empty suggestion");
            let reference = match reference {
                Some(r)
                    if !screen_fact_content(r.clone(), &config.privacy).is_ok_and(|v| v == r) =>
                {
                    ensure!(capturing, "reference rejected by privacy policy");
                    None
                }
                other => other,
            };
            screened.push((kind, summary, reference));
        }
        if screened.is_empty() {
            return Ok(json!({"queued":0}));
        }
        let head = checkout_head(config, store, &source);
        lock.lock()?;
        let known = aidememo_core::sqlite_store::SqliteStore::known_contents(
            store,
            &source,
            screened.iter().map(|(_, s, _)| s.as_str()),
        )?;
        let items = pending()?;
        let mut seen: std::collections::HashMap<_, _> =
            items.iter().map(|s| (s.summary.clone(), s.id)).collect();
        let mut queued = 0;
        for ((kind, summary, reference), exists) in screened.into_iter().zip(known) {
            let (status, id) = if exists {
                ("known", None)
            } else if let Some(id) = seen.get(&summary) {
                ("duplicate", Some(*id))
            } else if items.len() + queued >= 50 {
                ("full", None)
            } else {
                let id = publish(kind, summary.clone(), reference, head.clone())?;
                seen.insert(summary, id);
                queued += 1;
                ("queued", Some(id))
            };
            record(store, &source, status);
            if !capturing {
                return Ok(
                    json!({"status":status,"id":id,"source_id":source,"pending":id.is_some(),"queued":queued}),
                );
            }
        }
        return Ok(json!({"queued":queued}));
    }
    lock.lock()?;
    match sub {
        MemorySub::Audit => {
            let workspace = crate::cmd::project::workspace_source(config, store);
            let origin = if explicit.is_some() {
                "environment"
            } else if scope.session_id.is_some() || !scope.linked_sources.is_empty() {
                "binding"
            } else if workspace.as_ref() == Some(&source) {
                "workspace"
            } else {
                "pane"
            };
            let count = pending()?.len();
            let review = counters(store, &source).ok();
            drop(lock);
            let mut targets = Vec::new();
            if can_propose {
                targets.extend(config.projects.keys().filter(|n| target(n)));
                targets.sort();
            }
            let coverage =
                aidememo_core::sqlite_store::SqliteStore::source_coverage(store, &source)?;
            let (helpful, unhelpful) =
                aidememo_core::sqlite_store::SqliteStore::source_ratings(store, &source)?;
            Ok(
                json!({"source_id":source,"origin":origin,"workspace":workspace,
                     "coverage":coverage,"promotion_targets":targets,"pending":count,"review":review,"ratings":{"helpful":helpful,"unhelpful":unhelpful}}),
            )
        }
        MemorySub::Pending => Ok(json!(pending()?)),
        MemorySub::Approve { ref id, .. } | MemorySub::Discard { ref id } => {
            let id = id.parse::<ulid::Ulid>()?;
            let path = dir.join(format!("{id}.suggestion"));
            let item: Suggestion = serde_json::from_slice(&fs::read(&path)?)?;
            ensure!(
                item.id == id && belongs(&item),
                "suggestion belongs to a different store or scope"
            );
            let fact_id = if let MemorySub::Approve {
                local_only,
                reference,
                ..
            } = sub
            {
                let reference = reference.or(item.reference);
                if let Some(value) = &reference {
                    ensure!(
                        !value.trim().is_empty()
                            && value.trim() == value
                            && value.len() <= 512
                            && !value.chars().any(char::is_control)
                            && !value.starts_with(['/', '~'])
                            && !value.contains(['?', '@', '\\'])
                            && !value.split('/').any(|part| part == "..")
                            && !aidememo_core::privacy::contains_local_secret(value),
                        "use a non-sensitive document reference or commit (1–512 bytes)"
                    );
                }
                let wiki = AideMemo::open(store, config.clone())?;
                let mut tags = vec!["rex-reviewed".into()];
                if local_only {
                    tags.push("local-only".into());
                }
                let saved = wiki.add_fact(FactInput {
                    content: item.summary,
                    fact_type: Some(item.fact_type),
                    source_id: Some(source.clone()),
                    actor_id: item.actor_id,
                    source: reference.clone(),
                    tags: Some(tags),
                    observed_at: Some(item.created_at),
                    ..Default::default()
                })?;
                let fact = wiki.fact_get(&saved)?;
                ensure!(
                    fact.superseded_at.is_none(),
                    "an identical fact was superseded, suggestion kept"
                );
                if let Some(value) = reference {
                    ensure!(
                        fact.source.as_deref() == Some(value.as_str()),
                        "an identical fact has different evidence, suggestion kept"
                    );
                }
                if local_only {
                    ensure!(
                        fact.tags.iter().any(|t| t == "local-only"),
                        "an identical fact already exists without local-only, suggestion kept"
                    );
                }
                Some(saved.to_string())
            } else {
                None
            };
            fs::remove_file(path)?;
            record(
                store,
                &source,
                if fact_id.is_some() {
                    "approved"
                } else {
                    "discarded"
                },
            );
            Ok(json!({"id":id.to_string(),"source_id":source,"fact_id":fact_id,"pending":false}))
        }
        _ => anyhow::bail!("unknown review operation"),
    }
}

// Aggregate counts only. The review lock serializes writers. A metrics failure
// must never make the caller retry a successful queue mutation.
fn metrics_path(store: &Path, source: &str) -> Result<std::path::PathBuf> {
    use sha2::{Digest, Sha256};
    let hash = u128::from_be_bytes(Sha256::digest(source.as_bytes())[..16].try_into()?);
    Ok(super::watcher::socket(store)?.with_extension(format!("{hash:x}.counts")))
}
fn counters(store: &Path, source: &str) -> Result<std::collections::BTreeMap<String, u64>> {
    let path = metrics_path(store, source)?;
    if !path.try_exists()? {
        return Ok(Default::default());
    }
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
fn record(store: &Path, source: &str, event: &str) {
    let update = || -> Result<()> {
        let mut counts = counters(store, source)?;
        let n = counts.entry(event.into()).or_default();
        *n = n.saturating_add(1);
        let mut file = tempfile::NamedTempFile::new_in(directory()?)?;
        serde_json::to_writer(&mut file, &counts)?;
        file.persist(metrics_path(store, source)?)?;
        Ok(())
    };
    if update().is_err() {
        tracing::warn!("could not update local review counts");
    }
}

// Read only routing metadata off the observer thread. A concurrent approval
// may remove an entry. Never put its text into a snapshot or notification.
#[derive(Default)]
pub(super) struct Pending(std::collections::HashMap<String, Vec<(String, u64)>>);
impl Pending {
    pub fn read(store: &Path) -> Result<Self> {
        #[derive(Deserialize)]
        struct Route {
            store: std::path::PathBuf,
            source_id: String,
            pane: Option<String>,
            created_at: u64,
        }
        let mut result = Self::default();
        for entry in fs::read_dir(directory()?)? {
            let path = entry?.path();
            if path.extension().is_some_and(|ext| ext == "suggestion")
                && let Ok(data) = fs::read(path)
                && let Ok(r) = serde_json::from_slice::<Route>(&data)
                && r.store == store
                && let Some(pane) = r.pane
            {
                result
                    .0
                    .entry(pane)
                    .or_default()
                    .push((r.source_id, r.created_at));
            }
        }
        Ok(result)
    }
    pub fn count(&self, pane: &str, source: &str, since: u64) -> usize {
        self.0
            .get(pane)
            .into_iter()
            .flatten()
            .filter(|(s, t)| s == source && *t >= since)
            .count()
    }
}

#[cfg(test)]
#[test]
fn notices_only_count_new_items_from_the_correct_scope_and_pane() {
    let mut items = Pending::default();
    items.0.insert(
        "a".into(),
        vec![("work".into(), 1), ("work".into(), 3), ("user".into(), 4)],
    );
    assert_eq!(items.count("a", "work", 2), 1);
    assert_eq!(items.count("a", "work", 4), 0);
    assert_eq!(items.count("b", "work", 0), 0);
}
