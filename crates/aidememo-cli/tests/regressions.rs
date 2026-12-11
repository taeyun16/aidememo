//! Regression tests for CLI subcommands migrated from inline unit tests.

use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn aidememo_bin() -> &'static str {
    env!("CARGO_BIN_EXE_aidememo")
}

fn base_cmd(home: &Path, store: &Path) -> Command {
    let mut cmd = Command::new(aidememo_bin());
    for var in [
        "AIDEMEMO_STORE",
        "AIDEMEMO_SESSION_ID",
        "AIDEMEMO_SOURCE_ID",
        "AIDEMEMO_ACTOR_ID",
        "AIDEMEMO_REX_DISABLE",
        "AIDEMEMO_OFFLINE",
        "ANTIGRAVITY_CONFIG_DIR",
        "HERMES_STATE_DIR",
        "REX_BLOCK",
        "REX_HOST",
    ] {
        cmd.env_remove(var);
    }
    cmd.env("HOME", home)
        .env("AIDEMEMO_CONFIG", home.join("aidememo.toml"))
        .arg("--store")
        .arg(store);
    cmd
}

fn run_ok(home: &Path, store: &Path, args: &[&str]) -> Output {
    let out = base_cmd(home, store)
        .args(args)
        .output()
        .expect("execute aidememo");
    assert!(
        out.status.success(),
        "aidememo {:?} failed:\nstdout={}\nstderr={}",
        args,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

#[test]
fn mcp_install_antigravity_and_opencode_merge_and_enforce_force() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("home");
    let ag_dir = tmp.path().join("ag-cfg");
    fs::create_dir_all(&home).expect("mkdir home");
    let store = tmp.path().join("wiki.sqlite");

    // Pre-populate Antigravity mcp_config.json to verify merge preservation
    fs::create_dir_all(&ag_dir).expect("mkdir ag");
    fs::write(
        ag_dir.join("mcp_config.json"),
        r#"{"mcpServers":{"other":{"command":"uvx"}}}"#,
    )
    .expect("seed ag config");

    let ag_out = base_cmd(&home, &store)
        .env("ANTIGRAVITY_CONFIG_DIR", &ag_dir)
        .args([
            "mcp-install",
            "--target",
            "antigravity",
            "--source-id",
            "ag-proj",
            "--actor-id",
            "ag-actor",
        ])
        .output()
        .expect("antigravity install");
    assert!(ag_out.status.success());

    let parsed: Value = serde_json::from_str(
        &fs::read_to_string(ag_dir.join("mcp_config.json")).expect("read ag config"),
    )
    .expect("parse ag config");
    assert_eq!(parsed["mcpServers"]["other"]["command"], "uvx");
    assert_eq!(parsed["mcpServers"]["aidememo"]["command"], "aidememo");
    assert_eq!(
        parsed["mcpServers"]["aidememo"]["env"]["AIDEMEMO_ACTOR_ID"],
        "ag-actor"
    );

    // Second install without --force must fail; with --force must overwrite
    let second = base_cmd(&home, &store)
        .env("ANTIGRAVITY_CONFIG_DIR", &ag_dir)
        .args(["mcp-install", "--target", "antigravity"])
        .output()
        .expect("second ag install");
    assert!(!second.status.success());

    let forced = base_cmd(&home, &store)
        .env("ANTIGRAVITY_CONFIG_DIR", &ag_dir)
        .args(["mcp-install", "--target", "antigravity", "--force"])
        .output()
        .expect("forced ag install");
    assert!(forced.status.success());

    // OpenCode target writes ~/.config/opencode/opencode.json
    run_ok(&home, &store, &["mcp-install", "--target", "opencode"]);
    let oc: Value = serde_json::from_str(
        &fs::read_to_string(home.join(".config/opencode/opencode.json")).expect("read opencode"),
    )
    .expect("parse opencode");
    assert_eq!(oc["mcp"]["aidememo"]["type"], "local");
}

#[test]
fn pending_jsonl_list_approve_reject_and_malformed_line_tolerance() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("home");
    fs::create_dir_all(&home).expect("mkdir home");
    let store = tmp.path().join("pending.sqlite");
    let log = tmp.path().join("pending.jsonl");

    fs::write(
        &log,
        concat!(
            "{\"ts_ms\":1,\"content\":\"First pending decision\",\"fact_type\":\"decision\",\"confidence\":0.9,\"source_line\":\"x\"}\n",
            "not valid json\n",
            "{}\n",
            "{\"ts_ms\":2,\"content\":\"Second pending note\",\"fact_type\":\"note\",\"confidence\":0.6,\"source_line\":\"y\"}\n"
        ),
    )
    .expect("write pending log");

    let listed = run_ok(
        &home,
        &store,
        &["pending", "list", "--from", log.to_str().expect("log path")],
    );
    let listed_txt = String::from_utf8_lossy(&listed.stdout);
    assert!(listed_txt.contains("First pending decision"));
    assert!(listed_txt.contains("Second pending note"));

    run_ok(
        &home,
        &store,
        &[
            "pending",
            "approve",
            "--from",
            log.to_str().expect("log path"),
            "--indices",
            "1",
        ],
    );
    run_ok(
        &home,
        &store,
        &[
            "pending",
            "reject",
            "--from",
            log.to_str().expect("log path"),
            "--all",
        ],
    );

    let facts_out = run_ok(&home, &store, &["--json", "fact", "list"]);
    let facts: Value = serde_json::from_slice(&facts_out.stdout).expect("fact list json");
    let arr = facts.as_array().expect("facts array");
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["content"], "First pending decision");
}

#[test]
fn local_source_scope_isolates_typo_hints_and_rejects_cross_source_mutations() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("home");
    fs::create_dir_all(&home).expect("mkdir home");
    let store = tmp.path().join("scope.sqlite");

    let beta_out = run_ok(
        &home,
        &store,
        &[
            "--json",
            "fact",
            "add",
            "The deployment uses PostgreSQL for durable state",
            "--type",
            "note",
            "--entities",
            "Postgres",
            "--source-id",
            "beta",
        ],
    );
    let beta: Value = serde_json::from_slice(&beta_out.stdout).expect("beta json");
    let beta_id = beta["id"].as_str().expect("beta id");

    let alpha_out = run_ok(
        &home,
        &store,
        &[
            "--json",
            "fact",
            "add",
            "The deployment uses PostgreSQL for durable state",
            "--type",
            "note",
            "--entities",
            "Postgrs",
            "--source-id",
            "alpha",
        ],
    );
    let alpha: Value = serde_json::from_slice(&alpha_out.stdout).expect("alpha json");
    let alpha_id = alpha["id"].as_str().expect("alpha id");

    assert!(alpha["existing_similar"].is_null());
    assert!(alpha["entity_name_alternatives"].is_null());

    for args in [
        vec!["fact", "delete", "--source-id", "alpha", beta_id],
        vec![
            "fact",
            "feedback",
            "--helpful",
            "--source-id",
            "alpha",
            beta_id,
        ],
        vec![
            "fact",
            "supersede",
            "--source-id",
            "alpha",
            alpha_id,
            beta_id,
        ],
        vec!["fact", "archive", "--source-id", "alpha", "--ids", beta_id],
    ] {
        let out = base_cmd(&home, &store)
            .args(&args)
            .output()
            .expect("cross-source cmd");
        assert!(!out.status.success(), "cross-source {:?} must fail", args);
    }
}

#[test]
fn auth_rex_completions_and_backend_config_regressions() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("home");
    fs::create_dir_all(&home).expect("mkdir home");
    let store = tmp.path().join("misc.sqlite");

    // Auth generate / login / list / logout
    let tok_out = run_ok(&home, &store, &["auth", "generate", "--bytes", "16"]);
    let tok = String::from_utf8_lossy(&tok_out.stdout).trim().to_string();
    assert_eq!(tok.len(), 32);

    run_ok(
        &home,
        &store,
        &["auth", "login", "http://127.0.0.1:3030/", "--token", &tok],
    );
    let list_out = run_ok(&home, &store, &["auth", "list"]);
    assert!(String::from_utf8_lossy(&list_out.stdout).contains("http://127.0.0.1:3030"));
    run_ok(&home, &store, &["auth", "logout", "http://127.0.0.1:3030"]);

    // Rex status + setup --print
    let rex_status = run_ok(&home, &store, &["--json", "rex", "status"]);
    let rex_json: Value = serde_json::from_slice(&rex_status.stdout).expect("rex status json");
    assert!(
        rex_json.get("store_bindings").is_some()
            && rex_json.get("registry_path").is_some()
            && rex_json.get("setup").is_some()
    );
    run_ok(&home, &store, &["rex", "setup", "--print"]);

    // Completions across supported shells + unknown rejection
    for shell in ["bash", "zsh", "fish", "elvish"] {
        let out = run_ok(&home, &store, &["completions", shell]);
        assert!(!out.stdout.is_empty());
    }
    let bad_shell = base_cmd(&home, &store)
        .args(["completions", "powershell"])
        .output()
        .expect("bad shell");
    assert!(!bad_shell.status.success());

    // Reject redb backend via config set
    let redb_cfg = base_cmd(&home, &store)
        .args(["config", "set", "store.backend", "redb"])
        .output()
        .expect("config set redb");
    assert!(!redb_cfg.status.success());
}
