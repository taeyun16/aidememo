//! End-to-end CLI & MCP integration tests against the `aidememo` binary.

use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

const ISOLATED_ENVS: &[&str] = &[
    "AIDEMEMO_STORE",
    "AIDEMEMO_SESSION_ID",
    "AIDEMEMO_SOURCE_ID",
    "AIDEMEMO_ACTOR_ID",
    "AIDEMEMO_MCP_AUTH_TOKEN",
    "AIDEMEMO_MCP_AUTH_BINDINGS_FILE",
    "AIDEMEMO_MCP_MODEL_IDLE_SECS",
    "HERMES_KANBAN_TASK",
    "HERMES_KANBAN_BOARD",
    "REX_BLOCK",
    "REX_HOST",
];

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_aidememo")
}

struct TestCtx {
    tmp: TempDir,
    home: PathBuf,
    store: PathBuf,
}

impl TestCtx {
    fn new(store_name: &str) -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path().join("home");
        let cfg_dir = home.join(".aidememo");
        fs::create_dir_all(&cfg_dir).expect("mkdir .aidememo");
        let mut cfg = aidememo_core::Config::default();
        cfg.model.auto_download = false;
        cfg.search.auto_hybrid = false;
        cfg.search.semantic_weight = 0.0;
        fs::write(
            cfg_dir.join("config.toml"),
            toml::to_string_pretty(&cfg).expect("serialize offline config"),
        )
        .expect("write offline test config");
        let store = tmp.path().join(store_name);
        Self { tmp, home, store }
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.tmp.path().join(rel)
    }

    fn cmd(&self, store: &Path) -> Command {
        let mut c = Command::new(bin());
        for var in ISOLATED_ENVS {
            c.env_remove(var);
        }
        c.env("HOME", &self.home)
            .env("AIDEMEMO_CONFIG", self.home.join("aidememo.toml"))
            .arg("--store")
            .arg(store);
        c
    }

    fn exec(
        &self,
        store: &Path,
        envs: &[(&str, &str)],
        json: bool,
        words: &str,
        extra: &[&str],
    ) -> Output {
        let mut c = self.cmd(store);
        for (k, v) in envs {
            c.env(k, v);
        }
        if json {
            c.arg("--json");
        }
        let out = c
            .args(words.split_whitespace())
            .args(extra)
            .output()
            .expect("execute aidememo");
        assert!(
            out.status.success(),
            "aidememo {words} {extra:?} failed:\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        out
    }

    fn ok(&self, words: &str, extra: &[&str]) -> Output {
        self.exec(&self.store, &[], false, words, extra)
    }

    fn ok_at(&self, store: &Path, envs: &[(&str, &str)], words: &str, extra: &[&str]) -> Output {
        self.exec(store, envs, false, words, extra)
    }

    fn json(&self, words: &str, extra: &[&str]) -> Value {
        self.json_at(&self.store, &[], words, extra)
    }

    fn json_at(&self, store: &Path, envs: &[(&str, &str)], words: &str, extra: &[&str]) -> Value {
        let out = self.exec(store, envs, true, words, extra);
        serde_json::from_slice(&out.stdout).expect("parse JSON stdout")
    }

    fn mcp_stdio_batch(&self, requests: &[Value]) -> Vec<Value> {
        let mut child = self
            .cmd(&self.store)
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

    fn spawn_mcp_serve(
        &self,
        extra_args: &[&str],
        health_token: Option<&str>,
    ) -> (String, ChildGuard) {
        let port = pick_free_port();
        let port_str = port.to_string();
        let base_url = format!("http://127.0.0.1:{port}");
        let mut args = vec!["mcp-serve", "--port", &port_str, "--bind", "127.0.0.1"];
        args.extend_from_slice(extra_args);
        let guard = ChildGuard(
            self.cmd(&self.store)
                .args(&args)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn mcp-serve"),
        );
        wait_for_health(&base_url, health_token);
        (base_url, guard)
    }
}

fn mcp_call_req(id: u64, name: &str, arguments: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": arguments}})
}

fn mcp_http_call(base_url: &str, token: &str, req: Value) -> Value {
    ureq::post(&format!("{base_url}/mcp"))
        .set("Authorization", &format!("Bearer {token}"))
        .send_json(req)
        .expect("http mcp call")
        .into_json()
        .expect("http mcp json")
}

fn mcp_tool_payload(resp: &Value) -> Value {
    assert_ne!(
        resp["result"]["isError"], true,
        "unexpected MCP error: {resp}"
    );
    let text = resp["result"]["content"][0]["text"]
        .as_str()
        .expect("MCP content[0].text");
    serde_json::from_str(text).expect("parse MCP tool JSON payload")
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn pick_free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("bind ephemeral port")
        .local_addr()
        .expect("local_addr")
        .port()
}

fn wait_for_health(base_url: &str, token: Option<&str>) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let mut req = ureq::get(&format!("{base_url}/health"));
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
    unreachable!("mcp-serve failed to become healthy at {base_url}");
}

#[test]
fn e2e_init_ingest_fact_crud_jsonb_and_fts5_multilingual_search() {
    let c = TestCtx::new("wiki.sqlite");
    let wiki_dir = c.path("wiki");
    fs::create_dir_all(&wiki_dir).expect("mkdir wiki");
    fs::write(
        wiki_dir.join("notes.md"),
        "---\ntitle: SQLite\ntype: technology\n---\n\n# SQLite\n\n- Decision: WAL mode enables concurrent readers.\n",
    )
    .expect("write markdown");

    let init_out = c.ok("init", &[wiki_dir.to_str().expect("wiki path")]);
    let init_stdout = String::from_utf8_lossy(&init_out.stdout);
    assert!(
        init_stdout.contains("AideMemo initialized"),
        "init output: {init_stdout}"
    );

    let f_en = c.json(
        "fact add --type decision --entities SQLite,Storage --tags db,jsonb --observed-at 2026-04-01 --confidence 0.95 --source-id core-team --actor-id codex-1",
        &["Decision: use SQLite 3.51 native JSONB for canonical records."],
    );
    let en_id = f_en["id"].as_str().expect("fact id").to_string();

    let f_ko = c.json(
        "fact add --type convention --entities Search --source-id core-team",
        &["한국어 검색 테스트: 형태소 FTS5 인덱스와 OSC7577_TOKEN 마스킹 규칙"],
    );
    let ko_id = f_ko["id"].as_str().expect("korean fact id").to_string();

    // JSONB metadata round-trip via `fact get`
    let fetched = c.json("fact get", &[&en_id]);
    assert_eq!(fetched["fact_type"], "decision");
    assert_eq!(fetched["source_id"], "core-team");
    assert_eq!(fetched["actor_id"], "codex-1");
    assert_eq!(fetched["tags"], json!(["db", "jsonb"]));
    assert!(fetched["observed_at"].is_u64());

    // Edit in-place, pin/pinned/unpin, and search English + Korean + symbol
    c.ok(
        "edit fact",
        &[&en_id, "--append", "Verified WAL checkpoint."],
    );
    c.ok("fact pin", &[&en_id]);
    assert_eq!(
        c.json("fact pinned", &[])
            .as_array()
            .expect("pinned array")
            .len(),
        1
    );
    c.ok("fact unpin", &[&en_id]);

    for query in ["JSONB", "형태소", "OSC7577_TOKEN"] {
        let hits = c.json("search --bm25-only --source-id core-team", &[query]);
        assert!(
            !hits.as_array().expect("search array").is_empty(),
            "expected FTS5 search hit for {query:?}, got []"
        );
    }

    // Supersede + archive dry-run + archive + delete
    let rep = c.json(
        "fact add --type decision --source-id core-team",
        &["Superseded decision with updated JSONB compaction."],
    );
    let rep_id = rep["id"].as_str().expect("replacement id");
    c.ok("fact supersede", &[&en_id, rep_id]);

    let dry = c.ok("fact archive --dry-run --ids", &[&ko_id]);
    assert!(String::from_utf8_lossy(&dry.stdout).contains("would archive 1"));
    c.ok("fact archive --ids", &[&ko_id]);

    assert_eq!(c.json("fact get", &[&ko_id])["id"], ko_id);
    c.ok("fact delete", &[rep_id]);
}

#[test]
fn e2e_native_sqlite_analytics_and_readonly_rejection() {
    let c = TestCtx::new("analytics.sqlite");
    c.ok(
        "fact add --entities Engine,SQLite --source-id analytics-src",
        &["Analytics SQLite fact"],
    );

    let rebuild = c.json("analytics rebuild", &[]);
    assert!(rebuild["fact_count"].as_u64().unwrap_or(0) >= 1);
    assert_eq!(
        c.json("analytics stats", &[])["fact_count"],
        rebuild["fact_count"]
    );

    let query = c.json(
        "analytics query --limit 10",
        &["SELECT id, fact_type FROM facts"],
    );
    assert_eq!(query["row_count"], 1);
    assert_eq!(query["columns"], json!(["id", "fact_type"]));

    for report in ["growth", "sources", "centrality", "timeline"] {
        assert!(
            c.json("analytics report", &[report]).get("rows").is_some(),
            "missing rows for {report}"
        );
    }

    for sql in [
        "DELETE FROM facts",
        "INSERT INTO entities(id, name, name_lower, entity_type, updated_at, record_json) VALUES ('x','x','x','unknown',0,X'00')",
        "DROP TABLE facts",
    ] {
        let rejected = c
            .cmd(&c.store)
            .args(["analytics", "query", sql])
            .output()
            .expect("run mutating sql");
        assert!(
            !rejected.status.success(),
            "mutating SQL should be rejected: {sql}"
        );
    }
}

#[test]
fn e2e_workflow_session_canvas_and_handoff_round_trip() {
    let c = TestCtx::new("workflow.sqlite");
    let pack = c.json(
        "workflow start --source-id proj-wf --actor-id lead-1 --bm25-only",
        &[
            "Investigate query planner",
            "--body",
            "Check FTS5 index coverage.",
        ],
    );
    let sid = pack["session_id"].as_str().expect("session_id");
    assert!(sid.starts_with("session-"));

    assert_eq!(
        c.json("session resume --source-id proj-wf", &[sid])["session_id"],
        sid
    );
    let canvas = c.ok("session canvas --source-id proj-wf", &[sid]);
    assert!(String::from_utf8_lossy(&canvas.stdout).contains("Investigate query planner"));

    c.ok("agent add worker-2 --type codex --source-id proj-wf", &[]);

    let sent = c.json_at(
        &c.store,
        &[("AIDEMEMO_ACTOR_ID", "lead-1")],
        "handoff send worker-2 --source-id proj-wf",
        &[
            "--focus",
            "Verify planner",
            "--done-when",
            "Tests green",
            sid,
        ],
    );
    let hid = sent["handoff_id"].as_str().expect("handoff_id");

    c.ok_at(
        &c.store,
        &[("AIDEMEMO_ACTOR_ID", "worker-2")],
        "--json handoff accept",
        &[hid],
    );

    let fact_envs = [
        ("AIDEMEMO_SESSION_ID", sid),
        ("AIDEMEMO_SOURCE_ID", "proj-wf"),
        ("AIDEMEMO_ACTOR_ID", "worker-2"),
    ];
    let result_fact = c.json_at(
        &c.store,
        &fact_envs,
        "fact add --type note --source-id proj-wf",
        &["Planner verified"],
    );
    let rfid = result_fact["id"].as_str().expect("result id");

    let returned = c.json_at(
        &c.store,
        &[("AIDEMEMO_ACTOR_ID", "worker-2")],
        "handoff return --outcome succeeded",
        &["--result-fact-id", rfid, hid],
    );
    assert_eq!(returned["status"], "completed");
}

#[test]
fn e2e_stdio_mcp_exposes_29_tools_and_analytics_calls() {
    let c = TestCtx::new("mcp.sqlite");
    let responses = c.mcp_stdio_batch(&[
        json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "e2e", "version": "1"}}
        }),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
        mcp_call_req(3, "aidememo_fact_add", json!({"content": "MCP stdio fact", "entities": ["MCP"]})),
        mcp_call_req(4, "aidememo_analytics_stats", json!({})),
        mcp_call_req(5, "aidememo_analytics_query", json!({"sql": "SELECT COUNT(*) AS n FROM facts"})),
    ]);

    assert_eq!(responses.len(), 5);
    assert_eq!(
        responses[1]["result"]["tools"]
            .as_array()
            .expect("tools array")
            .len(),
        29,
        "expected exact 29 MCP tool schemas"
    );
    assert!(mcp_tool_payload(&responses[2])["id"].as_str().is_some());
    assert_eq!(mcp_tool_payload(&responses[3])["fact_count"], 1);
    assert_eq!(mcp_tool_payload(&responses[4])["rows"][0][0], 1);
}

#[test]
fn stdio_releases_idle_model_across_pings_and_partial_frames() -> std::io::Result<()> {
    use std::io::{BufRead, BufReader};

    let c = TestCtx::new("idle.sqlite");
    // A two-token, one-dimensional local model. No network or model cache required.
    let model = c.path("model");
    fs::create_dir(&model)?;
    let tokenizer = model.join("tokenizer.json");
    let vocab =
        r#"{"model":{"type":"WordLevel","vocab":{"[UNK]":0,"walnut":1},"unk_token":"[UNK]"}}"#;
    fs::write(&tokenizer, vocab)?;
    fs::write(model.join("config.json"), "{}")?;
    let header = br#"{"embeddings":{"dtype":"F32","shape":[2,1],"data_offsets":[0,8]}}"#;
    let mut weights = (header.len() as u64).to_le_bytes().to_vec();
    weights.extend(header);
    weights.extend(0f32.to_le_bytes());
    weights.extend(1f32.to_le_bytes());
    fs::write(model.join("model.safetensors"), weights)?;
    let mut cfg = aidememo_core::Config::default();
    cfg.model.name = model.display().to_string();
    cfg.model.auto_download = false;
    cfg.save_to(&c.home.join(".aidememo/config.toml"))
        .expect("config");
    let mut child = ChildGuard(
        c.cmd(&c.store)
            .arg("mcp")
            .env("AIDEMEMO_MCP_MODEL_IDLE_SECS", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?,
    );
    let mut input = child.0.stdin.take().expect("stdin");
    let mut output = BufReader::new(child.0.stdout.take().expect("stdout")).lines();
    let mut read = || -> Value {
        serde_json::from_str(&output.next().expect("response").expect("read")).expect("JSON")
    };
    let search = mcp_call_req(
        1,
        "aidememo_search",
        json!({"query":"walnut","auto_hybrid":false}),
    );
    // An empty scope must not even try to open the model.
    fs::remove_file(&tokenizer)?;
    writeln!(input, "{search}")?;
    assert_eq!(mcp_tool_payload(&read())["results"], json!([]));
    fs::write(&tokenizer, vocab)?;
    let add = mcp_call_req(3, "aidememo_fact_add", json!({"content":"walnut"}));
    writeln!(input, "{add}")?;
    assert!(mcp_tool_payload(&read())["id"].is_string());
    writeln!(input, "{search}")?;
    assert_eq!(mcp_tool_payload(&read())["results"][0]["content"], "walnut");
    fs::remove_file(&tokenizer)?;
    // A ping halfway through the idle interval must not postpone eviction.
    std::thread::sleep(Duration::from_millis(600));
    writeln!(input, "{}", json!({"jsonrpc":"2.0","method":"ping","id":2}))?;
    assert_eq!(read()["id"], 2);
    let frame = search.to_string();
    write!(input, "{}", &frame[..8])?;
    std::thread::sleep(Duration::from_millis(700));
    writeln!(input, "{}", &frame[8..])?;
    let response = read();
    assert_eq!(response["id"], 1);
    assert_eq!(response["result"]["isError"], true, "{response}");
    fs::write(&tokenizer, vocab)?;
    writeln!(input, "{search}")?;
    assert!(mcp_tool_payload(&read())["results"].is_array());
    drop(input);
    assert!(child.0.wait()?.success());
    Ok(())
}

#[test]
fn e2e_http_mcp_serve_bound_token_isolation_and_sync_pull() {
    let c = TestCtx::new("server.sqlite");
    let bindings_file = c.path("bindings.json");
    fs::write(
        &bindings_file,
        json!([
            {"token": "tok-alpha", "source_id": "alpha", "actor_id": "actor-alpha"},
            {"token": "tok-beta", "source_id": "beta", "actor_id": "actor-beta"}
        ])
        .to_string(),
    )
    .expect("write bindings");

    let (base_url, _guard) = c.spawn_mcp_serve(
        &[
            "--auth-bindings-file",
            bindings_file.to_str().expect("bindings path"),
        ],
        Some("tok-alpha"),
    );

    // Scoped /health omits global fields; /admin/status and /sync/since return 403
    let health: Value = ureq::get(&format!("{base_url}/health"))
        .set("Authorization", "Bearer tok-alpha")
        .call()
        .expect("health")
        .into_json()
        .expect("health json");
    assert_eq!(health["status"], "ok");
    assert!(health.get("store_path").is_none());

    for path in ["/admin/status", "/sync/since"] {
        let err = ureq::get(&format!("{base_url}{path}"))
            .set("Authorization", "Bearer tok-alpha")
            .call()
            .expect_err("bound token must get 403");
        match err {
            ureq::Error::Status(code, _) => assert_eq!(code, 403),
            other => unreachable!("unexpected error: {other}"),
        }
    }

    // Alpha writes a fact; Beta cannot read it and cannot override identity
    let add_resp = mcp_http_call(
        &base_url,
        "tok-alpha",
        mcp_call_req(1, "aidememo_fact_add", json!({"content": "alpha secret"})),
    );
    let alpha_id = mcp_tool_payload(&add_resp)["id"]
        .as_str()
        .expect("alpha id")
        .to_string();

    let beta_get = mcp_http_call(
        &base_url,
        "tok-beta",
        mcp_call_req(2, "aidememo_fact_get", json!({"id": alpha_id})),
    );
    assert_eq!(beta_get["result"]["isError"], true);

    let override_resp = mcp_http_call(
        &base_url,
        "tok-beta",
        mcp_call_req(
            3,
            "aidememo_search",
            json!({"query": "alpha", "source_id": "alpha"}),
        ),
    );
    assert_eq!(override_resp["error"]["code"], -32602);
}

#[test]
fn e2e_sync_export_import_branch_backup_osc7577_and_backend_selection() {
    let c = TestCtx::new("a.sqlite");
    let bin_dir = c.path("bin");
    let workspace = c.path("work");
    fs::create_dir_all(&bin_dir).expect("mkdir bin");
    fs::create_dir_all(&workspace).expect("mkdir work");
    let store_b = c.path("b.sqlite");

    // Backend selection: sqlite and libsqlite succeed; redb fails cleanly
    c.ok("--backend libsqlite fact add", &["Backend check"]);
    let redb_err = c
        .cmd(&c.store)
        .args(["--backend", "redb", "stats"])
        .output()
        .expect("run redb");
    assert!(!redb_err.status.success());

    // Export / Import round-trip
    let dump = c.path("export.jsonl");
    let dump_str = dump.to_str().expect("dump path");
    c.ok("export -o", &[dump_str]);
    c.ok_at(&store_b, &[], "import", &[dump_str]);
    assert_eq!(c.json_at(&store_b, &[], "stats", &[])["fact_count"], 1);

    // Backup / Restore & Branch push / merge
    let backup_dir = c.path("backup");
    let backup_created = c.json("backup create", &[backup_dir.to_str().expect("backup")]);
    let backup_target = backup_created["destination"]
        .as_str()
        .expect("backup destination");
    let restored = c.path("restored.sqlite");
    c.ok_at(&restored, &[], "backup restore", &[backup_target]);
    assert_eq!(c.json_at(&restored, &[], "stats", &[])["fact_count"], 1);

    let branch_dir = c.path("branches");
    let branch_str = branch_dir.to_str().expect("branch dir");
    c.ok("branch push --branch agent-a", &[branch_str]);
    let merged = c.path("merged.sqlite");
    c.ok_at(&merged, &[], "branch merge", &[branch_str]);
    assert_eq!(c.json_at(&merged, &[], "stats", &[])["fact_count"], 1);

    // Sync pull + sync status over unbound HTTP mcp-serve
    let (url, _guard) = c.spawn_mcp_serve(&["--auth-token", "sync-secret"], Some("sync-secret"));
    let replica = c.path("replica.sqlite");
    let pulled = c.json_at(&replica, &[], "sync pull --token sync-secret", &[&url]);
    assert_eq!(pulled["facts_inserted"], 1);
    assert_eq!(
        c.json_at(&replica, &[], "sync status", &[])["remotes"]
            .as_array()
            .expect("remotes")
            .len(),
        1
    );

    // OSC7577_TOKEN scrubbing across handoff run child worker
    let fake_claude = bin_dir.join("claude");
    fs::write(
        &fake_claude,
        "#!/bin/sh\nif [ -n \"${OSC7577_TOKEN:-}\" ]; then exit 42; fi\nprintf '{\"summary\":\"clean\",\"done_when_met\":true}'\n",
    )
    .expect("write fake claude");
    let mut perms = fs::metadata(&fake_claude).expect("meta").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&fake_claude, perms).expect("chmod");

    c.ok(
        "agent add scrub-worker --type claude",
        &[
            "--binary",
            fake_claude.to_str().expect("fake claude"),
            "--workspace",
            workspace.to_str().expect("workspace"),
        ],
    );
    let sess = c.json("session new", &["Scrub test"]);
    let sid = sess["session_id"].as_str().expect("sid");
    let send = c.json_at(
        &c.store,
        &[("AIDEMEMO_ACTOR_ID", "coord")],
        "handoff send scrub-worker",
        &[sid],
    );
    let hid = send["handoff_id"].as_str().expect("hid");

    let run_worker = c
        .cmd(&c.store)
        .env("OSC7577_TOKEN", "must-be-scrubbed")
        .args(["--json", "handoff", "run", "scrub-worker", hid])
        .output()
        .expect("handoff run");
    assert!(
        run_worker.status.success(),
        "OSC7577_TOKEN leaked: {}",
        String::from_utf8_lossy(&run_worker.stderr)
    );
}

#[test]
fn e2e_mcp_handoff_auto_session_and_upstream_fields() {
    let c = TestCtx::new("mcp-handoff-auto.sqlite");
    let responses = c.mcp_stdio_batch(&[
        json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "e2e", "version": "1"}}
        }),
        mcp_call_req(
            2,
            "aidememo_handoff",
            json!({
                "dispatch": true,
                "auto_session": true,
                "from_actor": "regent",
                "to_actor": "reviewer",
                "source_id": "rex-tab:window:10",
                "focus": "Check auto_session handoff via MCP",
                "done_when": "Review recorded",
                "upstream_system": "regent",
                "upstream_task_id": "ws-10",
                "upstream_board_id": "fleet-a"
            }),
        ),
        mcp_call_req(
            3,
            "aidememo_handoff_inbox",
            json!({
                "action": "board",
                "actor_id": "reviewer"
            }),
        ),
    ]);

    assert_eq!(responses.len(), 3);
    let handoff = mcp_tool_payload(&responses[1]);
    let sid = handoff["session_id"].as_str().expect("session_id");
    assert!(sid.starts_with("session-"), "unexpected session_id: {sid}");
    assert!(handoff["handoff_id"].as_str().is_some());
    assert_eq!(handoff["dispatched"], true);
    assert_eq!(handoff["upstream_system"], "regent");
    assert_eq!(handoff["upstream_task_id"], "ws-10");
    assert_eq!(handoff["upstream_board_id"], "fleet-a");

    let board = mcp_tool_payload(&responses[2]);
    assert_eq!(board["lanes"]["ready"], 1);
    assert_eq!(board["assignments"][0]["lifecycle_owner"], "regent");
}
