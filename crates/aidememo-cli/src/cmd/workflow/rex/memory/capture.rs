//! Opt-in local Stop events. Never follow transcript paths or use payload routing fields.
use super::{bootstrap, topology};
use crate::cmd::artifacts::shell_quote;
use aidememo_core::{FactType, privacy::contains_local_secret};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
};

pub(super) struct Candidate {
    pub kind: FactType,
    pub summary: String,
    pub reference: Option<String>,
}

// Only an adjacent explicit label may supply evidence. Never open the reference.
fn labeled_reference(line: &str) -> Option<String> {
    if line.starts_with("    ") || line.starts_with('\t') {
        return None;
    }
    let (label, raw) = line.trim().split_once([':', '：'])?;
    if !(label.eq_ignore_ascii_case("source") || label == "근거") {
        return None;
    }
    checked_reference(raw.trim())
}

pub(super) fn checked_reference(value: &str) -> Option<String> {
    if value.len() > 512
        || contains_local_secret(value)
        || !value
            .chars()
            .all(|c| c.is_alphanumeric() || "-_./#".contains(c))
        || value.split('/').any(|part| matches!(part, "" | "." | ".."))
    {
        return None;
    }
    let path = value.split('#').next()?;
    let commit = (7..=64).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_hexdigit());
    let document = path.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty()
            && matches!(
                ext,
                "md" | "mdx" | "txt" | "rst" | "toml" | "rs" | "py" | "ts" | "js" | "yaml" | "yml"
            )
    });
    (commit || document).then(|| value.to_owned())
}

pub(super) fn candidates() -> Result<Vec<Candidate>> {
    let mut bytes = Vec::new();
    std::io::stdin().take(65537).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 65536, "Stop event exceeds 64 KiB");
    let event: Value = serde_json::from_slice(&bytes)?;
    if event["hook_event_name"] != "Stop" || event["stop_hook_active"] == true {
        return Ok(Vec::new());
    }
    if let Some(cwd) = event["cwd"].as_str() {
        ensure!(
            Path::new(cwd).is_absolute()
                && Path::new(cwd).canonicalize()? == std::env::current_dir()?.canonicalize()?,
            "Stop event directory differs from the hook directory"
        );
    }
    let message = event["last_assistant_message"].as_str().unwrap_or_default();
    let mut items = Vec::new();
    let mut fence = None;
    let mut lines = message.lines().peekable();
    while let Some(raw) = lines.next() {
        let line = raw.trim();
        if let Some(marker) = fence {
            if line.starts_with(marker) && line.trim_start_matches(marker).trim().is_empty() {
                fence = None;
            }
            continue;
        }
        if line.starts_with("```") || line.starts_with("~~~") {
            fence = Some(&line[..3]);
            continue;
        }
        if raw.starts_with("    ") || raw.starts_with('\t') {
            continue;
        }
        let line = line
            .strip_prefix("- ")
            .or_else(|| line.strip_prefix("* "))
            .unwrap_or(line);
        let Some((label, body)) = line.split_once([':', '：']) else {
            continue;
        };
        // Accept **Decision:** text and **Decision**: text, but never
        // treat a partially marked-up sentence as an explicit label.
        let (label, body) = if let Some(label) = label.strip_prefix("**") {
            if let Some(label) = label.strip_suffix("**") {
                (label, body)
            } else if let Some(body) = body.strip_prefix("**") {
                (label, body)
            } else {
                continue;
            }
        } else {
            (label, body)
        };
        let kind = match label.trim_end().to_ascii_lowercase().as_str() {
            "decision" | "결정" => FactType::Decision,
            "lesson" | "교훈" => FactType::Lesson,
            "error" | "오류" => FactType::Error,
            _ => continue,
        };
        let body = body.trim();
        if body.is_empty()
            || body.len() > 1024
            || body.chars().any(char::is_control)
            || contains_local_secret(body)
            || items.iter().any(|item: &Candidate| item.summary == body)
        {
            continue;
        }
        items.push(Candidate {
            kind,
            summary: body.to_owned(),
            reference: lines.peek().and_then(|line| labeled_reference(line)),
        });
        if items.len() == 3 {
            break;
        }
    }
    Ok(items)
}

pub(super) fn hook(agent: &str, store: &Path, remove: bool, print: bool) -> Result<Value> {
    let home = topology::rex_home_dir()?;
    let path = match agent {
        "codex" => bootstrap::codex_hooks_path(&home),
        "claude" => bootstrap::claude_settings_path(&home),
        _ => anyhow::bail!("expected --agent codex or --agent claude"),
    };
    let binary = std::env::current_exe()?;
    let command = format!(
        "{} --store {} rex memory capture >/dev/null",
        shell_quote(binary.to_str().context("non-UTF8 executable path")?),
        shell_quote(store.to_str().context("non-UTF8 store path")?)
    );
    let entry = json!({"hooks":[{"type":"command", "command":command, "timeout":5}]});
    let mut doc: Value = match fs::read(&path) {
        Ok(data) => serde_json::from_slice(&data)?,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => json!({}),
        Err(err) => return Err(err.into()),
    };
    let stops = doc
        .as_object_mut()
        .context("expected a settings object")?
        .entry("hooks")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .context("expected hooks object")?
        .entry("Stop")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .context("expected Stop array")?;
    // A second store or binary must not silently receive the same Stop event.
    let present = stops.contains(&entry);
    if !remove && !present {
        ensure!(
            !stops.iter().any(|group| {
                group["hooks"].as_array().is_some_and(|hooks| {
                    hooks.iter().any(|item| {
                        item["command"]
                            .as_str()
                            .is_some_and(|cmd| cmd.contains("rex memory capture"))
                    })
                })
            }),
            "another memory capture hook exists in this profile, review it before installing"
        );
    }
    let changed = if remove { present } else { !present };
    if changed && !print {
        if remove {
            stops.retain(|item| item != &entry);
        } else {
            ensure!(
                store.is_file(),
                "an existing local memory store is required"
            );
            stops.push(entry);
        }
        let dir = path.parent().context("missing settings directory")?;
        fs::create_dir_all(dir)?;
        ensure!(
            !path.is_symlink(),
            "refusing to replace a symlinked settings file"
        );
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(&serde_json::to_vec_pretty(&doc)?)?;
        tmp.persist(&path)?;
    }
    Ok(
        json!({"path":path,"command":command,"remove":remove,"print":print,"changed":changed && !print,"would_change":changed}),
    )
}
