//! All paths, the Rex event stream and the store belong to the test.
#![cfg(unix)]
use serde_json::Value;
use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf, process::Command, time::Duration};

struct Fixture {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    store: PathBuf,
    rex: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        // Keep Unix socket names shorter than macOS sun_path even under nested CI temp dirs.
        let tmp = tempfile::tempdir_in("/tmp").unwrap();
        let home = tmp.path().canonicalize().unwrap();
        let store = home.join("store.sqlite");
        let rex = home.join("rex");
        fs::create_dir(home.join("work")).unwrap();
        fs::create_dir(home.join("linked")).unwrap();
        fs::create_dir(home.join("linked/nested")).unwrap();
        fs::write(&rex,r#"#!/bin/sh
case "$*" in
  *whoami*) echo '{"host_id":"local-test","endpoint":"unix:test","session_id":"session:a","window_id":"window:a","block_id":"block:a"}';;
  *"do --all"*)
    test -z "$REX_BLOCK$AIDEMEMO_ACTOR_ID$AIDEMEMO_SOURCE_ID" || exit 1
    while true; do
      printf '{"panes":{"block:a":{"session":"session:a","window":"window:a","cwd":"%s/work","pid":100,"program":"codex"}}}\n' "$HOME"
      if test -f "$HOME/restart"; then rm "$HOME/restart"; exit 0; fi
      sleep 0.35
    done;;
  *) exit 1;;
esac
"#).unwrap();
        fs::set_permissions(&rex, fs::Permissions::from_mode(0o700)).unwrap();
        let f = Self {
            _tmp: tmp,
            home,
            store,
            rex,
        };
        let path = f.store.to_str().unwrap();
        let res = f
            .cmd()
            .args([
                "project",
                "create",
                "work",
                "--workspace",
                ".",
                "--worktree",
                "../linked",
                "--path",
                path,
            ])
            .output()
            .unwrap();
        assert!(
            res.status.success(),
            "{}",
            String::from_utf8_lossy(&res.stderr)
        );
        f.json(&["fact", "add", "one", "--type", "lesson"]);
        f
    }
    fn cmd(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_aidememo"));
        cmd.env_clear()
            .env("PATH", "/bin:/usr/bin")
            .env("HOME", &self.home)
            .env("REX_BLOCK", "block:a")
            .env("AIDEMEMO_REX_BIN", &self.rex)
            .current_dir(self.home.join("work"))
            .arg("--store")
            .arg(&self.store)
            .arg("--json");
        cmd
    }
    fn json(&self, args: &[&str]) -> Value {
        let out = self.cmd().args(args).output().unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.cmd().args(["rex", "memory", "stop"]).output();
    }
}

#[test]
fn observer_scope_lifecycle_and_external_writes() {
    let f = Fixture::new();
    let hook = ["rex", "session-start", "--agent", "codex"];
    let start = ["rex", "memory", "start"];
    let status = ["rex", "memory", "status"];
    assert_eq!(f.json(&hook)["memory_cache_hit"], false);
    let out = f
        .cmd()
        .env("AIDEMEMO_SOURCE_ID", "other")
        .env("AIDEMEMO_ACTOR_ID", "caller")
        .args(start)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let worker: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(worker["connected"], true);
    assert_eq!(worker["pid"], f.json(&start)["pid"]);
    let connections = ["rex", "memory", "connections"];
    let info = f.json(&connections);
    assert_eq!(info["alerts"], true);
    assert_eq!(info["agents"][0]["turn"], "unknown");
    assert_eq!(info["agents"][0]["ready"], false);
    assert!(!info.to_string().contains("work/"));
    for (choice, enabled) in [("off", false), ("on", true)] {
        assert_eq!(
            f.json(&["rex", "memory", "connections", "--alerts", choice])["alerts"],
            enabled
        );
    }
    let first = f.json(&hook);
    assert_eq!(first["memory_cache_hit"], true);
    assert_eq!(first["recent_facts"][0]["preview"], "one");
    assert!(first["recent_facts"][0]["observed_at"].is_u64());
    let out = f
        .cmd()
        .env("AIDEMEMO_SOURCE_ID", "other")
        .args(hook)
        .output()
        .unwrap();
    let isolated: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(isolated["memory_cache_hit"], false);
    assert_eq!(isolated["recent_facts"], serde_json::json!([]));
    let changed = f.cmd().current_dir(&f.home).args(hook).output().unwrap();
    let other: Value = serde_json::from_slice(&changed.stdout).unwrap();
    assert_eq!(other["memory_cache_hit"], false);
    assert_eq!(other["scope"]["write_source_id"], "rex-tab:window:a");
    f.json(&["fact", "add", "two", "--type", "decision"]);
    assert_eq!(f.json(&hook)["recent_facts"][0]["preview"], "two");
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(f.json(&hook)["memory_cache_hit"], true);
    let report = f.json(&status);
    assert_eq!(report["agents"]["codex"]["panes"], 1);
    assert!(report["hits"].as_u64().unwrap() >= 2);
    assert!(!report.to_string().contains("preview"));
    let session = &report["sessions"]["session:a"];
    assert_eq!(session["panes"], 1);
    assert_eq!(session["nonempty_hits"], report["hits"]);
    assert_eq!(session["empty_hits"], 0);
    assert_eq!(session["miss_reasons"]["source_changed"], 1);
    assert_eq!(session["miss_reasons"]["cwd_changed"], 1);
    assert!(!report.to_string().contains("block:a"));
    assert!(!report.to_string().contains(f.home.to_str().unwrap()));
    assert_eq!(f.json(&["rex", "memory", "stop"])["running"], false);
    assert_eq!(f.json(&hook)["memory_cache_hit"], false);
    assert_eq!(f.json(&status)["running"], false);
}

#[test]
fn scoped_review_and_setup_preview() {
    let f = Fixture::new();
    let preview = f.json(&["rex", "setup", "--no-agents", "--memory", "--print"]);
    assert_eq!(preview["would_start_memory"], true);
    let init = preview["init_block"].as_str().unwrap();
    assert!(init.contains("aidememo.binary = "));
    assert!(init.contains(&format!(
        "aidememo.rex_binary = {}",
        serde_json::to_string(&f.rex).unwrap()
    )));
    assert!(!f.home.join(".config/rex/init.lua").exists());
    let item = f.json(&["rex", "memory", "suggest", "--type", "decision", "choose x"]);
    let id = item["id"].as_str().unwrap();
    let queue = ["rex", "memory", "pending"];
    let context = ["rex", "memory", "context"];
    assert_eq!(f.json(&queue)[0]["source_id"], "work");
    assert_eq!(
        f.json(&context)["recent_facts"].as_array().unwrap().len(),
        1
    );
    let approve = ["rex", "memory", "approve", id];
    assert!(
        !f.cmd()
            .env("AIDEMEMO_SOURCE_ID", "other")
            .args(approve)
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(f.json(&approve)["fact_id"].is_string());
    assert_eq!(f.json(&context)["recent_facts"][0]["preview"], "choose x");
    assert_eq!(f.json(&queue), serde_json::json!([]));
    let item = f.json(&["rex", "memory", "suggest", "skip me"]);
    f.json(&["rex", "memory", "discard", item["id"].as_str().unwrap()]);
    assert_eq!(
        f.json(&context)["recent_facts"].as_array().unwrap().len(),
        2
    );
    let local = f.json(&["rex", "memory", "suggest", "--type", "lesson", "personal"]);
    let save = |id: &str| {
        f.cmd()
            .args(["rex", "memory", "approve", "--local-only", id])
            .output()
            .unwrap()
    };
    assert!(save(local["id"].as_str().unwrap()).status.success());
    assert!(
        f.json(&["fact", "list", "--source-id", "work"])
            .to_string()
            .contains("local-only")
    );
    let duplicate = f.json(&["rex", "memory", "suggest", "--type", "decision", "choose x"]);
    assert_eq!(duplicate["status"], "known");
    assert_eq!(duplicate["pending"], false);
    assert_eq!(f.json(&queue), serde_json::json!([]));
}

#[test]
fn linked_checkout_and_nested_workspace_use_deepest_authorized_root() {
    let f = Fixture::new();
    let read = |cwd: &str| {
        let out = f
            .cmd()
            .current_dir(f.home.join(cwd))
            .args(["rex", "memory", "context"])
            .output()
            .unwrap();
        assert!(out.status.success());
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    assert_eq!(read("linked")["recent_facts"][0]["preview"], "one");
    let created = f
        .cmd()
        .args([
            "project",
            "create",
            "nested",
            "--path",
            f.store.to_str().unwrap(),
            "--workspace",
            "../linked/nested",
        ])
        .output()
        .unwrap();
    assert!(created.status.success());
    assert_eq!(read("linked/nested")["scope"]["write_source_id"], "nested");
    assert_eq!(read("linked/nested")["recent_facts"], serde_json::json!([]));
    assert_eq!(read("linked")["scope"]["write_source_id"], "work");
}

#[test]
fn disconnected_observer_falls_back_then_recovers() {
    let f = Fixture::new();
    let pid = f.json(&["rex", "memory", "start"])["pid"].clone();
    fs::write(f.home.join("restart"), "").unwrap();
    let wait_for = |ready: bool| {
        for _ in 0..60 {
            let state = f.json(&["rex", "memory", "status"]);
            assert_eq!(state["pid"], pid);
            if state["reconnects"] == 1 && state["connected"] == ready {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(f.json(&["rex", "memory", "status"])["connected"], ready);
    };
    wait_for(false);
    let fallback = f.json(&["rex", "memory", "context"]);
    assert_eq!(fallback["memory_cache_hit"], false);
    assert_eq!(fallback["recent_facts"][0]["preview"], "one");
    wait_for(true);
    assert_eq!(
        f.json(&["rex", "memory", "context"])["memory_cache_hit"],
        true
    );
}

#[test]
fn empty_cache_hits_are_separate_from_misses_and_fact_previews() {
    let f = Fixture::new();
    let facts = f.json(&["rex", "memory", "context"]);
    let id = facts["recent_facts"][0]["id"].as_str().unwrap();
    let out = f.cmd().args(["fact", "delete", id]).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    f.json(&["rex", "memory", "start"]);
    let hook = f.json(&["rex", "session-start", "--agent", "claude"]);
    assert_eq!(hook["memory_cache_hit"], true);
    assert_eq!(hook["recent_facts"], serde_json::json!([]));
    let status = f.json(&["rex", "memory", "status"]);
    assert_eq!(status["sessions"]["session:a"]["empty_hits"], 1);
    assert_eq!(status["agents"]["claude"]["empty_hits"], 1);
    assert_eq!(status["nonempty_hits"], 0);
    assert_eq!(status["misses"], 0);
}

#[test]
fn audit_only_counts_the_write_scope_and_approved_references() {
    let f = Fixture::new();
    let audit = ["rex", "memory", "audit"];
    let item = f
        .cmd()
        .env("AIDEMEMO_ACTOR_ID", "author")
        .args([
            "rex",
            "memory",
            "suggest",
            "--type",
            "decision",
            "private summary",
        ])
        .output()
        .unwrap();
    let suggestion: Value = serde_json::from_slice(&item.stdout).unwrap();
    let id = suggestion["id"].as_str().unwrap();
    let before = f.json(&audit);
    assert_eq!(before["origin"], "workspace");
    assert_eq!(before["pending"], 1);
    assert_eq!(before["coverage"]["current"], 1);
    assert!(!before.to_string().contains("private summary"));
    for invalid in [
        "",
        "/home/private",
        "../secret",
        "https://example.test/?token=value",
        "sk-proj-012345678912345",
    ] {
        assert!(
            !f.cmd()
                .args(["rex", "memory", "approve", "--source", invalid, id])
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    assert_eq!(f.json(&audit), before);
    let approve = |id: &str| {
        f.json(&[
            "rex",
            "memory",
            "approve",
            "--local-only",
            "--source",
            "docs/adr.md#utc",
            id,
        ])
    };
    let saved = approve(id);
    let after = f.json(&audit);
    assert_eq!(after["pending"], 0);
    assert_eq!(
        after["coverage"],
        serde_json::json!({"current":2,"with_actor":1,"with_source":1,"pinned":0,"replaced":0})
    );
    let other = f
        .cmd()
        .env("AIDEMEMO_SOURCE_ID", "other|work")
        .args(audit)
        .output()
        .unwrap();
    let other: Value = serde_json::from_slice(&other.stdout).unwrap();
    assert_eq!(other["origin"], "environment");
    assert_eq!(other["source_id"], "other");
    assert_eq!(other["coverage"]["current"], 0);
    let next = f.json(&["rex", "memory", "suggest", "updated"]);
    let new = approve(next["id"].as_str().unwrap());
    let result = f
        .cmd()
        .args([
            "fact",
            "supersede",
            saved["fact_id"].as_str().unwrap(),
            new["fact_id"].as_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let coverage = &f.json(&audit)["coverage"];
    assert_eq!(coverage["current"], 2);
    assert_eq!(coverage["replaced"], 1);
    assert_eq!(coverage["with_actor"], 0);
}

#[test]
fn capture_revision_is_a_scoped_hint_and_does_not_claim_evidence() {
    let f = Fixture::new();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &f.home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .current_dir(f.home.join("work"))
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{:?}", out.stderr);
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-q"]);
    let commit = || {
        git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "test",
        ])
    };
    commit();
    let sha = git(&["rev-parse", "HEAD"]);
    let item = f.json(&["rex", "memory", "suggest", "first"]);
    commit();
    let pending = f.json(&["rex", "memory", "pending"]);
    assert_eq!(pending[0]["git_head"], sha);
    assert!(pending[0]["reference"].is_null());
    f.json(&["rex", "memory", "approve", item["id"].as_str().unwrap()]);
    assert_eq!(
        f.json(&["rex", "memory", "audit"])["coverage"]["with_source"],
        0
    );
    let other = |args: &[&str]| {
        let out = f
            .cmd()
            .env("AIDEMEMO_SOURCE_ID", "elsewhere")
            .args(args)
            .output()
            .unwrap();
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    other(&["rex", "memory", "suggest", "other"]);
    assert!(other(&["rex", "memory", "pending"])[0]["git_head"].is_null());
}

#[test]
fn local_stdio_review_is_scoped_and_never_auto_approves() {
    use serde_json::json;
    use std::io::Write;
    use std::process::Stdio;
    let f = Fixture::new();
    let rpc = |remote: bool, request: Value| -> Value {
        let mut cmd = f.cmd();
        if remote {
            cmd.env("REX_HOST", "peer");
        }
        let mut child = cmd
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(child.stdin.take().unwrap(), "{request}").unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let list = json!({"jsonrpc":"2.0","id":1,"method":"tools/list"});
    let tool = "aidememo_memory_suggest";
    let call = |args: Value| json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":tool,"arguments":args}});
    let args =
        json!({"summary":"after a verified turn","fact_type":"lesson","source":"docs/REX.md#turn"});
    assert!(!rpc(true, list.clone()).to_string().contains(tool));
    assert_eq!(rpc(true, call(args.clone()))["result"]["isError"], true);
    assert!(rpc(false, list).to_string().contains(tool));
    for (key, value) in [
        ("source", "../secret"),
        ("source_id", "other"),
        ("actor_id", "override"),
        ("fact_type", "invalid"),
        ("summary", "line\nline"),
        ("summary", "sk-proj-0123456789123456789123456789"),
    ] {
        let mut bad = args.clone();
        bad[key] = json!(value);
        assert_eq!(rpc(false, call(bad))["result"]["isError"], true, "{key}");
    }
    let pending = ["rex", "memory", "pending"];
    assert_eq!(f.json(&pending), json!([]));
    let request = call(args);
    let result = rpc(false, request.clone());
    let reply: Value =
        serde_json::from_str(result["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(reply["status"], "queued");
    assert_eq!(reply["source_id"], "work");
    assert!(!reply.to_string().contains("verified turn"));
    let repeated = f.json(&[
        "rex",
        "memory",
        "suggest",
        "--type",
        "lesson",
        "after a verified turn",
    ]);
    assert_eq!(repeated["id"], reply["id"]);
    assert_eq!(repeated["status"], "duplicate");
    assert_eq!(f.json(&pending)[0]["reference"], "docs/REX.md#turn");
    let audit = ["rex", "memory", "audit"];
    assert_eq!(f.json(&audit)["coverage"]["current"], 1);
    f.json(&["rex", "memory", "approve", reply["id"].as_str().unwrap()]);
    assert!(rpc(false, request).to_string().contains("known"));
    let summary = f.json(&audit);
    assert_eq!(
        summary["review"],
        json!({"queued":1,"duplicate":1,"approved":1,"known":1})
    );
    assert_eq!(summary["coverage"]["current"], 2);
    assert_eq!(summary["pending"], 0);
}

#[test]
fn tab_promotion_requires_one_current_visible_non_private_fact_and_review() {
    let f = Fixture::new();
    let tab = |args: &[&str]| f.cmd().current_dir(&f.home).args(args).output().unwrap();
    let json = |args: &[&str]| -> Value {
        let out = tab(args);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let queue = ["rex", "memory", "pending"];
    let audit = json(&["rex", "memory", "audit"]);
    assert_eq!(audit["promotion_targets"], serde_json::json!(["work"]));
    let promote = |id: &str, project: &str| tab(&["rex", "memory", "promote", "--to", project, id]);
    let project_id = f.json(&["rex", "memory", "context"]);
    assert!(
        !promote(
            project_id["recent_facts"][0]["id"].as_str().unwrap(),
            "work"
        )
        .status
        .success()
    );
    for private in [true, false] {
        let item = json(&[
            "rex",
            "memory",
            "suggest",
            "--type",
            "lesson",
            "--source",
            "docs/REX.md",
            if private {
                "local tab note"
            } else {
                "eligible tab note"
            },
        ]);
        let mut args = vec!["rex", "memory", "approve"];
        if private {
            args.push("--local-only");
        }
        args.push(item["id"].as_str().unwrap());
        let saved = json(&args);
        let id = saved["fact_id"].as_str().unwrap();
        assert!(!promote(id, "unknown").status.success());
        assert_eq!(promote(id, "work").status.success(), !private);
    }
    assert_eq!(json(&queue), serde_json::json!([]));
    let work = f.json(&queue);
    assert_eq!(work.as_array().unwrap().len(), 1);
    assert_eq!(work[0]["summary"], "eligible tab note");
    assert_eq!(work[0]["reference"], "docs/REX.md");
    assert_eq!(
        f.json(&["rex", "memory", "audit"])["coverage"]["current"],
        1
    );
    assert_eq!(json(&["rex", "memory", "audit"])["coverage"]["current"], 2);
}
