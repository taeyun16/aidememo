//! `aidememo mcp-install` — register the AideMemo MCP server with a target agent.

use bpaf::*;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command as ProcessCommand, Stdio};

use crate::cmd::rex::bootstrap::profile_actor;
use crate::cmd::targets::{McpSpec, find_target, mcp_targets};
use crate::cmd::{Command, internal_err};
use crate::rex_tty::write_atomic;
use aidememo_core::AideMemoError;

#[derive(Debug, Clone, Bpaf)]
pub struct McpInstallSub {
    /// Target agent: claude, hermes, openclaw, codex, cursor, opencode, antigravity (or 'list'). pi is intentionally not supported — pi rejects MCP upstream; use `aidememo skill install --target pi` instead.
    #[bpaf(long, argument("TARGET"), fallback("claude".to_string()))]
    pub target: String,
    /// Overwrite an existing `aidememo` MCP entry
    pub force: bool,
    /// Print the action that would be taken without executing
    pub print: bool,
    /// Print supported agents and the registration mechanism each uses
    #[bpaf(long("list-targets"))]
    pub list_targets: bool,
    /// Skip the post-install `<bin> mcp list` check. Useful when an agent's CLI is slow to refresh, lives in a sandbox we can't reach, or returns noisy output that breaks the heuristic.
    #[bpaf(long("no-verify"))]
    pub no_verify: bool,
    /// Set AIDEMEMO_SOURCE_ID in the installed MCP server environment so read/write tools default to this source namespace. Explicit tool-call source_id values still override it.
    #[bpaf(long("source-id"), argument("SOURCE_ID"))]
    pub source_id: Option<String>,
    /// Set AIDEMEMO_ACTOR_ID in the installed MCP server environment so facts retain writer provenance independently of source_id scoping.
    #[bpaf(long("actor-id"), argument("ACTOR_ID"))]
    pub actor_ids: Vec<String>,
    /// Codex profile directory to update (the directory containing config.toml). Repeat for multiple isolated Codex accounts. Defaults to CODEX_HOME, then ~/.codex.
    #[bpaf(long("codex-home"), argument("PATH"))]
    pub codex_homes: Vec<PathBuf>,
}

pub fn mcp_install_command() -> impl Parser<Command> {
    mcp_install_sub()
        .map(Command::McpInstall)
        .to_options()
        .command("mcp-install")
        .help("Register the AideMemo MCP server with an agent (claude / hermes / openclaw / codex / cursor / opencode / antigravity)")
}

#[derive(serde::Serialize)]
struct InstallReport {
    target: String,
    method: String,
    detail: String,
    overwrote: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    actor_id: Option<String>,
    storage_backend: String,
    store_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    verified: Option<bool>,
}

#[derive(serde::Serialize)]
struct TargetEntry {
    target: &'static str,
    method: &'static str,
    detail: &'static str,
}

pub fn run_mcp_install(
    sub: McpInstallSub,
    json: bool,
    storage_backend: &str,
    store_path: &Path,
) -> Result<String, AideMemoError> {
    if sub.list_targets || sub.target == "list" {
        return format_target_list(json);
    }
    let identities = resolve_install_identities(&sub)?;
    let store_path = stable_store_path(store_path)?;
    let report = dispatch_install_target(&sub, &identities, storage_backend.trim(), &store_path)?;
    format_install_report(&report, sub.print, json)
}

struct ResolvedIdentities {
    source_id: Option<String>,
    actor_ids: Vec<String>,
}

#[derive(Clone, Copy)]
struct TargetInstallOpts<'a> {
    force: bool,
    print: bool,
    source_id: Option<&'a str>,
    actor_id: Option<&'a str>,
    storage_backend: &'a str,
    store_path: &'a Path,
}

fn format_target_list(json: bool) -> Result<String, AideMemoError> {
    let entries: Vec<TargetEntry> = mcp_targets()
        .map(|t| TargetEntry {
            target: t.id,
            method: t.mcp_method(),
            detail: t.mcp_list_hint(),
        })
        .collect();
    if json {
        return crate::to_pretty_json(&entries, "mcp-install --list-targets");
    }
    let mut out = String::from("Supported MCP install targets:\n");
    for e in entries {
        out.push_str(&format!("  {:<10} ({}) {}\n", e.target, e.method, e.detail));
    }
    Ok(out)
}

fn resolve_install_identities(sub: &McpInstallSub) -> Result<ResolvedIdentities, AideMemoError> {
    let source_id = normalise_identity_arg("--source-id", sub.source_id.as_deref())?;
    let actor_ids = sub
        .actor_ids
        .iter()
        .map(|value| normalise_identity_arg("--actor-id", Some(value)))
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    if sub.target != "codex" && actor_ids.len() > 1 {
        return Err(AideMemoError::InvalidInput(
            "repeat --actor-id only with repeatable --codex-home profiles".to_string(),
        ));
    }
    Ok(ResolvedIdentities {
        source_id,
        actor_ids,
    })
}

fn dispatch_install_target(
    sub: &McpInstallSub,
    identities: &ResolvedIdentities,
    storage_backend: &str,
    store_path: &Path,
) -> Result<InstallReport, AideMemoError> {
    let opts = TargetInstallOpts {
        force: sub.force,
        print: sub.print,
        source_id: identities.source_id.as_deref(),
        actor_id: identities.actor_ids.first().map(String::as_str),
        storage_backend,
        store_path,
    };
    let mcp_args = aidememo_mcp_args(storage_backend, store_path);

    let spec = find_target(sub.target.as_str()).ok_or_else(|| {
        let supported = mcp_targets().map(|t| t.id).collect::<Vec<_>>().join(", ");
        AideMemoError::InvalidInput(format!(
            "unknown target `{}` — supported: {supported}",
            sub.target
        ))
    })?;
    match spec.id {
        "claude" => install_via_cli(
            "claude",
            claude_install_args(opts.source_id, opts.actor_id, &mcp_args),
            opts,
            sub.no_verify,
            None,
        ),
        "hermes" => {
            // Hermes 0.18+ asks to enable discovered tools; with --force, answer overwrite prompt first.
            let stdin: &[u8] = if sub.force { b"y\n\n" } else { b"\n" };
            install_via_cli(
                "hermes",
                hermes_install_args(opts.source_id, opts.actor_id, &mcp_args),
                opts,
                sub.no_verify,
                Some(stdin),
            )
        }
        "openclaw" => install_via_cli(
            "openclaw",
            openclaw_install_args(opts.source_id, opts.actor_id, &mcp_args),
            opts,
            sub.no_verify,
            None,
        ),
        "codex" => install_codex(spec, opts, &identities.actor_ids, &sub.codex_homes),
        "pi" => Err(AideMemoError::InvalidInput(
            "pi has no MCP support by upstream design — pi rejects MCP because the protocol's tool descriptions consume too much of the context window. Use `aidememo skill install --target pi` instead to install aidememo into pi's native Agent Skills directory.".to_string(),
        )),
        _ => match spec.mcp {
            McpSpec::Json { servers_key, .. } => {
                let path = spec.mcp_config_path(None)?;
                let (default_doc, entry) = if spec.id == "opencode" {
                    let mut command = vec!["aidememo".to_string()];
                    command.extend(mcp_args);
                    (
                        serde_json::json!({"$schema": "https://opencode.ai/config.json"}),
                        serde_json::json!({"type": "local", "command": command, "enabled": true}),
                    )
                } else {
                    (
                        serde_json::json!({}),
                        serde_json::json!({ "command": "aidememo", "args": mcp_args }),
                    )
                };
                install_json_target(spec.id, &path, servers_key, default_doc, entry, opts)
            }
            _ => {
                let supported = mcp_targets().map(|t| t.id).collect::<Vec<_>>().join(", ");
                Err(AideMemoError::InvalidInput(format!(
                    "unknown target `{}` — supported: {supported}",
                    sub.target
                )))
            }
        },
    }
}

fn format_install_report(
    report: &InstallReport,
    print: bool,
    json: bool,
) -> Result<String, AideMemoError> {
    if json {
        return crate::to_pretty_json(report, "mcp-install");
    }
    let verb = if print {
        "Would run"
    } else if report.overwrote {
        "Updated"
    } else {
        "Registered"
    };
    let mut out = format!(
        "{verb} aidememo MCP server for {} ({})\n  {}\n",
        report.target, report.method, report.detail
    );
    match report.verified {
        Some(true) => out.push_str("  verified: aidememo appears in the agent's MCP list ✓\n"),
        Some(false) => out.push_str("  verified: ⚠ install command exited 0 but `aidememo` did not show up — check the agent's config manually\n"),
        None => {}
    }
    Ok(out)
}

fn build_install_report(
    target: &str,
    method: &str,
    detail: String,
    overwrote: bool,
    opts: TargetInstallOpts<'_>,
    verified: Option<bool>,
) -> InstallReport {
    InstallReport {
        target: target.to_string(),
        method: method.to_string(),
        detail,
        overwrote,
        source_id: opts.source_id.map(str::to_string),
        actor_id: opts.actor_id.map(str::to_string),
        storage_backend: opts.storage_backend.to_string(),
        store_path: opts.store_path.display().to_string(),
        verified,
    }
}

fn run_cli_process(
    bin: &str,
    args: &[String],
    cmdline: &str,
    stdin_response: Option<&[u8]>,
) -> Result<std::process::Output, AideMemoError> {
    let spawn_err = |e: std::io::Error| {
        AideMemoError::InvalidInput(format!(
            "could not run `{bin}` — is the {bin} CLI on your PATH? (raw error: {e})"
        ))
    };
    let Some(response) = stdin_response else {
        return ProcessCommand::new(bin)
            .env_remove("OSC7577_TOKEN")
            .args(args)
            .output()
            .map_err(spawn_err);
    };
    let mut child = ProcessCommand::new(bin)
        .env_remove("OSC7577_TOKEN")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(spawn_err)?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| AideMemoError::Internal(format!("could not open stdin for `{cmdline}`")))?;
    stdin
        .write_all(response)
        .map_err(|e| internal_err(&format!("could not answer `{cmdline}` setup prompt"), e))?;
    drop(stdin);
    child
        .wait_with_output()
        .map_err(|e| internal_err(&format!("could not wait for `{cmdline}`"), e))
}

fn install_via_cli(
    bin: &str,
    args: Vec<String>,
    opts: TargetInstallOpts<'_>,
    no_verify: bool,
    stdin_response: Option<&[u8]>,
) -> Result<InstallReport, AideMemoError> {
    let cmdline = format!("{bin} {}", args.join(" "));
    if opts.print {
        return Ok(build_install_report(
            bin,
            "shell-out",
            cmdline,
            false,
            opts,
            None,
        ));
    }
    if bin == "claude" && opts.force && !opts.print {
        let _ = ProcessCommand::new("claude")
            .env_remove("OSC7577_TOKEN")
            .args(["mcp", "remove", "-s", "user", "aidememo"])
            .output();
    }
    let out = run_cli_process(bin, &args, &cmdline, stdin_response)?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(AideMemoError::Internal(format!(
            "`{cmdline}` exited with {}: {}",
            out.status,
            stderr.trim()
        )));
    }
    if bin == "hermes" && String::from_utf8_lossy(&out.stdout).contains("Cancelled.") {
        return Err(AideMemoError::InvalidInput(
            "Hermes already has an `aidememo` MCP server; rerun with --force to overwrite it"
                .to_string(),
        ));
    }
    let verified = (!no_verify)
        .then(|| verify_registered(bin, "aidememo"))
        .flatten();
    Ok(build_install_report(
        bin,
        "shell-out",
        cmdline,
        false,
        opts,
        verified,
    ))
}

fn normalise_identity_arg(
    flag: &str,
    value: Option<&str>,
) -> Result<Option<String>, AideMemoError> {
    let Some(value) = value.map(str::trim) else {
        return Ok(None);
    };
    if value.is_empty() {
        return Err(AideMemoError::InvalidInput(format!(
            "{flag} must not be empty"
        )));
    }
    Ok(Some(value.to_string()))
}

fn stable_store_path(path: &Path) -> Result<PathBuf, AideMemoError> {
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    std::env::current_dir()
        .map(|cwd| cwd.join(path))
        .map_err(|e| internal_err("resolve store path", e))
}

fn agent_env(source_id: Option<&str>, actor_id: Option<&str>) -> Vec<(String, String)> {
    [
        source_id.map(|s| ("AIDEMEMO_SOURCE_ID".to_string(), s.to_string())),
        actor_id.map(|a| ("AIDEMEMO_ACTOR_ID".to_string(), a.to_string())),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn aidememo_mcp_args(storage_backend: &str, store_path: &Path) -> Vec<String> {
    [
        "--backend",
        storage_backend,
        "--store",
        &store_path.display().to_string(),
        "mcp",
    ]
    .into_iter()
    .map(str::to_string)
    .collect()
}

fn claude_install_args(
    source_id: Option<&str>,
    actor_id: Option<&str>,
    mcp_args: &[String],
) -> Vec<String> {
    // Register under user scope so every Rex tab/repo shares the global entry,
    // and put server name before `-e` so Claude Code associates env flags.
    let mut args = vec![
        "mcp".to_string(),
        "add".to_string(),
        "-s".to_string(),
        "user".to_string(),
        "aidememo".to_string(),
    ];
    for (k, v) in agent_env(source_id, actor_id) {
        args.extend(["-e".to_string(), format!("{k}={v}")]);
    }
    if actor_id.is_none()
        && let Ok(home) = crate::cmd::rex::rex_home_dir()
        && let Some(alias) = profile_actor("claude", &crate::cmd::rex::claude_settings_path(&home))
    {
        args.extend(["-e".into(), format!("AIDEMEMO_INBOX_ACTOR={alias}")]);
    }
    args.extend(["--".to_string(), "aidememo".to_string()]);
    args.extend(mcp_args.iter().cloned());
    args
}

fn hermes_install_args(
    source_id: Option<&str>,
    actor_id: Option<&str>,
    mcp_args: &[String],
) -> Vec<String> {
    let mut args: Vec<String> = ["mcp", "add", "aidememo", "--command", "aidememo"]
        .into_iter()
        .map(String::from)
        .collect();
    let env = agent_env(source_id, actor_id);
    if !env.is_empty() {
        args.push("--env".to_string());
        args.extend(env.into_iter().map(|(k, v)| format!("{k}={v}")));
    }
    // `--args` is argparse.REMAINDER, so it must come last.
    args.push("--args".to_string());
    args.extend(mcp_args.iter().cloned());
    args
}

fn openclaw_install_args(
    source_id: Option<&str>,
    actor_id: Option<&str>,
    mcp_args: &[String],
) -> Vec<String> {
    let mut payload = serde_json::json!({
        "command": "aidememo",
        "args": mcp_args,
    });
    insert_json_env(&mut payload, source_id, actor_id);
    vec![
        "mcp".into(),
        "set".into(),
        "aidememo".into(),
        payload.to_string(),
    ]
}

/// Run `<bin> mcp list` and check whether `token` appears as an entry.
pub(crate) fn verify_registered(bin: &str, token: &str) -> Option<bool> {
    let out = ProcessCommand::new(bin)
        .env_remove("OSC7577_TOKEN")
        .args(["mcp", "list"])
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| stdout_contains_token(&String::from_utf8_lossy(&out.stdout), token))
}

fn stdout_contains_token(stdout: &str, token: &str) -> bool {
    stdout.lines().any(|line| {
        line.split(|c: char| !c.is_alphanumeric() && c != '-' && c != '_')
            .any(|word| word == token)
    })
}

fn resolve_codex_paths(
    spec: &crate::cmd::targets::AgentTarget,
    codex_homes: &[PathBuf],
) -> Result<Vec<PathBuf>, AideMemoError> {
    if codex_homes.is_empty() {
        return Ok(vec![spec.mcp_config_path(None)?]);
    }
    codex_homes
        .iter()
        .map(|h| spec.mcp_config_path(Some(h)))
        .collect()
}

fn build_codex_detail(
    paths: &[PathBuf],
    store_path: &Path,
    source_id: Option<&str>,
    report_actor_id: Option<&str>,
) -> String {
    let joined = paths
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let mut detail = format!(
        "{joined} ([mcp_servers.aidememo] store={})",
        store_path.display()
    );
    if let Some(s) = source_id {
        detail.push_str(&format!(" env.AIDEMEMO_SOURCE_ID={s}"));
    }
    if let Some(a) = report_actor_id {
        detail.push_str(&format!(" actor_ids={a}"));
    }
    detail
}

fn install_codex_profile(
    path: &Path,
    force: bool,
    source_id: Option<&str>,
    actor_id: Option<&str>,
    storage_backend: &str,
    store_path: &Path,
) -> Result<bool, AideMemoError> {
    let existing = std::fs::read_to_string(path).unwrap_or_default();
    let mut doc: toml::Value = if existing.trim().is_empty() {
        toml::Value::Table(Default::default())
    } else {
        existing
            .parse::<toml::Value>()
            .map_err(|e| AideMemoError::Internal(format!("parse {}: {e}", path.display())))?
    };
    let table = doc.as_table_mut().ok_or_else(|| {
        AideMemoError::Internal(format!("{} is not a TOML table", path.display()))
    })?;
    let servers_table = table
        .entry("mcp_servers".to_string())
        .or_insert_with(|| toml::Value::Table(Default::default()))
        .as_table_mut()
        .ok_or_else(|| AideMemoError::Internal("mcp_servers must be a TOML table".to_string()))?;

    let already = servers_table.contains_key("aidememo");
    if already && !force {
        return Err(AideMemoError::InvalidInput(format!(
            "[mcp_servers.aidememo] already exists in {} — pass --force to overwrite",
            path.display()
        )));
    }
    let existing_entry = servers_table
        .get("aidememo")
        .and_then(toml::Value::as_table);
    let mut entry = toml::value::Table::new();
    entry.insert("command".into(), toml::Value::String("aidememo".into()));
    entry.insert(
        "args".into(),
        toml::Value::Array(
            aidememo_mcp_args(storage_backend, store_path)
                .into_iter()
                .map(toml::Value::String)
                .collect(),
        ),
    );
    let mut env_vars = Vec::new();
    if let Some(arr) = existing_entry
        .and_then(|t| t.get("env_vars"))
        .and_then(toml::Value::as_array)
    {
        for var in arr
            .iter()
            .filter_map(toml::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if !env_vars.iter().any(|existing: &String| existing == var) {
                env_vars.push(var.to_string());
            }
        }
    }
    if !env_vars.iter().any(|v| v == "REX_BLOCK") {
        env_vars.push("REX_BLOCK".to_string());
    }
    entry.insert(
        "env_vars".into(),
        toml::Value::Array(env_vars.into_iter().map(toml::Value::String).collect()),
    );
    let mut env: toml::value::Table = existing_entry
        .and_then(|t| t.get("env"))
        .and_then(toml::Value::as_table)
        .cloned()
        .unwrap_or_default();
    for (k, v) in agent_env(source_id, actor_id) {
        env.insert(k, toml::Value::String(v));
    }
    if !env.contains_key("AIDEMEMO_ACTOR_ID")
        && let Some(alias) = profile_actor("codex", path)
    {
        env.entry("AIDEMEMO_INBOX_ACTOR".to_string())
            .or_insert(toml::Value::String(alias));
    }
    if !env.is_empty() {
        entry.insert("env".into(), toml::Value::Table(env));
    }
    servers_table.insert("aidememo".into(), toml::Value::Table(entry));

    let serialized = toml::to_string_pretty(&doc)
        .map_err(|e| AideMemoError::Internal(format!("serialize codex config: {e}")))?;
    write_atomic(path, serialized.as_bytes())
        .map_err(|e| AideMemoError::Internal(format!("write {}: {e}", path.display())))?;
    Ok(already)
}

fn install_codex(
    spec: &crate::cmd::targets::AgentTarget,
    opts: TargetInstallOpts<'_>,
    actor_ids: &[String],
    codex_homes: &[PathBuf],
) -> Result<InstallReport, AideMemoError> {
    let paths = resolve_codex_paths(spec, codex_homes)?;
    if actor_ids.len() > 1 && actor_ids.len() != paths.len() {
        return Err(AideMemoError::InvalidInput(format!(
            "received {} --actor-id values for {} Codex profiles; pass one shared actor id or one per --codex-home",
            actor_ids.len(),
            paths.len()
        )));
    }
    let actor_for = |i: usize| {
        if actor_ids.len() == 1 {
            actor_ids.first()
        } else {
            actor_ids.get(i)
        }
        .map(String::as_str)
    };
    let report_actor_id = (!actor_ids.is_empty()).then(|| actor_ids.join(","));
    let report_opts = TargetInstallOpts {
        actor_id: report_actor_id.as_deref(),
        ..opts
    };
    let detail = build_codex_detail(
        &paths,
        opts.store_path,
        opts.source_id,
        report_actor_id.as_deref(),
    );
    if opts.print {
        return Ok(build_install_report(
            "codex",
            "file-edit",
            detail,
            false,
            report_opts,
            None,
        ));
    }
    let mut overwrote = false;
    for (i, path) in paths.iter().enumerate() {
        overwrote |= install_codex_profile(
            path,
            opts.force,
            opts.source_id,
            actor_for(i),
            opts.storage_backend,
            opts.store_path,
        )?;
    }
    Ok(build_install_report(
        "codex",
        "file-edit",
        detail,
        overwrote,
        report_opts,
        Some(true),
    ))
}

fn file_edit_detail(
    path: &Path,
    entry_label: &str,
    source_id: Option<&str>,
    actor_id: Option<&str>,
) -> String {
    let mut detail = format!("{} ({entry_label})", path.display());
    if let Some(s) = source_id {
        detail.push_str(&format!(" env.AIDEMEMO_SOURCE_ID={s}"));
    }
    if let Some(a) = actor_id {
        detail.push_str(&format!(" env.AIDEMEMO_ACTOR_ID={a}"));
    }
    detail
}

fn insert_json_env(entry: &mut serde_json::Value, source_id: Option<&str>, actor_id: Option<&str>) {
    let env: serde_json::Map<String, serde_json::Value> = agent_env(source_id, actor_id)
        .into_iter()
        .map(|(k, v)| (k, serde_json::Value::String(v)))
        .collect();
    if !env.is_empty() {
        entry["env"] = serde_json::Value::Object(env);
    }
}

fn install_json_target(
    target: &str,
    path: &Path,
    servers_key: &str,
    default_doc: serde_json::Value,
    mut entry: serde_json::Value,
    opts: TargetInstallOpts<'_>,
) -> Result<InstallReport, AideMemoError> {
    let entry_label = format!("{servers_key}.aidememo");
    let detail = file_edit_detail(path, &entry_label, opts.source_id, opts.actor_id);
    if opts.print {
        return Ok(build_install_report(
            target,
            "file-edit",
            detail,
            false,
            opts,
            None,
        ));
    }
    let existing = std::fs::read_to_string(path).unwrap_or_default();
    let mut doc = if existing.trim().is_empty() {
        default_doc
    } else {
        serde_json::from_str(&existing)
            .map_err(|e| AideMemoError::Internal(format!("parse {}: {e}", path.display())))?
    };
    let servers_obj = doc
        .as_object_mut()
        .ok_or_else(|| AideMemoError::Internal(format!("{} is not a JSON object", path.display())))?
        .entry(servers_key.to_string())
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
        .ok_or_else(|| AideMemoError::Internal(format!("{servers_key} must be a JSON object")))?;

    let already = servers_obj.contains_key("aidememo");
    if already && !opts.force {
        return Err(AideMemoError::InvalidInput(format!(
            "{entry_label} already exists in {} — pass --force to overwrite",
            path.display()
        )));
    }
    insert_json_env(&mut entry, opts.source_id, opts.actor_id);
    servers_obj.insert("aidememo".to_string(), entry);
    let serialized = serde_json::to_string_pretty(&doc)
        .map_err(|e| AideMemoError::Internal(format!("serialize {target} config: {e}")))?;
    write_atomic(path, serialized.as_bytes())
        .map_err(|e| AideMemoError::Internal(format!("write {}: {e}", path.display())))?;
    Ok(build_install_report(
        target,
        "file-edit",
        detail,
        already,
        opts,
        Some(true),
    ))
}

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable_file(path: &Path) -> bool {
    path.is_file()
}

pub(crate) fn command_exists_on_path(bin: &str) -> bool {
    let Some(path_os) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_os).any(|dir| is_executable_file(&dir.join(bin)))
}
