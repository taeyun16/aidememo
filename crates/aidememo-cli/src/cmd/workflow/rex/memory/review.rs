//! Private, scoped review queue. No terminal capture or implicit commits.
use super::{MemorySub, capture, directory, env_nonempty, topology};
use aidememo_core::{
    AideMemo, Config, FactInput, FactType, privacy::screen_fact_content, time::current_epoch_ms,
    types::primary_write_source_id,
};
use anyhow::{Result, ensure};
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
    if capturing
        && (env_nonempty("REX_BLOCK").is_none()
            || env_nonempty("REX_HOST").is_some()
            || config.rex.role != "local"
            || env_nonempty("AIDEMEMO_PRIMARY_URL").is_some()
            || topology::is_rex_disabled())
    {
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
        };
        let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
        tmp.write_all(&serde_json::to_vec(&item)?)?;
        tmp.persist_noclobber(dir.join(format!("{id}.suggestion")))?;
        Ok(id)
    };
    // Never hold the review lock while waiting for stdin or a privacy provider.
    if capturing {
        let mut candidates = Vec::new();
        for capture::Candidate {
            kind,
            summary: text,
            reference,
        } in capture::candidates()?
        {
            let summary = screen_fact_content(text, &config.privacy)?;
            if !summary.trim().is_empty() && !candidates.iter().any(|(_, s, _)| s == &summary) {
                let reference = reference.filter(|r| {
                    screen_fact_content(r.clone(), &config.privacy).is_ok_and(|v| v == *r)
                });
                candidates.push((kind, summary, reference));
            }
        }
        if candidates.is_empty() {
            return Ok(json!({"queued":0}));
        }
        let head = checkout_head(config, store, &source);
        lock.lock()?;
        let known = aidememo_core::sqlite_store::SqliteStore::known_contents(
            store,
            &source,
            candidates.iter().map(|(_, summary, _)| summary.as_str()),
        )?;
        let items = pending()?;
        let mut queued = 0;
        for ((kind, summary, reference), exists) in candidates.into_iter().zip(known) {
            if items.len() + queued >= 50 {
                break;
            }
            if !exists && !items.iter().any(|s| s.summary == summary) {
                publish(kind, summary, reference, head.clone())?;
                queued += 1;
            }
        }
        return Ok(json!({"queued":queued}));
    }
    if !matches!(sub, MemorySub::Suggest { .. }) {
        lock.lock()?;
    }
    match sub {
        MemorySub::Suggest { fact_type, summary } => {
            let mut summary = match summary {
                Some(text) => text,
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
                summary.len() <= 8192 && !summary.trim().is_empty(),
                "provide 1–8192 bytes of text"
            );
            summary = screen_fact_content(summary.trim().to_owned(), &config.privacy)?;
            let kind = fact_type
                .as_deref()
                .map(FactType::parse)
                .unwrap_or_else(|| aidememo_core::extract::infer_fact_type(&summary));
            ensure!(!matches!(kind, FactType::Unknown), "unknown fact type");
            let head = checkout_head(config, store, &source);
            lock.lock()?;
            let id = publish(kind, summary, None, head)?;
            Ok(json!({"id":id.to_string(),"source_id":source,"pending":true}))
        }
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
            drop(lock);
            let coverage =
                aidememo_core::sqlite_store::SqliteStore::source_coverage(store, &source)?;
            Ok(
                json!({"source_id":source,"origin":origin,"workspace":workspace,
                     "coverage":coverage,"pending":count}),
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
            Ok(json!({"id":id.to_string(),"source_id":source,"fact_id":fact_id,"pending":false}))
        }
        _ => anyhow::bail!("unknown review operation"),
    }
}
