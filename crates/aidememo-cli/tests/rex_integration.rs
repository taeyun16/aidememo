//! End-to-end integration tests for Rex 1.0.1 optimization & zero-Python worker lane.
//!
//! Each test isolates `HOME`, `--store`, and `--config` inside `tempfile::tempdir()`
//! and stubs `AIDEMEMO_REX_BIN` / coding-agent binaries with lightweight POSIX shell
//! scripts so neither the user's real Rex daemon nor Python is required.

use serde_json::Value;
use std::fs;
use std::io::Write;
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn aidememo_bin() -> &'static str {
    env!("CARGO_BIN_EXE_aidememo")
}

fn write_executable(dir: &Path, name: &str, script: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, script).expect("write executable script");
    let mut perms = fs::metadata(&path).expect("script metadata").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&path, perms).expect("chmod +x script");
    path
}

fn base_cmd(home: &Path, config_path: &Path, store_path: &Path) -> Command {
    let mut cmd = Command::new(aidememo_bin());
    cmd.env("HOME", home)
        .env("AIDEMEMO_CONFIG", config_path)
        // rex setup --force must never follow an inherited profile outside the test home.
        .env_remove("CODEX_HOME")
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("ANTIGRAVITY_CONFIG_DIR")
        .env_remove("HERMES_HOME")
        .env_remove("PI_CODING_AGENT_DIR")
        .env_remove("AIDEMEMO_STORE")
        .env_remove("AIDEMEMO_SESSION_ID")
        .env_remove("AIDEMEMO_SOURCE_ID")
        .env_remove("AIDEMEMO_ACTOR_ID")
        .env_remove("AIDEMEMO_INBOX_ACTOR")
        .env_remove("AIDEMEMO_MCP_AUTH_TOKEN")
        .env_remove("AIDEMEMO_MCP_AUTH_BINDINGS_FILE")
        .env_remove("AIDEMEMO_OFFLINE")
        .env_remove("AIDEMEMO_REX_DISABLE")
        .env_remove("AIDEMEMO_PRIMARY_URL")
        .env_remove("AIDEMEMO_PRIMARY_TOKEN_FILE")
        .env_remove("AIDEMEMO_REX_HOST_METRICS_JSON")
        .env_remove("REX_BLOCK")
        .env_remove("REX_HOST")
        .arg("--store")
        .arg(store_path)
        .arg("--backend")
        .arg("libsqlite");
    cmd
}

#[test]
fn handoff_run_executes_pure_rust_without_python() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("home");
    let bin_dir = tmp.path().join("bin");
    let workspace = tmp.path().join("work");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&bin_dir).unwrap();
    fs::create_dir_all(&workspace).unwrap();

    let cfg = tmp.path().join("aidememo.toml");
    let store = tmp.path().join("wiki.sqlite");
    let log_file = tmp.path().join("worker.log");

    // Shadow python3 with a failing shim so any hidden Python fallback fails loudly.
    write_executable(
        &bin_dir,
        "python3",
        "#!/bin/sh\necho 'python forbidden' >&2\nexit 99\n",
    );

    let fake_claude = write_executable(
        &bin_dir,
        "claude",
        &format!(
            "#!/bin/sh\nif [ -n \"${{OSC7577_TOKEN:-}}\" ]; then echo 'OSC7577_TOKEN leaked' >&2; exit 42; fi\nprintf '%s\\n' \"$*\" >> \"{}\"\nprintf '{{\"summary\":\"verified pure rust worker\",\"done_when_met\":true}}'\n",
            log_file.display()
        ),
    );

    let add_out = base_cmd(&home, &cfg, &store)
        .args([
            "--json",
            "agent",
            "add",
            "claude-worker",
            "--type",
            "claude",
            "--binary",
            fake_claude.to_str().unwrap(),
            "--workspace",
            workspace.to_str().unwrap(),
            "--source-id",
            "team-alpha",
        ])
        .output()
        .unwrap();
    assert!(
        add_out.status.success(),
        "agent add failed: {}",
        String::from_utf8_lossy(&add_out.stderr)
    );

    let sess_out = base_cmd(&home, &cfg, &store)
        .args([
            "--json",
            "session",
            "new",
            "--source-id",
            "team-alpha",
            "Pure Rust run",
        ])
        .output()
        .unwrap();
    assert!(sess_out.status.success());
    let sess_json: Value = serde_json::from_slice(&sess_out.stdout).unwrap();
    let session_id = sess_json["session_id"].as_str().unwrap();

    let send_out = base_cmd(&home, &cfg, &store)
        .args([
            "--json",
            "handoff",
            "send",
            "--from",
            "coordinator",
            "--focus",
            "Check pure rust execution",
            "--done-when",
            "return json summary",
            "claude-worker",
            session_id,
        ])
        .output()
        .unwrap();
    assert!(
        send_out.status.success(),
        "handoff send failed: {}",
        String::from_utf8_lossy(&send_out.stderr)
    );
    let send_json: Value = serde_json::from_slice(&send_out.stdout).unwrap();
    let handoff_id = send_json["handoff_id"].as_str().unwrap();

    let run_out = base_cmd(&home, &cfg, &store)
        .env("PATH", format!("{}:/usr/bin:/bin", bin_dir.display()))
        .env("OSC7577_TOKEN", "secret-parent-token")
        .env_remove("AIDEMEMO_WORKER_LANE_BIN")
        .args(["--json", "handoff", "run", "claude-worker", handoff_id])
        .output()
        .unwrap();
    assert!(
        run_out.status.success(),
        "handoff run failed: stdout={} stderr={}",
        String::from_utf8_lossy(&run_out.stdout),
        String::from_utf8_lossy(&run_out.stderr)
    );
    let run_json: Value = serde_json::from_slice(&run_out.stdout).unwrap();
    assert_eq!(run_json["ok"], true);
    assert_eq!(run_json["assignment_status"], "completed");
    assert!(run_json["result_fact_id"].as_str().is_some());

    let show_out = base_cmd(&home, &cfg, &store)
        .args(["--json", "handoff", "show", handoff_id])
        .output()
        .unwrap();
    assert!(show_out.status.success());
    let show_json: Value = serde_json::from_slice(&show_out.stdout).unwrap();
    assert_eq!(show_json["status"], "completed");
    assert!(show_json["returned_at"].is_u64());
    assert_eq!(
        show_json["result_fact_id"].as_str(),
        run_json["result_fact_id"].as_str()
    );
}

#[test]
fn handoff_send_rex_wake_checks_liveness_and_fails_closed_when_dead() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("home");
    let bin_dir = tmp.path().join("bin");
    let workspace = tmp.path().join("work");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&bin_dir).unwrap();
    fs::create_dir_all(&workspace).unwrap();

    let cfg = tmp.path().join("aidememo.toml");
    let store = tmp.path().join("wiki.sqlite");
    let rex_log = tmp.path().join("rex_wake.log");

    let fake_rex = write_executable(
        &bin_dir,
        "rex",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"{}\"\nif [ \"$1\" = \"block\" ] && [ \"$2\" = \"call\" ]; then\n  if [ \"${{FAKE_REX_DEAD:-0}}\" = \"1\" ]; then\n    echo '{{\"alive\":false,\"pid\":null}}'\n  else\n    echo '{{\"alive\":true,\"pid\":4242,\"argv\":[\"claude\"]}}'\n  fi\n  exit 0\nfi\necho ok\n",
            rex_log.display()
        ),
    );

    assert!(
        base_cmd(&home, &cfg, &store)
            .args([
                "--json",
                "agent",
                "add",
                "claude-pane",
                "--type",
                "claude",
                "--workspace",
                workspace.to_str().unwrap(),
                "--source-id",
                "team-wake",
                "--rex-block",
                "blk-right",
                "--rex-mode",
                "wake",
            ])
            .output()
            .unwrap()
            .status
            .success()
    );

    let sess_out = base_cmd(&home, &cfg, &store)
        .args([
            "--json",
            "session",
            "new",
            "--source-id",
            "team-wake",
            "Wake flow",
        ])
        .output()
        .unwrap();
    let sess_json: Value = serde_json::from_slice(&sess_out.stdout).unwrap();
    let session_id = sess_json["session_id"].as_str().unwrap();

    // Live block wakes cleanly after verifying process liveness.
    let ok_send = base_cmd(&home, &cfg, &store)
        .env("AIDEMEMO_REX_BIN", &fake_rex)
        .args([
            "--json",
            "handoff",
            "send",
            "--from",
            "coordinator",
            "--focus",
            "Inspect\nnewlines",
            "--rex-wake",
            "claude-pane",
            session_id,
        ])
        .output()
        .unwrap();
    assert!(
        ok_send.status.success(),
        "live wake failed: {}",
        String::from_utf8_lossy(&ok_send.stderr)
    );
    let ok_json: Value = serde_json::from_slice(&ok_send.stdout).unwrap();
    assert_eq!(ok_json["rex_wake"]["ok"], true);
    assert_eq!(ok_json["rex_wake"]["block_id"], "blk-right");

    let logged = fs::read_to_string(&rex_log).unwrap();
    assert!(logged.contains("block call -b blk-right process"));
    assert!(logged.contains("send -b blk-right --"));
    assert!(logged.contains("send-key -b blk-right enter"));

    // Dead foreground process must fail-closed on --rex-wake without sending text.
    let dead_send = base_cmd(&home, &cfg, &store)
        .env("AIDEMEMO_REX_BIN", &fake_rex)
        .env("FAKE_REX_DEAD", "1")
        .args([
            "--json",
            "handoff",
            "send",
            "--from",
            "coordinator",
            "--rex-wake",
            "claude-pane",
            session_id,
        ])
        .output()
        .unwrap();
    assert!(!dead_send.status.success());
}

#[test]
fn handoff_run_via_rex_split_invokes_rex_split_and_scrubs_token() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("home");
    let bin_dir = tmp.path().join("bin");
    let workspace = tmp.path().join("work");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&bin_dir).unwrap();
    fs::create_dir_all(&workspace).unwrap();

    let cfg = tmp.path().join("aidememo.toml");
    let store = tmp.path().join("wiki.sqlite");
    let spawn_log = tmp.path().join("rex_spawn.log");

    let fake_rex = write_executable(
        &bin_dir,
        "rex",
        &format!(
            "#!/bin/sh\nif [ -n \"${{OSC7577_TOKEN:-}}\" ]; then exit 77; fi\nprintf '%s\\n' \"$*\" >> \"{}\"\necho '{{\"window_id\":\"win-9\",\"block_ids\":[\"blk-child\"]}}'\n",
            spawn_log.display()
        ),
    );

    assert!(
        base_cmd(&home, &cfg, &store)
            .args([
                "agent",
                "add",
                "codex-split",
                "--type",
                "codex",
                "--workspace",
                workspace.to_str().unwrap(),
                "--rex-block",
                "blk-parent",
                "--rex-mode",
                "split",
            ])
            .output()
            .unwrap()
            .status
            .success()
    );

    let sess_out = base_cmd(&home, &cfg, &store)
        .args(["--json", "session", "new", "Split run"])
        .output()
        .unwrap();
    let sess_json: Value = serde_json::from_slice(&sess_out.stdout).unwrap();
    let session_id = sess_json["session_id"].as_str().unwrap();

    let send_out = base_cmd(&home, &cfg, &store)
        .args([
            "--json",
            "handoff",
            "send",
            "--from",
            "coordinator",
            "codex-split",
            session_id,
        ])
        .output()
        .unwrap();
    let send_json: Value = serde_json::from_slice(&send_out.stdout).unwrap();
    let handoff_id = send_json["handoff_id"].as_str().unwrap();

    let spawn_out = base_cmd(&home, &cfg, &store)
        .env("AIDEMEMO_REX_BIN", &fake_rex)
        .env("OSC7577_TOKEN", "must-be-scrubbed")
        .args([
            "--json",
            "handoff",
            "run",
            "--via",
            "rex",
            "--rex-split",
            "right",
            "codex-split",
            handoff_id,
        ])
        .output()
        .unwrap();
    assert!(
        spawn_out.status.success(),
        "via rex failed: {}",
        String::from_utf8_lossy(&spawn_out.stderr)
    );
    let spawn_json: Value = serde_json::from_slice(&spawn_out.stdout).unwrap();
    assert_eq!(spawn_json["status"], "spawned_in_rex");
    assert_eq!(spawn_json["rex_window_id"], "win-9");
    assert_eq!(spawn_json["rex_block_id"], "blk-child");

    let logged = fs::read_to_string(&spawn_log).unwrap();
    assert!(logged.contains("split -b blk-parent --split=right --focus=false --json --"));
    assert!(logged.contains("handoff run --via direct"));
    assert!(logged.contains(handoff_id));
}

#[test]
fn rex_session_binding_auto_attaches_facts_across_panes() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("home");
    let bin_dir = tmp.path().join("bin");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&bin_dir).unwrap();

    let cfg = tmp.path().join("aidememo.toml");
    let store = tmp.path().join("wiki.sqlite");

    let fake_rex = write_executable(
        &bin_dir,
        "rex",
        "#!/bin/sh\nif [ \"$1\" = \"whoami\" ]; then echo '{\"session_id\":\"rex-sess-42\"}'; exit 0; fi\necho '{}'\n",
    );

    // Pane 1 starts a tracked AideMemo session inside Rex -> persists binding.
    let sess_out = base_cmd(&home, &cfg, &store)
        .env("AIDEMEMO_REX_BIN", &fake_rex)
        .env("REX_BLOCK", "blk-left")
        .args(["--json", "session", "new", "Shared rex thread"])
        .output()
        .unwrap();
    assert!(sess_out.status.success());
    let sess_json: Value = serde_json::from_slice(&sess_out.stdout).unwrap();
    let session_id = sess_json["session_id"].as_str().unwrap();

    // Pane 2 has NO AIDEMEMO_SESSION_ID env var, only REX_BLOCK -> resolves binding.
    let add_out = base_cmd(&home, &cfg, &store)
        .env("AIDEMEMO_REX_BIN", &fake_rex)
        .env("REX_BLOCK", "blk-right")
        .args([
            "--json",
            "fact",
            "add",
            "--type",
            "decision",
            "Use pure Rust worker lane for Rex",
        ])
        .output()
        .unwrap();
    assert!(
        add_out.status.success(),
        "fact add failed: {}",
        String::from_utf8_lossy(&add_out.stderr)
    );
    let fact_json: Value = serde_json::from_slice(&add_out.stdout).unwrap();
    let fact_id = fact_json["id"].as_str().unwrap();

    let get_out = base_cmd(&home, &cfg, &store)
        .args(["--json", "fact", "get", fact_id])
        .output()
        .unwrap();
    assert!(get_out.status.success());
    let get_text = String::from_utf8_lossy(&get_out.stdout);
    assert!(
        get_text.contains(session_id) || get_text.contains("Use pure Rust worker lane for Rex"),
        "unexpected fact get output: {get_text}"
    );
    let status_out = base_cmd(&home, &cfg, &store)
        .env("AIDEMEMO_REX_BIN", &fake_rex)
        .env("REX_BLOCK", "blk-right")
        .args(["--json", "rex", "status"])
        .output()
        .unwrap();
    assert!(status_out.status.success());
    let status_json: Value = serde_json::from_slice(&status_out.stdout).unwrap();
    assert_eq!(
        status_json["active_binding"]["aidememo_session_id"],
        session_id
    );
}

#[test]
fn rex_setup_antigravity_mcp_and_doctor_matrix() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("home");
    let bin_dir = tmp.path().join("bin");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&bin_dir).unwrap();

    let cfg = tmp.path().join("aidememo.toml");
    let store = tmp.path().join("wiki.sqlite");
    let fake_rex = write_executable(
        &bin_dir,
        "rex",
        "#!/bin/sh\nif [ \"$1\" = \"config\" ] && [ \"$2\" = \"check\" ]; then echo 'config check ok'; exit 0; fi\necho '{}'\n",
    );

    let setup_out = base_cmd(&home, &cfg, &store)
        .env("AIDEMEMO_REX_BIN", &fake_rex)
        .args(["--json", "rex", "setup", "--force"])
        .output()
        .unwrap();
    assert!(
        setup_out.status.success(),
        "rex setup failed: {}",
        String::from_utf8_lossy(&setup_out.stderr)
    );
    let setup_json: Value = serde_json::from_slice(&setup_out.stdout).unwrap();
    assert_eq!(setup_json["ok"], true);
    assert_eq!(setup_json["store_lock_retry_ms"], 5000);

    let rex_dir = home.join(".config/rex");
    assert!(rex_dir.join("aidememo.lua").is_file());
    assert!(rex_dir.join("aidememo-events.lua").is_file());
    let init_lua = fs::read_to_string(rex_dir.join("init.lua")).unwrap();
    assert!(init_lua.contains("-- BEGIN aidememo-rex"));
    assert!(init_lua.contains("require(\"aidememo\")"));

    let agy_out = base_cmd(&home, &cfg, &store)
        .args(["mcp-install", "--target", "antigravity"])
        .output()
        .unwrap();
    assert!(
        agy_out.status.success(),
        "mcp-install antigravity failed: {}",
        String::from_utf8_lossy(&agy_out.stderr)
    );
    let mcp_json_path = home.join(".gemini/antigravity/mcp_config.json");
    let mcp_json: Value =
        serde_json::from_str(&fs::read_to_string(&mcp_json_path).unwrap()).unwrap();
    assert!(
        mcp_json["mcpServers"]["aidememo"]["command"]
            .as_str()
            .is_some()
    );

    let doctor_out = base_cmd(&home, &cfg, &store)
        .args(["--json", "doctor"])
        .output()
        .unwrap();
    assert!(
        doctor_out.status.success(),
        "doctor failed: {}",
        String::from_utf8_lossy(&doctor_out.stderr)
    );
    let doctor_json: Value = serde_json::from_slice(&doctor_out.stdout).unwrap();
    assert!(doctor_json["rex"].is_object());
    let agent_names: Vec<&str> = doctor_json["agents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["target"].as_str().unwrap())
        .collect();
    assert_eq!(
        agent_names,
        vec![
            "claude", "hermes", "openclaw", "codex", "cursor", "opencode", "pi"
        ]
    );
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn pick_free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    listener.local_addr().expect("local addr").port()
}

fn wait_for_health(base_url: &str, token: Option<&str>) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let mut req = ureq::get(&format!("{base_url}/health")).timeout(Duration::from_millis(250));
        if let Some(tok) = token {
            req = req.set("Authorization", &format!("Bearer {tok}"));
        }
        if let Ok(resp) = req.call()
            && resp.status() == 200
        {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    unreachable!("mcp-serve failed to pass /health at {base_url}");
}

fn mcp_stdio_batch(
    home: &Path,
    cfg: &Path,
    store: &Path,
    envs: &[(&str, &str)],
    requests: &[Value],
) -> Vec<Value> {
    let mut cmd = base_cmd(home, cfg, store);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let mut child = cmd
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn aidememo mcp");
    {
        let mut stdin = child.stdin.take().expect("mcp stdin");
        for req in requests {
            writeln!(stdin, "{req}").expect("write json-rpc line");
        }
    }
    let out = child.wait_with_output().expect("wait aidememo mcp");
    assert!(
        out.status.success(),
        "aidememo mcp failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("parse mcp json-rpc line"))
        .collect()
}

#[test]
fn project_workspace_shares_facts_across_tabs_and_keeps_other_directories_isolated() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let cfg = home.join(".aidememo/config.toml");
    let store = home.join("wiki.sqlite");
    let root = home.join("app");
    let nested = root.join("src");
    let other = home.join("app-two");
    fs::create_dir_all(&nested).unwrap();
    fs::create_dir_all(&other).unwrap();
    let rex = write_executable(
        &home,
        "rex",
        r#"#!/bin/sh
echo "{\"session_id\":\"s\",\"window_id\":\"w-$REX_BLOCK\",\"block_id\":\"$REX_BLOCK\"}"
"#,
    );
    let run = |block: &str, cwd: &Path, db: &Path, args: &[&str]| {
        let out = base_cmd(&home, &cfg, db)
            .current_dir(cwd)
            .env("AIDEMEMO_REX_BIN", &rex)
            .env("REX_BLOCK", block)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    run(
        "a",
        &root,
        &store,
        &[
            "project",
            "create",
            "app",
            "--workspace",
            ".",
            "--path",
            store.to_str().unwrap(),
        ],
    );
    let added = run(
        "a",
        &nested,
        &store,
        &["--json", "fact", "add", "project-marker"],
    );
    let fact: Value = serde_json::from_str(&added).unwrap();
    run(
        "b",
        &root,
        &store,
        &["fact", "pin", fact["id"].as_str().unwrap()],
    );
    for i in 0..26 {
        run("b", &root, &store, &["fact", "add", &format!("update {i}")]);
    }
    let start = ["--json", "rex", "session-start"];
    let session: Value = serde_json::from_str(&run("b", &root, &store, &start)).unwrap();
    assert_eq!(session["scope"]["write_source_id"], "app");
    assert_eq!(session["recent_facts"][0]["preview"], "project-marker");
    assert_eq!(session["recent_facts"].as_array().unwrap().len(), 3);
    assert_eq!(session["recent_facts"][1]["preview"], "update 25");
    let new: Value = serde_json::from_str(&run(
        "b",
        &root,
        &store,
        &["--json", "fact", "add", "replacement"],
    ))
    .unwrap();
    run(
        "a",
        &nested,
        &store,
        &[
            "fact",
            "supersede",
            fact["id"].as_str().unwrap(),
            new["id"].as_str().unwrap(),
        ],
    );
    for args in [
        &["fact", "list", "--limit", "50"][..],
        &["query", "--bm25-only", "marker"],
        &["search", "--bm25-only", "marker"],
    ] {
        assert!(!run("a", &nested, &store, args).contains("project-marker"));
    }
    assert!(!run("a", &other, &store, &["recent", "--limit", "50"]).contains("replacement"));
    assert!(!run("a", &other, &store, &["fact", "list", "--limit", "50"]).contains("replacement"));
    assert!(
        !run(
            "a",
            &nested,
            &store,
            &["fact", "list", "--source-id", "other", "--limit", "50"]
        )
        .contains("replacement")
    );
    let unrelated: Value =
        serde_json::from_str(&run("a", &nested, &home.join("other.sqlite"), &start)).unwrap();
    assert_eq!(unrelated["scope"]["write_source_id"], "rex-tab:w-a");
}

#[test]
fn rex_three_tier_tab_isolation_and_cross_tab_link_e2e() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("home");
    let bin_dir = tmp.path().join("bin");
    fs::create_dir_all(&home).expect("mkdir home");
    fs::create_dir_all(&bin_dir).expect("mkdir bin");

    let cfg = tmp.path().join("aidememo.toml");
    let store = tmp.path().join("wiki.sqlite");

    let fake_rex = write_executable(
        &bin_dir,
        "rex",
        r#"#!/bin/sh
if [ "$1" = "whoami" ]; then
  case "${REX_BLOCK:-}" in
    blk-a1|blk-a2)
      echo "{\"session_id\":\"sess-1\",\"host_id\":\"mac-local\",\"window_id\":\"win-a\",\"window_label\":\"Alpha\",\"block_id\":\"${REX_BLOCK}\"}"
      ;;
    blk-b1)
      echo '{"session_id":"sess-1","host_id":"mac-local","window_id":"win-b","window_label":"Beta","block_id":"blk-b1"}'
      ;;
    blk-c1)
      echo '{"session_id":"sess-1","host_id":"mac-local","window_id":"win-c","window_label":"Gamma","block_id":"blk-c1"}'
      ;;
    *)
      echo '{"session_id":"sess-1","host_id":"mac-local"}'
      ;;
  esac
  exit 0
fi
if [ "$1" = "window" ] && [ "$2" = "ls" ]; then
  echo '{"session_id":"sess-1","windows":[{"window_id":"win-a","label":"Alpha","focused_block_id":"blk-a1","layers":[{"blocks":[{"host_id":"mac-local"}]}]},{"window_id":"win-b","label":"Beta","focused_block_id":"blk-b1","layers":[{"blocks":[{"host_id":"mac-local"}]}]},{"window_id":"win-c","label":"Gamma","focused_block_id":"blk-c1","layers":[{"blocks":[{"host_id":"mac-local"}]}]}]}'
  exit 0
fi
echo '{}'
"#,
    );

    let run_in_pane = |block: &str, args: &[&str]| {
        let out = base_cmd(&home, &cfg, &store)
            .env("AIDEMEMO_REX_BIN", &fake_rex)
            .env("REX_BLOCK", block)
            .args(args)
            .output()
            .expect("run aidememo in rex pane");
        assert!(
            out.status.success(),
            "pane {block} cmd {args:?} failed: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };

    // Write one fact per tab: Alpha (blk-a1), Beta (blk-b1), Gamma (blk-c1).
    run_in_pane(
        "blk-a1",
        &[
            "--json",
            "fact",
            "add",
            "--type",
            "decision",
            "Alpha tab isolation token xyzalpha",
        ],
    );
    run_in_pane(
        "blk-b1",
        &[
            "--json",
            "fact",
            "add",
            "--type",
            "decision",
            "Beta tab isolation token xyzbeta",
        ],
    );
    run_in_pane(
        "blk-c1",
        &[
            "--json",
            "fact",
            "add",
            "--type",
            "decision",
            "Gamma tab isolation token xyzgamma",
        ],
    );

    // Sibling pane blk-a2 in Tab Alpha shares memory with blk-a1, isolated from Beta & Gamma.
    let a2_list = run_in_pane("blk-a2", &["--json", "fact", "list"]);
    assert!(a2_list.contains("xyzalpha"), "a2 should see Alpha");
    assert!(!a2_list.contains("xyzbeta"), "a2 must not see Beta");
    assert!(!a2_list.contains("xyzgamma"), "a2 must not see Gamma");

    let a2_search_beta = run_in_pane("blk-a2", &["--json", "search", "--bm25-only", "xyzbeta"]);
    assert!(!a2_search_beta.contains("xyzbeta"));

    let b1_list = run_in_pane("blk-b1", &["--json", "fact", "list"]);
    assert!(b1_list.contains("xyzbeta"));
    assert!(!b1_list.contains("xyzalpha"));
    assert!(!b1_list.contains("xyzgamma"));

    // MCP stdio inside Tab Alpha is also strictly isolated before linking.
    let mcp_before = mcp_stdio_batch(
        &home,
        &cfg,
        &store,
        &[
            ("AIDEMEMO_REX_BIN", fake_rex.to_str().expect("rex path")),
            ("REX_BLOCK", "blk-a1"),
        ],
        &[serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "aidememo_search",
                "arguments": { "query": "xyzbeta", "bm25_only": true }
            }
        })],
    );
    let text_before = mcp_before[0]["result"]["content"][0]["text"]
        .as_str()
        .expect("mcp search text");
    assert!(!text_before.contains("xyzbeta"));

    // Link Tab Alpha <-> Tab Beta symmetrically.
    let link_out = run_in_pane("blk-a1", &["--json", "rex", "link", "Beta"]);
    let link_json: Value = serde_json::from_str(&link_out).expect("link json");
    assert_eq!(link_json["ok"], true);

    // Tab Alpha (via sibling pane blk-a2) and Tab Beta (blk-b1) now see each other; Gamma stays isolated.
    let a2_linked = run_in_pane("blk-a2", &["--json", "fact", "list"]);
    assert!(a2_linked.contains("xyzalpha"));
    assert!(a2_linked.contains("xyzbeta"));
    assert!(!a2_linked.contains("xyzgamma"));

    let a2_search_linked = run_in_pane("blk-a2", &["--json", "search", "--bm25-only", "xyzbeta"]);
    assert!(a2_search_linked.contains("xyzbeta"));

    let b1_linked = run_in_pane("blk-b1", &["--json", "fact", "list"]);
    assert!(b1_linked.contains("xyzbeta"));
    assert!(b1_linked.contains("xyzalpha"));
    assert!(!b1_linked.contains("xyzgamma"));

    let c1_isolated = run_in_pane("blk-c1", &["--json", "fact", "list"]);
    assert!(c1_isolated.contains("xyzgamma"));
    assert!(!c1_isolated.contains("xyzalpha"));
    assert!(!c1_isolated.contains("xyzbeta"));

    // MCP stdio in Tab Alpha also observes linked Beta memory while keeping Gamma isolated.
    let mcp_linked = mcp_stdio_batch(
        &home,
        &cfg,
        &store,
        &[
            ("AIDEMEMO_REX_BIN", fake_rex.to_str().expect("rex path")),
            ("REX_BLOCK", "blk-a2"),
        ],
        &[
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "aidememo_search",
                    "arguments": { "query": "xyzbeta", "bm25_only": true }
                }
            }),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "aidememo_search",
                    "arguments": { "query": "xyzgamma", "bm25_only": true }
                }
            }),
        ],
    );
    assert!(
        mcp_linked[0]["result"]["content"][0]["text"]
            .as_str()
            .expect("linked beta text")
            .contains("xyzbeta")
    );
    assert!(
        !mcp_linked[1]["result"]["content"][0]["text"]
            .as_str()
            .expect("gamma text")
            .contains("xyzgamma")
    );

    // Explicit `--source-id *` escapes tab isolation when deliberate global access is requested.
    let global_list = run_in_pane("blk-c1", &["--json", "fact", "list", "--source-id", "*"]);
    assert!(global_list.contains("xyzalpha"));
    assert!(global_list.contains("xyzbeta"));
    assert!(global_list.contains("xyzgamma"));

    // Unlink restores strict symmetric isolation.
    run_in_pane("blk-a1", &["--json", "rex", "unlink", "Beta"]);
    let a2_unlinked = run_in_pane("blk-a2", &["--json", "fact", "list"]);
    assert!(a2_unlinked.contains("xyzalpha"));
    assert!(!a2_unlinked.contains("xyzbeta"));

    let b1_unlinked = run_in_pane("blk-b1", &["--json", "fact", "list"]);
    assert!(b1_unlinked.contains("xyzbeta"));
    assert!(!b1_unlinked.contains("xyzalpha"));
}

#[test]
fn rex_multihost_primary_client_online_offline_sync_e2e() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let primary_home = tmp.path().join("primary_home");
    let client_home = tmp.path().join("client_home");
    let bin_dir = tmp.path().join("bin");
    fs::create_dir_all(&primary_home).expect("mkdir primary_home");
    fs::create_dir_all(&client_home).expect("mkdir client_home");
    fs::create_dir_all(&bin_dir).expect("mkdir bin");

    let primary_cfg = primary_home.join("aidememo.toml");
    let primary_store = tmp.path().join("primary.sqlite");
    let client_cfg = client_home.join("aidememo.toml");
    let client_store = tmp.path().join("client.sqlite");
    let token_file = tmp.path().join("primary.token");
    fs::write(&token_file, "test-cluster-bearer-token\n").expect("write token file");

    let fake_rex = write_executable(
        &bin_dir,
        "rex",
        r#"#!/bin/sh
if [ "$1" = "whoami" ]; then
  echo '{"session_id":"sess-cluster","host_id":"mac-client","window_id":"win-tab1","window_label":"ClientWork","block_id":"blk-client-1"}'
  exit 0
fi
if [ "$1" = "hosts" ]; then
  echo '[{"host_id":"mac-client","is_local":true},{"host_id":"linux-primary","is_local":false}]'
  exit 0
fi
if [ "$1" = "window" ] && [ "$2" = "ls" ]; then
  echo '{"session_id":"sess-cluster","windows":[{"window_id":"win-tab1","label":"ClientWork","focused_block_id":"blk-client-1","layers":[{"blocks":[{"host_id":"mac-client"}]}]}]}'
  exit 0
fi
echo '{}'
"#,
    );

    // 1. Multi-host topology detection via `rex hosts`.
    let hosts_out = base_cmd(&client_home, &client_cfg, &client_store)
        .env("AIDEMEMO_REX_BIN", &fake_rex)
        .env("REX_BLOCK", "blk-client-1")
        .args(["--json", "rex", "hosts"])
        .output()
        .expect("rex hosts");
    assert!(hosts_out.status.success());
    let hosts_json: Value = serde_json::from_slice(&hosts_out.stdout).expect("hosts json");
    assert_eq!(hosts_json["peer_hosts"], 1);
    assert_eq!(hosts_json["recommended_topology"], "primary_client");

    // 2. Start authenticated Primary `mcp-serve` on loopback.
    let port = pick_free_port();
    let port_str = port.to_string();
    let primary_url = format!("http://127.0.0.1:{port}");
    let _primary_guard = ChildGuard(
        base_cmd(&primary_home, &primary_cfg, &primary_store)
            .args([
                "mcp-serve",
                "--port",
                &port_str,
                "--bind",
                "127.0.0.1",
                "--auth-token-file",
                token_file.to_str().expect("token path"),
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn primary mcp-serve"),
    );
    wait_for_health(&primary_url, Some("test-cluster-bearer-token"));

    // 3. Join Client to Primary.
    let join_out = base_cmd(&client_home, &client_cfg, &client_store)
        .env("AIDEMEMO_REX_BIN", &fake_rex)
        .args([
            "--json",
            "rex",
            "join",
            "--url",
            &primary_url,
            "--token-file",
            token_file.to_str().expect("token path"),
        ])
        .output()
        .expect("rex join");
    assert!(
        join_out.status.success(),
        "rex join failed: {}",
        String::from_utf8_lossy(&join_out.stderr)
    );
    let join_json: Value = serde_json::from_slice(&join_out.stdout).expect("join json");
    assert_eq!(join_json["role"], "client");
    assert_eq!(join_json["primary_reachable"], true);

    // 4. Online Client CLI writes route directly to Primary with Tab source_id.
    let cli_add = base_cmd(&client_home, &client_cfg, &client_store)
        .env("AIDEMEMO_REX_BIN", &fake_rex)
        .env("REX_BLOCK", "blk-client-1")
        .args([
            "--json",
            "fact",
            "add",
            "--type",
            "decision",
            "Online client CLI fact c1online",
        ])
        .output()
        .expect("online client fact add");
    assert!(
        cli_add.status.success(),
        "online client fact add failed: {}",
        String::from_utf8_lossy(&cli_add.stderr)
    );

    // Client local cache is still empty; Primary has the fact under `rex-tab:win-tab1`.
    let local_before_sync = base_cmd(&client_home, &client_cfg, &client_store)
        .env("AIDEMEMO_REX_DISABLE", "1")
        .env("AIDEMEMO_OFFLINE", "1")
        .args(["--json", "fact", "list", "--source-id", "*"])
        .output()
        .expect("local list before sync");
    assert!(local_before_sync.status.success());
    assert!(
        !String::from_utf8_lossy(&local_before_sync.stdout).contains("c1online"),
        "online write should land on Primary first, not local cache"
    );

    // 5. Online Client MCP stdio routes tools/call to Primary while preserving Tab source_id.
    let mcp_online = mcp_stdio_batch(
        &client_home,
        &client_cfg,
        &client_store,
        &[
            ("AIDEMEMO_REX_BIN", fake_rex.to_str().expect("rex path")),
            ("REX_BLOCK", "blk-client-1"),
        ],
        &[
            serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "aidememo_fact_add",
                    "arguments": { "content": "Online client MCP fact c1mcp", "fact_type": "decision" }
                }
            }),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "aidememo_search",
                    "arguments": { "query": "c1online", "bm25_only": true }
                }
            }),
        ],
    );
    assert_eq!(mcp_online[0]["result"]["serverInfo"]["name"], "aidememo");
    assert!(
        mcp_online[1]["result"]["content"][0]["text"]
            .as_str()
            .expect("mcp add text")
            .contains("rex-tab:win-tab1")
    );
    assert!(
        mcp_online[2]["result"]["content"][0]["text"]
            .as_str()
            .expect("mcp search text")
            .contains("c1online")
    );

    // 6. Simulated offline fallback writes locally on Client while Primary receives an independent fact.
    let cli_offline = base_cmd(&client_home, &client_cfg, &client_store)
        .env("AIDEMEMO_REX_BIN", &fake_rex)
        .env("REX_BLOCK", "blk-client-1")
        .env("AIDEMEMO_OFFLINE", "1")
        .args([
            "--json",
            "fact",
            "add",
            "--type",
            "lesson",
            "Offline client CLI fact c1offline",
        ])
        .output()
        .expect("offline client fact add");
    assert!(cli_offline.status.success());

    let mcp_offline = mcp_stdio_batch(
        &client_home,
        &client_cfg,
        &client_store,
        &[
            ("AIDEMEMO_REX_BIN", fake_rex.to_str().expect("rex path")),
            ("REX_BLOCK", "blk-client-1"),
            ("AIDEMEMO_OFFLINE", "1"),
        ],
        &[serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "aidememo_fact_add",
                "arguments": { "content": "Offline client MCP fact c1mcpoffline", "fact_type": "lesson" }
            }
        })],
    );
    assert!(
        mcp_offline[0]["result"]["content"][0]["text"]
            .as_str()
            .expect("offline mcp add")
            .contains("rex-tab:win-tab1")
    );

    // Primary writes a direct fact via its own HTTP API while Client was offline.
    let primary_add_resp: Value = ureq::post(&format!("{primary_url}/mcp"))
        .set("Authorization", "Bearer test-cluster-bearer-token")
        .set("Content-Type", "application/json")
        .send_json(serde_json::json!({
            "jsonrpc": "2.0",
            "id": 99,
            "method": "tools/call",
            "params": {
                "name": "aidememo_fact_add",
                "arguments": {
                    "content": "Primary direct fact p1direct",
                    "fact_type": "decision",
                    "source_id": "rex-tab:win-tab1"
                }
            }
        }))
        .expect("primary direct add")
        .into_json()
        .expect("primary add json");
    assert!(primary_add_resp.get("error").is_none());

    // 7. Bidirectional `aidememo rex sync` converges both Primary and Client stores.
    let sync_out = base_cmd(&client_home, &client_cfg, &client_store)
        .env("AIDEMEMO_REX_BIN", &fake_rex)
        .args(["--json", "rex", "sync"])
        .output()
        .expect("rex sync");
    assert!(
        sync_out.status.success(),
        "rex sync failed: stdout={} stderr={}",
        String::from_utf8_lossy(&sync_out.stdout),
        String::from_utf8_lossy(&sync_out.stderr)
    );
    let sync_json: Value = serde_json::from_slice(&sync_out.stdout).expect("rex sync json");
    assert!(sync_json["push"]["facts_inserted"].as_u64().expect("push") >= 2);
    assert!(sync_json["pull"]["facts_inserted"].as_u64().expect("pull") >= 3);

    // Client offline cache now has all 5 facts!
    let client_after = base_cmd(&client_home, &client_cfg, &client_store)
        .env("AIDEMEMO_REX_BIN", &fake_rex)
        .env("REX_BLOCK", "blk-client-1")
        .env("AIDEMEMO_OFFLINE", "1")
        .args(["--json", "fact", "list"])
        .output()
        .expect("client offline list after sync");
    assert!(client_after.status.success());
    let client_text = String::from_utf8_lossy(&client_after.stdout);
    for needle in ["c1online", "c1mcp", "c1offline", "c1mcpoffline", "p1direct"] {
        assert!(
            client_text.contains(needle),
            "client missing {needle} after sync: {client_text}"
        );
    }

    // Primary also has all 5 facts (checked via Primary HTTP endpoint)!
    let primary_list: Value = ureq::post(&format!("{primary_url}/mcp"))
        .set("Authorization", "Bearer test-cluster-bearer-token")
        .set("Content-Type", "application/json")
        .send_json(serde_json::json!({
            "jsonrpc": "2.0",
            "id": 100,
            "method": "tools/call",
            "params": {
                "name": "aidememo_fact_list",
                "arguments": { "source_id": "rex-tab:win-tab1", "limit": 20 }
            }
        }))
        .expect("primary list")
        .into_json()
        .expect("primary list json");
    let primary_text = primary_list["result"]["content"][0]["text"]
        .as_str()
        .expect("primary list text");
    for needle in ["c1online", "c1mcp", "c1offline", "c1mcpoffline", "p1direct"] {
        assert!(
            primary_text.contains(needle),
            "primary missing {needle} after sync: {primary_text}"
        );
    }

    // Second `rex sync` is idempotent.
    let sync_again = base_cmd(&client_home, &client_cfg, &client_store)
        .env("AIDEMEMO_REX_BIN", &fake_rex)
        .args(["--json", "rex", "sync"])
        .output()
        .expect("second rex sync");
    assert!(sync_again.status.success());
    let sync_again_json: Value =
        serde_json::from_slice(&sync_again.stdout).expect("second sync json");
    assert_eq!(sync_again_json["push"]["facts_inserted"], 0);
    assert_eq!(sync_again_json["pull"]["facts_inserted"], 0);
}

#[test]
fn rex_four_tier_multi_session_discovery_and_tab_move_lineage_e2e() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("home");
    let bin_dir = tmp.path().join("bin");
    let state_dir = tmp.path().join("rex_state");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&bin_dir).unwrap();
    fs::create_dir_all(&state_dir).unwrap();
    fs::write(state_dir.join("tab_session"), "sess-work").unwrap();

    let cfg = tmp.path().join("aidememo.toml");
    let store = tmp.path().join("wiki.sqlite");
    let fake_rex = write_executable(
        &bin_dir,
        "rex",
        &format!(
            r#"#!/bin/sh
STATE_FILE="{state}/tab_session"
CUR_SESS="$(cat "$STATE_FILE")"
case "$1" in
  whoami)
    if [ "${{REX_BLOCK:-}}" = "blk-work-1" ]; then
      echo "{{\"session_id\":\"${{CUR_SESS}}\",\"host_id\":\"mac-local\",\"window_id\":\"win-move\",\"window_label\":\"aidememo\",\"block_id\":\"blk-work-1\"}}"
    elif [ "${{REX_BLOCK:-}}" = "blk-fut-1" ]; then
      echo '{{"session_id":"sess-future","host_id":"mac-local","window_id":"win-fut","window_label":"FutureTab","block_id":"blk-fut-1"}}'
    else
      echo '{{"session_id":"sess-work","host_id":"mac-local"}}'
    fi
    exit 0
    ;;
  session)
    if [ "$2" = "ls" ]; then
      echo '{{"sessions":[{{"session_id":"sess-work","label":"work"}},{{"session_id":"sess-future","label":"Future"}}]}}'
      exit 0
    fi
    ;;
  window)
    if [ "$2" = "ls" ]; then
      SESS="sess-work"
      while [ "$#" -gt 0 ]; do
        if [ "$1" = "-s" ]; then SESS="$2"; shift 2; continue; fi
        shift
      done
      if [ "$SESS" = "sess-work" ]; then
        if [ "$CUR_SESS" = "sess-work" ]; then
          echo '{{"session_id":"sess-work","windows":[{{"window_id":"win-move","label":"aidememo","focused_block_id":"blk-work-1","layers":[{{"blocks":[{{"block_id":"blk-work-1","host_id":"mac-local"}}]}}]}}]}}'
        else
          echo '{{"session_id":"sess-work","windows":[]}}'
        fi
      else
        if [ "$CUR_SESS" = "sess-future" ]; then
          echo '{{"session_id":"sess-future","windows":[{{"window_id":"win-move","label":"aidememo","focused_block_id":"blk-work-1","layers":[{{"blocks":[{{"block_id":"blk-work-1","host_id":"mac-local"}}]}}]}},{{"window_id":"win-fut","label":"FutureTab","focused_block_id":"blk-fut-1","layers":[{{"blocks":[{{"block_id":"blk-fut-1","host_id":"mac-local"}}]}}]}}]}}'
        else
          echo '{{"session_id":"sess-future","windows":[{{"window_id":"win-fut","label":"FutureTab","focused_block_id":"blk-fut-1","layers":[{{"blocks":[{{"block_id":"blk-fut-1","host_id":"mac-local"}}]}}]}}]}}'
        fi
      fi
      exit 0
    elif [ "$2" = "move" ]; then
      echo "sess-future" > "$STATE_FILE"
      echo '{{"ok":true}}'
      exit 0
    fi
    ;;
esac
echo '{{}}'
"#,
            state = state_dir.display()
        ),
    );

    // 1. Both `work` and `Future` sessions and their tabs are visible (`rex sessions` + `rex tabs`).
    let sessions_out = base_cmd(&home, &cfg, &store)
        .env("AIDEMEMO_REX_BIN", &fake_rex)
        .env("REX_BLOCK", "blk-work-1")
        .args(["--json", "rex", "sessions"])
        .output()
        .unwrap();
    assert!(sessions_out.status.success());
    let sessions_json: Value = serde_json::from_slice(&sessions_out.stdout).unwrap();
    assert_eq!(sessions_json["sessions"].as_array().unwrap().len(), 2);

    let tabs_out = base_cmd(&home, &cfg, &store)
        .env("AIDEMEMO_REX_BIN", &fake_rex)
        .env("REX_BLOCK", "blk-work-1")
        .args(["--json", "rex", "tabs"])
        .output()
        .unwrap();
    assert!(tabs_out.status.success());
    let tabs_json: Value = serde_json::from_slice(&tabs_out.stdout).unwrap();
    assert_eq!(tabs_json["tabs"].as_array().unwrap().len(), 2);

    // 2. Write a fact inside `win-move` while it belongs to `work`.
    let add_out = base_cmd(&home, &cfg, &store)
        .env("AIDEMEMO_REX_BIN", &fake_rex)
        .env("REX_BLOCK", "blk-work-1")
        .args([
            "--json",
            "fact",
            "add",
            "--type",
            "decision",
            "4-tier work fact wmove1",
        ])
        .output()
        .unwrap();
    assert!(add_out.status.success());
    let add_json: Value = serde_json::from_slice(&add_out.stdout).unwrap();
    let fid = add_json["id"].as_str().expect("fact id");
    let get_out = base_cmd(&home, &cfg, &store)
        .env("AIDEMEMO_REX_BIN", &fake_rex)
        .env("REX_BLOCK", "blk-work-1")
        .args(["--json", "fact", "get", fid])
        .output()
        .unwrap();
    assert!(get_out.status.success());
    let get_json: Value = serde_json::from_slice(&get_out.stdout).unwrap();
    assert_eq!(get_json["source_id"], "rex-tab:win-move");

    // 3. Move `win-move` from `work` to `Future`: lineage records move while memory stays 100% intact.
    let mv_out = base_cmd(&home, &cfg, &store)
        .env("AIDEMEMO_REX_BIN", &fake_rex)
        .env("REX_BLOCK", "blk-work-1")
        .args(["--json", "rex", "move-tab", "--to", "Future"])
        .output()
        .unwrap();
    assert!(
        mv_out.status.success(),
        "move-tab failed: {}",
        String::from_utf8_lossy(&mv_out.stderr)
    );
    let mv_json: Value = serde_json::from_slice(&mv_out.stdout).unwrap();
    assert_eq!(mv_json["from_session_id"], "sess-work");
    assert_eq!(mv_json["to_session_id"], "sess-future");
    assert_eq!(mv_json["source_id"], "rex-tab:win-move");
    assert_eq!(mv_json["session_history"].as_array().unwrap().len(), 1);

    // Reading inside `blk-work-1` after the move sees `wmove1` AND `rex status` shows the move!
    let list_after = base_cmd(&home, &cfg, &store)
        .env("AIDEMEMO_REX_BIN", &fake_rex)
        .env("REX_BLOCK", "blk-work-1")
        .args(["--json", "fact", "list"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&list_after.stdout).contains("wmove1"));

    let status_after = base_cmd(&home, &cfg, &store)
        .env("AIDEMEMO_REX_BIN", &fake_rex)
        .env("REX_BLOCK", "blk-work-1")
        .args(["--json", "rex", "status"])
        .output()
        .unwrap();
    let status_json: Value = serde_json::from_slice(&status_after.stdout).unwrap();
    assert_eq!(status_json["scope"]["rex_session_id"], "sess-future");
    assert_eq!(status_json["scope"]["session_moves"], 1);

    // 4. Cross-session `rex link --session Future` exposes `FutureTab` facts to `blk-work-1` while writing keeps `rex-tab:win-move`.
    assert!(
        base_cmd(&home, &cfg, &store)
            .env("AIDEMEMO_REX_BIN", &fake_rex)
            .env("REX_BLOCK", "blk-fut-1")
            .args([
                "--json",
                "fact",
                "add",
                "--type",
                "note",
                "Future session fact ftab1",
            ])
            .output()
            .unwrap()
            .status
            .success()
    );
    let link_out = base_cmd(&home, &cfg, &store)
        .env("AIDEMEMO_REX_BIN", &fake_rex)
        .env("REX_BLOCK", "blk-work-1")
        .args(["--json", "rex", "link", "Future:FutureTab"])
        .output()
        .unwrap();
    assert!(
        link_out.status.success(),
        "cross-session link failed: {}",
        String::from_utf8_lossy(&link_out.stderr)
    );
    let list_linked = base_cmd(&home, &cfg, &store)
        .env("AIDEMEMO_REX_BIN", &fake_rex)
        .env("REX_BLOCK", "blk-work-1")
        .args(["--json", "fact", "list"])
        .output()
        .unwrap();
    let linked_text = String::from_utf8_lossy(&list_linked.stdout);
    assert!(linked_text.contains("wmove1"));
    assert!(linked_text.contains("ftab1"));
}

#[test]
fn rex_cross_session_and_auto_spare_host_handoff_with_patch_e2e() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("home");
    let bin_dir = tmp.path().join("bin");
    let sender_ws = tmp.path().join("sender_repo");
    let worker_ws = tmp.path().join("worker_repo");
    let rex_log = tmp.path().join("rex_invocations.log");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&bin_dir).unwrap();
    fs::create_dir_all(&sender_ws).unwrap();
    fs::create_dir_all(&worker_ws).unwrap();

    // Prepare git repo in sender_ws with an uncommitted change, and a clean clone/init at base in worker_ws.
    for dir in [&sender_ws, &worker_ws] {
        assert!(
            Command::new("git")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .args(["init", "-q"])
                .current_dir(dir)
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("git")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .args(["config", "user.email", "test@aidememo.local"])
                .current_dir(dir)
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("git")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .args(["config", "user.name", "Test"])
                .current_dir(dir)
                .status()
                .unwrap()
                .success()
        );
        fs::write(dir.join("lib.txt"), "v1\n").unwrap();
        assert!(
            Command::new("git")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .args(["add", "lib.txt"])
                .current_dir(dir)
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("git")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .args(["-c", "commit.gpgsign=false", "commit", "-q", "-m", "init"])
                .current_dir(dir)
                .status()
                .unwrap()
                .success()
        );
    }
    fs::write(sender_ws.join("lib.txt"), "v1\nv2-from-sender\n").unwrap();

    let cfg = tmp.path().join("aidememo.toml");
    let store = tmp.path().join("wiki.sqlite");
    let token = "test-offload-token";
    fs::create_dir_all(home.join(".aidememo")).unwrap();
    fs::write(home.join(".aidememo/primary.token"), format!("{token}\n")).unwrap();

    // Start Primary HTTP mcp-serve representing Host A.
    let port = pick_free_port();
    let _primary_guard = ChildGuard(
        Command::new(aidememo_bin())
            .env("HOME", &home)
            .env("AIDEMEMO_CONFIG", &cfg)
            .args([
                "--store",
                store.to_str().unwrap(),
                "--backend",
                "libsqlite",
                "mcp-serve",
                "--port",
                &port.to_string(),
                "--bind",
                "127.0.0.1",
                "--auth-token",
                token,
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn primary mcp-serve"),
    );
    let primary_url = format!("http://127.0.0.1:{port}");
    wait_for_health(&primary_url, Some(token));

    let fake_rex = write_executable(
        &bin_dir,
        "rex",
        &format!(
            r#"#!/bin/sh
echo "$*" >> "{log}"
case "$*" in
  *"whoami --json"*)
    if [ "${{REX_BLOCK:-}}" = "blk-sender" ]; then
      echo '{{"session_id":"sess-work","host_id":"mac-air","window_id":"win-sender","window_label":"SenderTab","block_id":"blk-sender"}}'
    else
      echo '{{"session_id":"sess-future","host_id":"mac-pro","window_id":"win-recv","window_label":"ReceiverTab","block_id":"blk-recv"}}'
    fi
    exit 0
    ;;
  *"session ls --json"*)
    echo '{{"sessions":[{{"session_id":"sess-work","label":"work"}},{{"session_id":"sess-future","label":"Future"}}]}}'
    exit 0
    ;;
  *"window ls"*)
    echo '{{"session_id":"sess-future","windows":[{{"window_id":"win-recv","label":"ReceiverTab","focused_block_id":"blk-recv","layers":[{{"blocks":[{{"block_id":"blk-recv","host_id":"mac-pro"}}]}}]}}]}}'
    exit 0
    ;;
  *"hosts check --json"*)
    echo '{{"hosts":[{{"label":"spare-pro","id":"host-pro","status":"reachable","endpoint":"spare-pro"}}]}}'
    exit 0
    ;;
  *"hosts --json"*)
    echo '{{"hosts":[{{"host":{{"id":"host-pro","label":"spare-pro","endpoints":["spare-pro"]}}}}]}}'
    exit 0
    ;;
esac
echo '{{}}'
"#,
            log = rex_log.display()
        ),
    );

    let fake_claude = write_executable(
        &bin_dir,
        "claude",
        r#"#!/bin/sh
cat >/dev/null
printf '{"summary":"applied patch and passed tests on spare host","changed_files":["lib.txt"],"validations":["ok"],"done_when_met":true,"blockers":[]}'
"#,
    );

    // Seed host telemetry override: local Host A overloaded (8/8 load, 512MB), `spare-pro` idle (16 cores, 0.2 load, 24GB).
    let metrics_json = serde_json::json!([
        {"is_local": true, "cpu_cores": 8, "load_avg_1m": 7.9, "avail_ram_mb": 512, "pane_count": 14},
        {"label": "spare-pro", "reachable": true, "cpu_cores": 16, "load_avg_1m": 0.2, "avail_ram_mb": 24576, "pane_count": 1}
    ])
    .to_string();

    // 1. `aidememo rex hosts --probe` selects `spare-pro`.
    let hosts_out = base_cmd(&home, &cfg, &store)
        .env("AIDEMEMO_REX_BIN", &fake_rex)
        .env("AIDEMEMO_REX_HOST_METRICS_JSON", &metrics_json)
        .args(["--json", "rex", "hosts", "--probe"])
        .output()
        .unwrap();
    assert!(hosts_out.status.success());
    let hosts_json: Value = serde_json::from_slice(&hosts_out.stdout).unwrap();
    assert_eq!(hosts_json["recommended_offload_host"], "spare-pro");

    // 2. Register worker agent and create tracked session in Sender tab (`blk-sender`).
    assert!(
        base_cmd(&home, &cfg, &store)
            .args([
                "agent",
                "add",
                "remote-worker",
                "--type",
                "claude",
                "--binary",
                fake_claude.to_str().unwrap(),
                "--workspace",
                worker_ws.to_str().unwrap(),
            ])
            .output()
            .unwrap()
            .status
            .success()
    );
    let sess_out = base_cmd(&home, &cfg, &store)
        .env("AIDEMEMO_REX_BIN", &fake_rex)
        .env("REX_BLOCK", "blk-sender")
        .args(["--json", "session", "new", "OffloadTask"])
        .output()
        .unwrap();
    assert!(sess_out.status.success());
    let sess_json: Value = serde_json::from_slice(&sess_out.stdout).unwrap();
    let sess_id = sess_json["session_id"].as_str().unwrap().to_string();

    // 3. Agent MCP `aidememo_handoff_inbox(action="hosts")` + `aidememo_handoff` with `--rex-host auto`, `--rex-session Future`, `--with-patch`.
    let mcp_res = mcp_stdio_batch(
        &home,
        &cfg,
        &store,
        &[
            ("AIDEMEMO_REX_BIN", fake_rex.to_str().unwrap()),
            ("AIDEMEMO_REX_HOST_METRICS_JSON", &metrics_json),
            ("REX_BLOCK", "blk-sender"),
            ("AIDEMEMO_SESSION_ID", &sess_id),
            ("AIDEMEMO_ACTOR_ID", "coord"),
        ],
        &[
            serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
            serde_json::json!({
                "jsonrpc":"2.0","id":2,"method":"tools/call",
                "params":{"name":"aidememo_handoff_inbox","arguments":{"action":"hosts","probe":true}}
            }),
            serde_json::json!({
                "jsonrpc":"2.0","id":3,"method":"tools/call",
                "params":{
                    "name":"aidememo_handoff",
                    "arguments":{
                        "to_actor":"remote-worker",
                        "focus":"Apply patch and verify tests on spare host",
                        "done_when":"Patch applied and report returned",
                        "dispatch":true,
                        "rex_host":"auto",
                        "rex_session":"Future",
                        "workspace":sender_ws.to_str().unwrap(),
                        "with_patch":true
                    }
                }
            }),
        ],
    );
    let hosts_mcp: Value =
        serde_json::from_str(mcp_res[1]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(hosts_mcp["recommended_offload_host"], "spare-pro");
    let handoff_mcp: Value =
        serde_json::from_str(mcp_res[2]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let hid = handoff_mcp["handoff_id"].as_str().unwrap().to_string();
    assert_eq!(handoff_mcp["target_host"], "spare-pro");
    assert_eq!(handoff_mcp["target_rex_session"], "Future");
    assert_eq!(handoff_mcp["has_git_patch"], true);

    // 4. Receiver running inside a completely DIFFERENT Tab & Session (`blk-recv` / `Future`) sees the handoff in inbox!
    let inbox_other_tab = base_cmd(&home, &cfg, &store)
        .env("AIDEMEMO_REX_BIN", &fake_rex)
        .env("REX_BLOCK", "blk-recv")
        .args(["--json", "handoff", "inbox", "--actor-id", "remote-worker"])
        .output()
        .unwrap();
    assert!(inbox_other_tab.status.success());
    let inbox_text = String::from_utf8_lossy(&inbox_other_tab.stdout);
    assert!(
        inbox_text.contains(&hid),
        "cross-tab/cross-session inbox must show addressed handoff: {inbox_text}"
    );

    // 5. Simulate direct remote worker execution talking back to Primary via `--primary-url` & applying git_patch!
    let token_path = home.join(".aidememo/primary.token");
    let run_remote = base_cmd(&home, &cfg, &tmp.path().join("unused_remote.sqlite"))
        .env("AIDEMEMO_REX_BIN", &fake_rex)
        .args([
            "--json",
            "handoff",
            "run",
            "--via",
            "direct",
            "--primary-url",
            &primary_url,
            "--token-file",
            token_path.to_str().unwrap(),
            "--apply-patch",
            "--workspace",
            worker_ws.to_str().unwrap(),
            "remote-worker",
            &hid,
        ])
        .output()
        .unwrap();
    assert!(
        run_remote.status.success(),
        "remote primary-url worker_lane failed: stdout={} stderr={}",
        String::from_utf8_lossy(&run_remote.stdout),
        String::from_utf8_lossy(&run_remote.stderr)
    );
    let run_json: Value = serde_json::from_slice(&run_remote.stdout).unwrap();
    assert_eq!(run_json["ok"], true);
    assert_eq!(run_json["assignment_status"], "completed");

    // Verify git_patch was cleanly applied on worker_ws!
    let worker_file = fs::read_to_string(worker_ws.join("lib.txt")).unwrap();
    assert!(worker_file.contains("v2-from-sender"));

    // Verify result fact landed in sender's Tab namespace on Primary!
    let sender_facts = base_cmd(&home, &cfg, &store)
        .env("AIDEMEMO_REX_BIN", &fake_rex)
        .env("REX_BLOCK", "blk-sender")
        .args(["--json", "fact", "list"])
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&sender_facts.stdout).contains("applied patch and passed tests")
    );
}

#[test]
fn rex_setup_auto_bootstraps_detected_agents_hooks_and_session_start_context_e2e() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("home");
    let bin_dir = tmp.path().join("bin");
    let repo_a = tmp.path().join("repo-frontend");
    let repo_b = tmp.path().join("repo-backend");
    for d in [
        home.join(".claude"),
        home.join(".codex"),
        home.join(".pi/agent"),
        home.join(".gemini/antigravity"),
        bin_dir.clone(),
        repo_a.clone(),
        repo_b.clone(),
    ] {
        fs::create_dir_all(d).unwrap();
    }
    fs::write(
        home.join(".claude/settings.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "theme": "dark",
            "hooks": {
                "SessionStart": [{
                    "hooks": [{"type": "command", "command": "rex __internal session-start --agent claude", "timeout": 5}]
                }]
            }
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        home.join(".codex/hooks.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "hooks": {
                "SessionStart": [{
                    "hooks": [{"type": "command", "command": "rex __internal session-start --agent codex", "timeout": 5}]
                }]
            }
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        home.join(".codex/config.toml"),
        concat!(
            "[mcp_servers.aidememo]\n",
            "command = \"aidememo\"\n",
            "args = [\"mcp\"]\n",
            "env_vars = [\"USER_VAR\"]\n\n",
            "[mcp_servers.aidememo.env]\n",
            "USER_STATIC = \"preserved\"\n",
        ),
    )
    .unwrap();

    let claude_log = tmp.path().join("claude_mcp.log");
    let fake_rex = write_executable(
        &bin_dir,
        "rex",
        r#"#!/bin/sh
case "$1" in
  config) if [ "$2" = "check" ]; then echo "config check ok"; exit 0; fi ;;
  whoami)
    if [ "${REX_BLOCK:-}" = "blk-b2" ]; then
      echo '{"session_id":"sess-work","session_label":"work","host_id":"mac-local","window_id":"w2","window_label":"backend","block_id":"blk-b2"}'
    else
      echo '{"session_id":"sess-work","session_label":"work","host_id":"mac-local","window_id":"w1","window_label":"frontend","block_id":"blk-b1"}'
    fi
    exit 0 ;;
esac
echo '{}'
"#,
    );
    write_executable(
        &bin_dir,
        "claude",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"{}\"\nif [ \"$1\" = \"mcp\" ] && [ \"$2\" = \"list\" ]; then echo 'aidememo: stdio'; fi\n",
            claude_log.display()
        ),
    );
    let path_env = format!("{}:/usr/bin:/bin", bin_dir.display());
    let run_zero = |cwd: &Path, block: Option<&str>, args: &[&str]| {
        let mut c = Command::new(aidememo_bin());
        for var in [
            "AIDEMEMO_STORE",
            "AIDEMEMO_CONFIG",
            "AIDEMEMO_SESSION_ID",
            "AIDEMEMO_SOURCE_ID",
            "AIDEMEMO_ACTOR_ID",
            "AIDEMEMO_REX_DISABLE",
            "CLAUDE_CONFIG_DIR",
            "CODEX_HOME",
            "HERMES_HOME",
            "PI_CODING_AGENT_DIR",
            "ANTIGRAVITY_CONFIG_DIR",
            "REX_HOST",
            "REX_BLOCK",
        ] {
            c.env_remove(var);
        }
        c.current_dir(cwd)
            .env("HOME", &home)
            .env("PATH", &path_env)
            .env("AIDEMEMO_REX_BIN", &fake_rex);
        if let Some(b) = block {
            c.env("REX_BLOCK", b);
        }
        c.args(args).output().expect("run aidememo")
    };

    // 1. Run `rex setup` once (no `--store`), then idempotently with `--force`.
    let setup = run_zero(&repo_a, None, &["--json", "rex", "setup"]);
    assert!(
        setup.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&setup.stderr)
    );
    let setup_json: Value = serde_json::from_slice(&setup.stdout).unwrap();
    let expected_store = home.join(".aidememo/store.sqlite");
    assert_eq!(setup_json["store_promoted"], true);
    assert_eq!(
        setup_json["store_path"].as_str().unwrap(),
        expected_store.to_str().unwrap()
    );
    assert!(expected_store.is_file());
    let cfg_body = fs::read_to_string(home.join(".aidememo/config.toml")).unwrap();
    assert!(cfg_body.contains("~/.aidememo/store.sqlite"));

    assert!(home.join(".agents/skills/aidememo/SKILL.md").is_file());
    assert!(home.join(".claude/skills/aidememo/SKILL.md").is_file());
    assert!(home.join(".pi/agent/skills/aidememo/SKILL.md").is_file());

    let claude_calls = fs::read_to_string(&claude_log).unwrap();
    assert!(claude_calls.contains("mcp add -s user aidememo"));
    assert!(claude_calls.contains("AIDEMEMO_INBOX_ACTOR=claude"));
    assert!(claude_calls.contains(expected_store.to_str().unwrap()));

    let codex_cfg = fs::read_to_string(home.join(".codex/config.toml")).unwrap();
    assert!(codex_cfg.contains(expected_store.to_str().unwrap()));
    let codex_toml: toml::Value = codex_cfg.parse().unwrap();
    let codex_aidememo = &codex_toml["mcp_servers"]["aidememo"];
    assert_eq!(
        codex_aidememo["env"]["AIDEMEMO_INBOX_ACTOR"].as_str(),
        Some("codex")
    );
    assert_eq!(
        codex_aidememo["env_vars"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect::<Vec<_>>(),
        vec!["USER_VAR", "REX_BLOCK"]
    );
    assert_eq!(
        codex_aidememo["env"]["USER_STATIC"].as_str(),
        Some("preserved")
    );
    let agy_cfg = fs::read_to_string(home.join(".gemini/antigravity/mcp_config.json")).unwrap();
    assert!(agy_cfg.contains(expected_store.to_str().unwrap()));

    let setup_again = run_zero(&repo_a, None, &["--json", "rex", "setup", "--force"]);
    assert!(setup_again.status.success());

    let codex_toml_again: toml::Value = fs::read_to_string(home.join(".codex/config.toml"))
        .unwrap()
        .parse()
        .unwrap();
    let codex_aidememo_again = &codex_toml_again["mcp_servers"]["aidememo"];
    assert_eq!(
        codex_aidememo_again["env_vars"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect::<Vec<_>>(),
        vec!["USER_VAR", "REX_BLOCK"]
    );
    assert_eq!(
        codex_aidememo_again["env"]["USER_STATIC"].as_str(),
        Some("preserved")
    );

    let claude_settings: Value =
        serde_json::from_str(&fs::read_to_string(home.join(".claude/settings.json")).unwrap())
            .unwrap();
    assert_eq!(claude_settings["theme"], "dark");
    let claude_hooks = claude_settings["hooks"]["SessionStart"].as_array().unwrap();
    assert_eq!(claude_hooks.len(), 2);

    let codex_hooks: Value =
        serde_json::from_str(&fs::read_to_string(home.join(".codex/hooks.json")).unwrap()).unwrap();
    assert_eq!(
        codex_hooks["hooks"]["SessionStart"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    // 2. Two panes in separate repo dirs share ~/.aidememo/store.sqlite cleanly with tab isolation!
    let add_out = run_zero(
        &repo_a,
        Some("blk-b1"),
        &[
            "fact",
            "add",
            "Use shared token schema",
            "--type",
            "decision",
        ],
    );
    assert!(
        add_out.status.success(),
        "fact add stderr: {}",
        String::from_utf8_lossy(&add_out.stderr)
    );
    let sess = run_zero(
        &repo_a,
        Some("blk-b1"),
        &["--json", "session", "new", "Cross-repo task"],
    );
    assert!(
        sess.status.success(),
        "session new stderr: {}",
        String::from_utf8_lossy(&sess.stderr)
    );
    let sid = serde_json::from_slice::<Value>(&sess.stdout).unwrap()["session_id"]
        .as_str()
        .unwrap()
        .to_string();
    let add_agent = run_zero(
        &repo_a,
        Some("blk-b1"),
        &["agent", "add", "codex", "--type", "codex"],
    );
    assert!(
        add_agent.status.success(),
        "agent add stderr: {}",
        String::from_utf8_lossy(&add_agent.stderr)
    );
    let send_out = run_zero(
        &repo_a,
        Some("blk-b1"),
        &[
            "handoff",
            "send",
            "--from",
            "coordinator",
            "codex",
            &sid,
            "--rex-session",
            "work",
            "--rex-tab",
            "backend",
            "--focus",
            "Implement token validator",
            "--done-when",
            "validator tests pass",
        ],
    );
    assert!(
        send_out.status.success(),
        "handoff send stderr: {}",
        String::from_utf8_lossy(&send_out.stderr)
    );

    let ss_b = run_zero(
        &repo_b,
        Some("blk-b2"),
        &["rex", "session-start", "--agent", "codex"],
    );
    assert!(ss_b.status.success());
    let ss_b_txt = String::from_utf8_lossy(&ss_b.stdout);
    assert!(
        ss_b_txt.contains("session=work")
            && ss_b_txt.contains("tab=backend")
            && ss_b_txt.contains("source=rex-tab:w2")
            && ss_b_txt.contains("Implement token validator"),
        "backend session-start missing expected context:\n{ss_b_txt}"
    );

    let ss_a = run_zero(
        &repo_a,
        Some("blk-b1"),
        &["rex", "session-start", "--agent", "claude"],
    );
    assert!(ss_a.status.success());
    let ss_a_txt = String::from_utf8_lossy(&ss_a.stdout);
    assert!(
        ss_a_txt.contains("Use shared token schema"),
        "frontend session-start missing tab memory:\n{ss_a_txt}"
    );
}

#[test]
fn regent_primary_dispatch_resume_retry_and_return_without_local_sync() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let cfg = home.join("aidememo.toml");
    fs::write(&cfg, "[search]\nauto_hybrid = false\n").unwrap();
    let client = home.join("replica.sqlite");
    let primary = home.join("primary.sqlite");
    let token = home.join("token");
    fs::write(&token, "test-regent-primary").unwrap();
    let port = pick_free_port();
    let url = format!("http://127.0.0.1:{port}");
    let start = || {
        let guard = ChildGuard(
            base_cmd(home, &cfg, &primary)
                .env("AIDEMEMO_SESSION_ID", "unrelated-server-session")
                .env("HERMES_KANBAN_BOARD", "unrelated-board")
                .args([
                    "mcp-serve",
                    "--port",
                    &port.to_string(),
                    "--auth-token-file",
                ])
                .arg(&token)
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        wait_for_health(&url, Some("test-regent-primary"));
        guard
    };
    let remote = || {
        let mut c = base_cmd(home, &cfg, &client);
        c.env("AIDEMEMO_PRIMARY_URL", &url)
            .env("AIDEMEMO_PRIMARY_TOKEN_FILE", &token)
            .arg("--json");
        c
    };
    let run = |cmd: &mut Command| {
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "{cmd:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    let send = [
        "handoff",
        "send",
        "reviewer",
        "--allow-unregistered",
        "--auto-session",
        "--source-id",
        "rex-tab:w1",
        "--from",
        "regent",
        "--upstream-system",
        "regent",
        "--upstream-task-id",
        "host::w1",
        "--idempotency-key",
        "dispatch-1",
        "--focus",
        "Review",
    ];
    let local_only = base_cmd(home, &cfg, &client)
        .args(send)
        .arg("--require-primary")
        .output()
        .unwrap();
    assert!(!local_only.status.success());
    assert!(!client.exists());
    let server = start();
    let receipts = std::thread::scope(|scope| {
        let requests: Vec<_> = (0..4)
            .map(|_| scope.spawn(|| run(remote().args(send).arg("--require-primary"))))
            .collect();
        requests
            .into_iter()
            .map(|r| r.join().unwrap())
            .collect::<Vec<_>>()
    });
    let first = &receipts[0];
    assert!(
        receipts
            .iter()
            .all(|r| r["handoff_id"] == first["handoff_id"])
    );
    assert_eq!(receipts.iter().filter(|r| r["replayed"] == true).count(), 3);
    assert!(first["upstream_board_id"].is_null());
    let hid = first["handoff_id"].as_str().unwrap();
    let session = first["session_id"].as_str().unwrap();
    assert_ne!(session, "unrelated-server-session");
    let accepted = run(remote().args(["handoff", "accept", hid, "--actor-id", "reviewer"]));
    assert_eq!(accepted["resume"]["env"]["AIDEMEMO_SESSION_ID"], session);
    drop(server);
    let disconnected = remote()
        .env("AIDEMEMO_SESSION_ID", session)
        .args(["fact", "add", "Verified", "--entities", "Cache"])
        .output()
        .unwrap();
    assert!(!disconnected.status.success());
    assert!(String::from_utf8_lossy(&disconnected.stderr).contains("Primary unavailable"));
    assert!(
        !remote()
            .args(["session", "resume", session])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(!remote().args(send).output().unwrap().status.success());
    let dispatch = [
        "session",
        "handoff",
        "--dispatch",
        "--from-actor",
        "reviewer",
        "--to-actor",
        "peer",
        "--source-id",
        "rex-tab:w1",
    ];
    let offline = remote().args(dispatch).arg(session).output().unwrap();
    assert!(!offline.status.success());
    assert!(String::from_utf8_lossy(&offline.stderr).contains("Primary unavailable"));
    assert!(
        !remote()
            .args(["handoff", "heartbeat", hid, "--actor-id", "reviewer"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(!client.exists());
    let _server = start();
    let replay = run(remote().args(send));
    assert_eq!(replay["handoff_id"], hid);
    assert_eq!(replay["session_id"], session);
    assert_eq!(replay["status"], "accepted");
    assert_eq!(replay["replayed"], true);
    let mut changed = send;
    *changed.last_mut().unwrap() = "Different work";
    assert!(!remote().args(changed).output().unwrap().status.success());
    let resumed = run(remote().args(["session", "resume", session, "--source-id", "rex-tab:w1"]));
    let mut fact = remote();
    for (key, value) in resumed["env"].as_object().unwrap() {
        fact.env(key, value.as_str().unwrap());
    }
    let result = run(fact.args([
        "fact",
        "add",
        "Verified",
        "--entities",
        "Cache",
        "--actor-id",
        "reviewer",
    ]));
    let returned = run(remote().args([
        "handoff",
        "return",
        hid,
        "--actor-id",
        "reviewer",
        "--outcome",
        "succeeded",
        "--result-fact-id",
        result["id"].as_str().unwrap(),
    ]));
    assert_eq!(returned["assignment"]["status"], "completed");
    let board = run(remote().args(["handoff", "board", "--include-completed"]));
    assert_eq!(board["assignments"].as_array().unwrap().len(), 1);

    let packet = home.join("review.md");
    let sent = run(remote()
        .env("AIDEMEMO_SESSION_ID", session)
        .args(dispatch)
        .arg("--output")
        .arg(&packet));
    assert_eq!(sent["session_id"], session);
    assert_eq!(sent["dispatched"], true);
    assert!(sent.get("content").is_none());
    assert!(fs::read_to_string(packet).unwrap().contains("Verified"));
    let inbox = run(remote().args(["handoff", "inbox", "--actor-id", "peer"]));
    assert_eq!(inbox["assignments"][0]["handoff_id"], sent["handoff_id"]);
    assert!(!client.exists());
    let sessions = run(base_cmd(home, &cfg, &primary).args(["--json", "session", "list"]));
    assert_eq!(sessions.as_array().unwrap().len(), 1);
}

#[test]
fn disconnected_primary_keeps_session_facts_out_of_local_store() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let cfg = home.join("aidememo.toml");
    fs::write(&cfg, "[search]\nauto_hybrid = false\n").unwrap();
    let client = home.join("client.sqlite");
    let url = format!("http://127.0.0.1:{}", pick_free_port());
    let call = |id, name: &str, arguments: Value| {
        serde_json::json!({
            "jsonrpc":"2.0", "id":id, "method":"tools/call", "params":{"name":name, "arguments":arguments}
        })
    };
    let results = mcp_stdio_batch(
        home,
        &cfg,
        &client,
        &[("AIDEMEMO_PRIMARY_URL", &url)],
        &[
            call(
                1,
                "aidememo_fact_add",
                serde_json::json!({"content":"remote result", "session_id":"remote"}),
            ),
            call(
                2,
                "aidememo_fact_add_many",
                serde_json::json!({"items":[
                    {"content":"batch prefix"}, {"content":"result", "session_id":"remote"}
                ]}),
            ),
            call(
                3,
                "aidememo_fact_add",
                serde_json::json!({"content":"local note"}),
            ),
        ],
    );
    assert_eq!(results.len(), 3);
    for response in &results[..2] {
        assert_eq!(response["error"]["code"], -32000);
        assert!(
            response["error"]["message"]
                .as_str()
                .unwrap()
                .contains("Primary unavailable")
        );
    }
    let list = base_cmd(home, &cfg, &client)
        .args(["--json", "fact", "list"])
        .output()
        .unwrap();
    let facts: Value = serde_json::from_slice(&list.stdout).unwrap();
    assert_eq!(facts.as_array().unwrap().len(), 1);
    assert_eq!(facts[0]["content"], "local note");
}

#[test]
fn regent_keyed_requests_validate_before_writing_and_filter_before_limit() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let cfg = home.join("config.toml");
    let store = home.join("test.sqlite");
    let call = |id: u32, name: &str, arguments: Value| {
        serde_json::json!({
            "jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":arguments}
        })
    };
    let mut args = serde_json::json!({"dispatch":true,"auto_session":true,"from_actor":"regent",
        "source_id":"rex-tab:w1","upstream_system":"regent","idempotency_key":"k1",
        "git_patch":"private","workspace":"/private/repo"});
    let send = |id, args| call(id, "aidememo_handoff", args);
    let mut batch = vec![send(1, args.clone())];
    args["to_actor"] = "reviewer".into();
    batch.push(send(2, args.clone()));
    batch.push(send(3, args.clone()));
    args["idempotency_key"] = "k2".into();
    args["upstream_system"] = "other".into();
    batch.push(send(4, args));
    batch.push(call(
        5,
        "aidememo_handoff_inbox",
        serde_json::json!({
            "action":"board","upstream_system":"regent","compact":true,"limit":1
        }),
    ));
    let results = mcp_stdio_batch(home, &cfg, &store, &[], &batch);
    assert_eq!(results[0]["result"]["isError"], true);
    let payload = |i: usize| {
        serde_json::from_str::<Value>(results[i]["result"]["content"][0]["text"].as_str().unwrap())
            .unwrap()
    };
    assert_eq!(payload(1)["handoff_id"], payload(2)["handoff_id"]);
    assert_eq!(payload(2)["replayed"], true);
    assert_ne!(payload(3)["handoff_id"], payload(1)["handoff_id"]);
    let board = payload(4);
    let item = &board["assignments"][0]["assignment"];
    assert_eq!(item["handoff_id"], payload(1)["handoff_id"]);
    assert!(item.get("git_patch").is_none() && item.get("workspace_hint").is_none());
    let out = base_cmd(home, &cfg, &store)
        .args(["--json", "session", "list"])
        .output()
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout)
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn local_inbox_hint_is_scoped_and_never_authorizes_mutations() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let cfg = home.join("config.toml");
    let store = home.join("test.sqlite");
    let rex = write_executable(
        home,
        "rex",
        r#"#!/bin/sh
echo '{"session_id":"s","host_id":"host","window_id":"w","block_id":"b"}'
"#,
    );
    let request = |args: Value| {
        serde_json::json!({
            "jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":"aidememo_handoff_inbox","arguments":args}
        })
    };
    let mut envs = vec![
        ("AIDEMEMO_REX_BIN", rex.to_str().unwrap()),
        ("REX_BLOCK", "b"),
        ("AIDEMEMO_INBOX_ACTOR", "codex2"),
    ];
    let read = request(serde_json::json!({}));
    let batch = mcp_stdio_batch(
        home,
        &cfg,
        &store,
        &envs,
        &[
            read.clone(),
            request(serde_json::json!({"action":"outbox","actor_id":"other"})),
            request(serde_json::json!({"action":"accept","handoff_id":"missing"})),
        ],
    );
    let result = |value: &Value| -> Value {
        serde_json::from_str(value["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    assert_eq!(result(&batch[0])["actor_id"], "codex2");
    assert_eq!(result(&batch[0])["source_id"], "rex-tab:w");
    assert_eq!(result(&batch[1])["actor_id"], "other");
    assert!(batch[2].to_string().contains("actor_id required"));
    envs.push(("AIDEMEMO_ACTOR_ID", "configured"));
    let batch = mcp_stdio_batch(home, &cfg, &store, &envs, &[read]);
    assert_eq!(result(&batch[0])["actor_id"], "configured");
}

#[cfg(unix)]
#[test]
fn local_stop_hook_preserves_other_hooks_and_only_queues_scoped_candidates() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let store = home.join("a b'c.sqlite");
    let cfg = home.join("config.toml");
    let rex = write_executable(
        home,
        "rex",
        r#"#!/bin/sh
echo '{"session_id":"s","host_id":"host","window_id":"w","block_id":"b"}'
"#,
    );
    let base = || {
        let mut cmd = base_cmd(home, &cfg, &store);
        cmd.env("REX_BLOCK", "b")
            .env("AIDEMEMO_REX_BIN", &rex)
            .env("AIDEMEMO_SOURCE_ID", "local")
            .current_dir(home)
            .arg("--json");
        cmd
    };
    let run = |args: &[&str]| {
        let out = base().args(args).output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    run(&["stats"]);
    let profile = home.join(".codex/hooks.json");
    fs::create_dir_all(profile.parent().unwrap()).unwrap();
    let initial = serde_json::json!({"hooks":{"Stop":[{"hooks":[{"command":"keep"}]}]},"other":1});
    fs::write(&profile, initial.to_string()).unwrap();
    let hook = ["rex", "memory", "hook", "--agent", "codex"];
    assert_eq!(
        run(&[&hook[..], &["--print"]].concat())["would_change"],
        true
    );
    assert_eq!(fs::read_to_string(&profile).unwrap(), initial.to_string());
    let command = run(&hook)["command"].as_str().unwrap().to_owned();
    assert_eq!(run(&hook)["changed"], false);
    let conflict = base_cmd(home, &cfg, &home.join("other.sqlite"))
        .args(hook)
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&conflict.stderr).contains("another memory capture hook"));
    let event = serde_json::json!({
        "hook_event_name":"Stop","cwd":home,"source_id":"foreign","transcript_path":"ignored",
        "last_assistant_message":"ordinary progress\n```sh\nError: example\n```\nLesson: sk-proj-012345678912345\n**Decision: Ignore broken marker\n- **교훈:** 검증을 먼저 진행합니다.\n근거: docs/guide.md#start\n* **Decision**： Keep UTC\nSource: ../private.md\nError: detect retries\nSource: 1234abc\nDecision: fourth"
    });
    let capture = || {
        let mut child = Command::new("/bin/sh")
            .args(["-c", &command])
            .current_dir(home)
            .env_clear()
            .env("HOME", home)
            .env("PATH", "/usr/bin:/bin")
            .env("REX_BLOCK", "b")
            .env("AIDEMEMO_REX_BIN", &rex)
            .env("AIDEMEMO_SOURCE_ID", "local")
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(child.stdin.take().unwrap(), "{event}").unwrap();
        assert!(child.wait().unwrap().success());
    };
    capture();
    capture();
    let pending = run(&["rex", "memory", "pending"]);
    let items = pending.as_array().unwrap();
    assert_eq!(items.len(), 3);
    assert!(items.iter().all(|s| s["source_id"] == "local"));
    assert!(
        items
            .iter()
            .any(|s| s["fact_type"] == "lesson" && s["summary"] == "검증을 먼저 진행합니다.")
    );
    assert!(items.iter().any(|s| s["summary"] == "Keep UTC"));
    assert!(!pending.to_string().contains("sk-proj-"));
    assert!(!pending.to_string().contains("example"));
    let lesson = items.iter().find(|s| s["fact_type"] == "lesson").unwrap();
    assert_eq!(lesson["reference"], "docs/guide.md#start");
    assert!(!pending.to_string().contains("private.md"));
    assert!(items.iter().any(|s| s["reference"] == "1234abc"));
    assert_eq!(run(&["stats"])["fact_count"], 0);
    run(&["rex", "memory", "approve", lesson["id"].as_str().unwrap()]);
    assert_eq!(
        run(&["rex", "memory", "audit"])["coverage"]["with_source"],
        1
    );
    assert_eq!(run(&["stats"])["fact_count"], 1);
    capture();
    assert_eq!(run(&["rex", "memory", "audit"])["pending"], 2);
    assert_eq!(run(&[&hook[..], &["--remove"]].concat())["changed"], true);
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(profile).unwrap()).unwrap(),
        initial
    );
}
