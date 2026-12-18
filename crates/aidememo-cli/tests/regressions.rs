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

enum MockMcpReply {
    Json(Value),
    Status(u16, &'static str),
}

struct MockPrimaryGuard {
    url: String,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Drop for MockPrimaryGuard {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(addr) = self.url.strip_prefix("http://") {
            let _ = std::net::TcpStream::connect(addr);
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn read_http_request(stream: &mut std::net::TcpStream) -> Option<(String, Vec<u8>)> {
    use std::io::Read;
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut tmp).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let content_len = head
        .lines()
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            k.eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    while buf.len() < header_end + content_len {
        let n = stream.read(&mut tmp).ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let body = buf[header_end..buf.len().min(header_end + content_len)].to_vec();
    Some((head, body))
}

fn spawn_mock_primary<F>(handler: F) -> MockPrimaryGuard
where
    F: FnMut(&Value) -> MockMcpReply + Send + 'static,
{
    spawn_primary_with_health_delay(std::time::Duration::ZERO, handler)
}

fn spawn_primary_with_health_delay<F>(
    delay: std::time::Duration,
    mut handler: F,
) -> MockPrimaryGuard
where
    F: FnMut(&Value) -> MockMcpReply + Send + 'static,
{
    use std::io::Write;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind mock primary");
    let addr = listener.local_addr().expect("mock local_addr");
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_flag = stop.clone();

    let handle = std::thread::spawn(move || {
        for stream in listener.incoming() {
            if stop_flag.load(std::sync::atomic::Ordering::SeqCst) {
                break;
            }
            let Ok(mut stream) = stream else {
                continue;
            };
            let Some((head, body)) = read_http_request(&mut stream) else {
                continue;
            };
            let first_line = head.lines().next().unwrap_or("");
            if first_line.starts_with("GET /health") {
                std::thread::sleep(delay);
                let body = br#"{"ok":true}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.write_all(body);
                continue;
            }
            let req_val: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            match handler(&req_val) {
                MockMcpReply::Json(val) => {
                    let payload = serde_json::to_vec(&val).expect("serialize mock json");
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        payload.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.write_all(&payload);
                }
                MockMcpReply::Status(code, msg) => {
                    let resp = format!(
                        "HTTP/1.1 {code} {msg}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{msg}",
                        msg.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                }
            }
        }
    });

    MockPrimaryGuard {
        url: format!("http://{addr}"),
        stop,
        handle: Some(handle),
    }
}

#[test]
fn remote_handoff_send_preserves_id_on_show_failure_and_blocks_uncertain_local_write_fallback() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("home");
    fs::create_dir_all(&home).expect("mkdir home");
    let store = tmp.path().join("client.sqlite");

    // 1. Remote handoff send succeeds + follow-up show fails -> must keep remote handoff_id and NOT duplicate locally.
    let show_fail_primary = spawn_mock_primary(|req| {
        let tool = req.pointer("/params/name").and_then(Value::as_str);
        let id = req.get("id").cloned().unwrap_or(Value::from(1));
        if tool == Some("aidememo_handoff") {
            let payload = serde_json::json!({
                "handoff_id": "handoff-remote-123",
                "session_id": "session-remote-abc",
                "status": "pending",
                "from_actor": "regent",
                "to_actor": "reviewer",
                "source_id": "rex-tab:win-1",
            });
            return MockMcpReply::Json(serde_json::json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "content": [{ "type": "text", "text": payload.to_string() }] }
            }));
        }
        MockMcpReply::Status(500, "show failed")
    });

    let sent_out = base_cmd(&home, &store)
        .env("AIDEMEMO_PRIMARY_URL", &show_fail_primary.url)
        .args([
            "--json",
            "handoff",
            "send",
            "reviewer",
            "--allow-unregistered",
            "--auto-session",
            "--from",
            "regent",
            "--source-id",
            "rex-tab:win-1",
            "--focus",
            "Remote send with show failure",
        ])
        .output()
        .expect("remote handoff send");
    assert!(
        sent_out.status.success(),
        "remote handoff send failed: {}",
        String::from_utf8_lossy(&sent_out.stderr)
    );
    let sent_json: Value = serde_json::from_slice(&sent_out.stdout).expect("sent json");
    assert_eq!(sent_json["handoff_id"], "handoff-remote-123");
    assert_eq!(sent_json["session_id"], "session-remote-abc");

    let local_board_after_send = base_cmd(&home, &store)
        .env("AIDEMEMO_OFFLINE", "1")
        .args(["--json", "handoff", "board", "--include-completed"])
        .output()
        .expect("offline board");
    assert!(local_board_after_send.status.success());
    let board_json: Value =
        serde_json::from_slice(&local_board_after_send.stdout).expect("board json");
    assert_eq!(
        board_json["assignments"].as_array().unwrap().len(),
        0,
        "must not duplicate remote handoff into local cache"
    );
    drop(show_fail_primary);

    // 2. Seed one local pending handoff so we can verify uncertain remote write failures don't mutate it.
    let sess = run_ok(&home, &store, &["--json", "session", "new", "Local seed"]);
    let sid = serde_json::from_slice::<Value>(&sess.stdout).unwrap()["session_id"]
        .as_str()
        .unwrap()
        .to_string();
    let local_send = run_ok(
        &home,
        &store,
        &[
            "--json",
            "handoff",
            "send",
            "reviewer",
            "--allow-unregistered",
            "--from",
            "regent",
            "--focus",
            "Seeded pending handoff",
            &sid,
        ],
    );
    let seeded_hid = serde_json::from_slice::<Value>(&local_send.stdout).unwrap()["handoff_id"]
        .as_str()
        .unwrap()
        .to_string();

    let uncertain_primary = spawn_mock_primary(|_| MockMcpReply::Status(500, "uncertain failure"));

    // 2a. Uncertain remote handoff send fails non-zero and leaves local count at 1.
    let fail_send = base_cmd(&home, &store)
        .env("AIDEMEMO_PRIMARY_URL", &uncertain_primary.url)
        .args([
            "--json",
            "handoff",
            "send",
            "reviewer",
            "--allow-unregistered",
            "--from",
            "regent",
            "--focus",
            "Must not duplicate",
            &sid,
        ])
        .output()
        .expect("uncertain send");
    assert!(!fail_send.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&fail_send.stdout).unwrap()["status"],
        "unknown"
    );

    // 2b. Uncertain remote handoff accept fails non-zero and leaves local handoff pending.
    let fail_accept = base_cmd(&home, &store)
        .env("AIDEMEMO_PRIMARY_URL", &uncertain_primary.url)
        .args(["handoff", "accept", "--actor-id", "reviewer", &seeded_hid])
        .output()
        .expect("uncertain accept");
    assert!(!fail_accept.status.success());

    // 2c. Uncertain remote fact add fails non-zero and creates no local fact.
    let fail_fact = base_cmd(&home, &store)
        .env("AIDEMEMO_PRIMARY_URL", &uncertain_primary.url)
        .args([
            "fact",
            "add",
            "Must not write locally on uncertain remote error",
            "--type",
            "note",
            "--entities",
            "Guard",
        ])
        .output()
        .expect("uncertain fact add");
    assert!(!fail_fact.status.success());

    // 2d. Uncertain remote MCP stdio mutating tool returns JSON-RPC error instead of falling through locally.
    use std::io::Write;
    let mut mcp_child = base_cmd(&home, &store)
        .env("AIDEMEMO_PRIMARY_URL", &uncertain_primary.url)
        .args(["mcp"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("spawn mcp");
    {
        let mut stdin = mcp_child.stdin.take().expect("mcp stdin");
        writeln!(
            stdin,
            "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{{}}}}"
        )
        .unwrap();
        writeln!(
            stdin,
            "{{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{{\"name\":\"aidememo_fact_add\",\"arguments\":{{\"content\":\"Must not fall through\",\"entities\":[\"Guard\"]}}}}}}"
        )
        .unwrap();
    }
    let mcp_out = mcp_child.wait_with_output().expect("mcp output");
    assert!(mcp_out.status.success());
    let mcp_lines: Vec<Value> = String::from_utf8_lossy(&mcp_out.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("mcp response json"))
        .collect();
    assert_eq!(mcp_lines.len(), 2);
    assert!(
        mcp_lines[1].get("error").is_some(),
        "expected JSON-RPC error for uncertain Primary write, got: {}",
        mcp_lines[1]
    );

    // Verify local store remains completely untouched by all uncertain remote writes.
    let offline_show = base_cmd(&home, &store)
        .env("AIDEMEMO_OFFLINE", "1")
        .args(["--json", "handoff", "show", &seeded_hid])
        .output()
        .expect("offline show");
    assert_eq!(
        serde_json::from_slice::<Value>(&offline_show.stdout).unwrap()["status"],
        "pending"
    );
    let offline_board = base_cmd(&home, &store)
        .env("AIDEMEMO_OFFLINE", "1")
        .args(["--json", "handoff", "board", "--include-completed"])
        .output()
        .expect("offline board");
    assert_eq!(
        serde_json::from_slice::<Value>(&offline_board.stdout).unwrap()["assignments"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let offline_facts = base_cmd(&home, &store)
        .env("AIDEMEMO_OFFLINE", "1")
        .args(["--json", "fact", "list", "--source-id", "*"])
        .output()
        .expect("offline fact list");
    assert_eq!(
        serde_json::from_slice::<Value>(&offline_facts.stdout)
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        0
    );
}

#[test]
fn mcp_result_is_error_causes_nonzero_cli_exit_and_unregistered_text_uses_accept() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("home");
    fs::create_dir_all(&home).expect("mkdir home");
    let store = tmp.path().join("is_error.sqlite");

    let error_primary = spawn_mock_primary(|req| {
        let id = req.get("id").cloned().unwrap_or(Value::from(1));
        MockMcpReply::Json(serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "isError": true,
                "content": [{ "type": "text", "text": "simulated mcp tool failure" }]
            }
        }))
    });

    // `search --via` with `result.isError: true` must exit non-zero and surface tool message.
    let search_err = base_cmd(&home, &store)
        .args(["search", "anything", "--via", &error_primary.url])
        .output()
        .expect("search via mock");
    assert!(!search_err.status.success());
    assert!(
        String::from_utf8_lossy(&search_err.stderr).contains("simulated mcp tool failure"),
        "stderr={}",
        String::from_utf8_lossy(&search_err.stderr)
    );

    // Primary-routed `fact add` with `result.isError: true` must exit non-zero and not write locally.
    let fact_err = base_cmd(&home, &store)
        .env("AIDEMEMO_PRIMARY_URL", &error_primary.url)
        .args([
            "fact",
            "add",
            "Must fail",
            "--type",
            "note",
            "--entities",
            "X",
        ])
        .output()
        .expect("fact add via mock");
    assert!(!fact_err.status.success());
    assert!(
        String::from_utf8_lossy(&fact_err.stderr).contains("simulated mcp tool failure"),
        "stderr={}",
        String::from_utf8_lossy(&fact_err.stderr)
    );
    let offline_facts = base_cmd(&home, &store)
        .env("AIDEMEMO_OFFLINE", "1")
        .args(["--json", "fact", "list", "--source-id", "*"])
        .output()
        .expect("offline fact list");
    assert_eq!(
        serde_json::from_slice::<Value>(&offline_facts.stdout)
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        0
    );
    drop(error_primary);

    // Unregistered human-readable output prints Accept: + Show:, never Run:.
    let unreg = run_ok(
        &home,
        &store,
        &[
            "handoff",
            "send",
            "ad-hoc-actor",
            "--allow-unregistered",
            "--auto-session",
            "--from",
            "regent",
            "--focus",
            "Check text hint",
        ],
    );
    let unreg_txt = String::from_utf8_lossy(&unreg.stdout);
    assert!(
        unreg_txt.contains("Accept: AIDEMEMO_ACTOR_ID=ad-hoc-actor aidememo handoff accept "),
        "stdout={unreg_txt}"
    );
    assert!(
        unreg_txt.contains("Show: aidememo handoff show "),
        "stdout={unreg_txt}"
    );
    assert!(
        !unreg_txt.contains("Run: aidememo handoff run"),
        "stdout={unreg_txt}"
    );

    // Registered human-readable output still prints Run:.
    run_ok(
        &home,
        &store,
        &[
            "agent",
            "add",
            "codex-reg",
            "--type",
            "codex",
            "--home",
            home.to_str().unwrap(),
            "--workspace",
            home.to_str().unwrap(),
        ],
    );
    let reg = run_ok(
        &home,
        &store,
        &[
            "handoff",
            "send",
            "codex-reg",
            "--auto-session",
            "--from",
            "regent",
            "--focus",
            "Check registered hint",
        ],
    );
    let reg_txt = String::from_utf8_lossy(&reg.stdout);
    assert!(
        reg_txt.contains("Run: aidememo handoff run codex-reg"),
        "stdout={reg_txt}"
    );
    assert!(
        reg_txt.contains("Show: aidememo handoff show "),
        "stdout={reg_txt}"
    );
}

#[test]
fn slow_rex_forward_keeps_handoff_and_evidence_on_primary() {
    let tmp = tempfile::tempdir().unwrap();
    let store = tmp.path().join("replica.sqlite");
    let primary = spawn_primary_with_health_delay(std::time::Duration::from_millis(650), |req| {
        let payload = match req["params"]["name"].as_str().unwrap() {
            "aidememo_handoff_inbox" => serde_json::json!({"assignment":{"status":"accepted"}}),
            "aidememo_fact_add" => serde_json::json!({"id":"remote-evidence"}),
            _ => return MockMcpReply::Status(400, "unexpected tool"),
        };
        MockMcpReply::Json(serde_json::json!({"jsonrpc":"2.0","id":req["id"],
            "result":{"content":[{"type":"text","text":payload.to_string()}]}}))
    });
    let call = |args: &[&str]| {
        let out = base_cmd(tmp.path(), &store)
            .env("AIDEMEMO_PRIMARY_URL", &primary.url)
            .arg("--json")
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    let accepted = call(&["handoff", "accept", "handoff-1", "--actor-id", "reviewer"]);
    assert_eq!(accepted["assignment"]["status"], "accepted");
    assert_eq!(
        call(&["fact", "add", "verified", "--entities", "Review"])["id"],
        "remote-evidence"
    );
    assert!(!store.exists());
}
