//! Integration tests for `aidememo skill install`, `aidememo mcp-install`,
//! `aidememo doctor`, and session/handoff CLI workflows against `CARGO_BIN_EXE_aidememo`.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

const ISOLATED_ENVS: &[&str] = &[
    "AIDEMEMO_STORE",
    "AIDEMEMO_REX_DISABLE",
    "AIDEMEMO_OFFLINE",
    "CLAUDE_CONFIG_DIR",
    "CODEX_HOME",
    "HERMES_HOME",
    "PI_CODING_AGENT_DIR",
    "REX_BLOCK",
    "REX_HOST",
];

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_aidememo")
}

struct TestCtx {
    home: TempDir,
    store: PathBuf,
}

impl TestCtx {
    fn new() -> Self {
        Self::with_store("wiki.sqlite")
    }

    fn with_store(name: &str) -> Self {
        let home = tempfile::tempdir().unwrap();
        let store = home.path().join(name);
        Self { home, store }
    }

    fn home(&self) -> &Path {
        self.home.path()
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.home().join(rel)
    }

    fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.path(rel)).unwrap()
    }

    fn toml(&self, rel: &str) -> toml::Value {
        self.read(rel).parse().unwrap()
    }

    fn json_file(&self, rel: &str) -> Value {
        serde_json::from_str(&self.read(rel)).unwrap()
    }

    fn exec(
        &self,
        envs: &[(&str, &str)],
        store: bool,
        json: bool,
        words: &str,
        extra: &[&str],
    ) -> Output {
        let mut c = Command::new(bin());
        for var in ISOLATED_ENVS {
            c.env_remove(var);
        }
        c.env("HOME", self.home());
        for (k, v) in envs {
            c.env(k, v);
        }
        if store {
            c.arg("--store").arg(&self.store);
        }
        if json {
            c.arg("--json");
        }
        c.args(words.split_whitespace())
            .args(extra)
            .output()
            .expect("execute aidememo")
    }

    fn ok(&self, words: &str) -> Output {
        self.ok_args(words, &[])
    }

    fn ok_args(&self, words: &str, extra: &[&str]) -> Output {
        self.ok_env(&[], words, extra)
    }

    fn ok_env(&self, envs: &[(&str, &str)], words: &str, extra: &[&str]) -> Output {
        let out = self.exec(envs, false, false, words, extra);
        assert!(out.status.success(), "stderr: {}", err_str(&out));
        out
    }

    fn err(&self, words: &str) -> Output {
        let out = self.exec(&[], false, false, words, &[]);
        assert!(!out.status.success(), "expected failure for {words}");
        out
    }

    fn json(&self, words: &str, extra: &[&str]) -> Value {
        let out = self.exec(&[], false, true, words, extra);
        assert!(out.status.success(), "stderr: {}", err_str(&out));
        serde_json::from_slice(&out.stdout).expect("valid JSON stdout")
    }

    fn sok(&self, words: &str, extra: &[&str]) -> Output {
        let out = self.exec(&[], true, false, words, extra);
        assert!(out.status.success(), "stderr: {}", err_str(&out));
        out
    }

    fn sjson(&self, envs: &[(&str, &str)], words: &str, extra: &[&str]) -> Value {
        let out = self.exec(envs, true, true, words, extra);
        assert!(out.status.success(), "stderr: {}", err_str(&out));
        serde_json::from_slice(&out.stdout).expect("valid JSON stdout")
    }

    fn serr(&self, envs: &[(&str, &str)], words: &str, extra: &[&str]) -> Output {
        let out = self.exec(envs, true, true, words, extra);
        assert!(!out.status.success(), "expected failure for {words}");
        out
    }

    fn doctor(&self, words: &str) -> Output {
        let out = self.exec(&[("PATH", "/nonexistent")], true, false, words, &[]);
        assert!(out.status.success(), "stderr: {}", err_str(&out));
        out
    }

    fn doctor_json(&self) -> Value {
        self.sjson(&[("PATH", "/nonexistent")], "doctor", &[])
    }
}

fn out_str(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn err_str(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn run(args: &[&str]) -> Output {
    Command::new(bin())
        .args(args)
        .output()
        .expect("execute aidememo")
}

fn run_ok(args: &[&str]) -> Output {
    let out = run(args);
    assert!(out.status.success(), "stderr: {}", err_str(&out));
    out
}

fn assert_all(haystack: &str, needles: &[&str]) {
    for n in needles {
        assert!(haystack.contains(n), "missing {n:?} in:\n{haystack}");
    }
}

fn assert_none(haystack: &str, needles: &[&str]) {
    for n in needles {
        assert!(!haystack.contains(n), "unexpected {n:?} in:\n{haystack}");
    }
}

fn setup_skill_dest(name: &str) -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join(name);
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(dest.join("SKILL.md"), "old content").unwrap();
    (dir, dest)
}

fn assert_isolated_skill(
    target: &str,
    env_var: &str,
    dir: &str,
    default_rel: &str,
) -> (TestCtx, PathBuf, Output) {
    let c = TestCtx::new();
    let custom = c.path(dir);
    let env = [(env_var, custom.to_str().unwrap())];
    let out = c.ok_env(&env, "skill install --target", &[target]);
    assert!(custom.join("skills/aidememo/SKILL.md").is_file());
    assert!(!c.path(default_rel).exists());
    (c, custom, out)
}

fn assert_mcp_args(args: &[Value]) {
    assert_eq!(args.len(), 5);
    assert_eq!(args[0].as_str(), Some("--backend"));
    assert_eq!(args[1].as_str(), Some("sqlite"));
    assert_eq!(args[2].as_str(), Some("--store"));
    let p = args[3].as_str();
    assert!(p.is_some_and(|s| s.ends_with("/_meta/wiki.sqlite")));
    assert_eq!(args[4].as_str(), Some("mcp"));
}

fn assert_hints(hints: &[Value], codes: &[&str], kind: &str) {
    for code in codes {
        let hint = hints.iter().find(|h| h["code"] == *code);
        assert!(hint.is_some(), "missing {kind} hint {code}: {hints:?}");
        let action = hint.unwrap()["action"].as_str();
        assert!(
            action.is_some_and(|s| !s.is_empty()),
            "{kind} hint {code} needs action"
        );
    }
}

#[test]
fn session_resume_emits_validated_shell_exports_and_json_metadata() {
    let c = TestCtx::with_store("resume.sqlite");
    let created = c.sjson(
        &[],
        "session new --source-id release-team",
        &["Cross-agent release review"],
    );
    let sid = created["session_id"].as_str().unwrap();

    let shell = out_str(&c.sok("session resume --source-id release-team", &[sid]));
    assert!(shell.contains(&format!("export AIDEMEMO_SESSION_ID='{sid}'")));
    assert!(shell.contains("export AIDEMEMO_SOURCE_ID='release-team'"));

    let payload = c.sjson(&[], "session resume --source-id release-team", &[sid]);
    assert_eq!(payload["session_id"].as_str(), Some(sid));
    assert_eq!(
        payload["env"]["AIDEMEMO_SOURCE_ID"].as_str(),
        Some("release-team")
    );

    let handoff = "session handoff --from codex/coding --to hermes/reviewer";
    let env = [("AIDEMEMO_SOURCE_ID", "release-team")];
    let p = c.sjson(&env, handoff, &["--done-when", "Focused tests pass", sid]);
    assert_eq!(p["source_id"].as_str(), Some("release-team"));
    assert_eq!(p["from_profile"].as_str(), Some("coding"));
    assert_eq!(p["to_profile"].as_str(), Some("reviewer"));
    assert_eq!(p["done_when"].as_str(), Some("Focused tests pass"));

    let path = c.path("handoff.md");
    let args = [
        "--done-when",
        "Focused tests pass",
        "--output",
        path.to_str().unwrap(),
        sid,
    ];
    assert!(out_str(&c.sok(handoff, &args)).contains("Resume: eval"));
    assert!(
        std::fs::read_to_string(path)
            .unwrap()
            .contains("## Definition of Done")
    );
}

#[test]
fn account_handoff_cli_dispatch_accept_return_outbox_is_json_stable() {
    let c = TestCtx::with_store("account-handoff.sqlite");
    let h = c.home().to_str().unwrap().to_owned();
    c.ok_args(
        "agent add codex-two --type codex --source-id team-a",
        &["--home", &h, "--workspace", &h],
    );

    let created = c.sjson(
        &[],
        "session new --source-id team-a",
        &["Two Codex accounts review one patch"],
    );
    let sid = created["session_id"].as_str().unwrap();

    // Regression: human-readable Assignment text must never trail JSON output.
    let send_env = [
        ("AIDEMEMO_ACTOR_ID", "codex-one"),
        ("HERMES_KANBAN_TASK", "task-42"),
        ("HERMES_KANBAN_BOARD", "board-a"),
    ];
    let send_args = [
        "--focus",
        "Review the patch",
        "--done-when",
        "Focused tests pass",
        sid,
    ];
    let s = c.sjson(&send_env, "handoff send codex-two", &send_args);
    let hid = s["handoff_id"].as_str().unwrap();
    assert_eq!(s["from_actor"].as_str(), Some("codex-one"));
    assert_eq!(s["to_actor"].as_str(), Some("codex-two"));
    assert_eq!(s["to_agent"].as_str(), Some("codex"));
    assert_eq!(s["source_id"].as_str(), Some("team-a"));
    assert_eq!(s["upstream_system"].as_str(), Some("hermes_kanban"));
    assert_eq!(s["upstream_task_id"].as_str(), Some("task-42"));

    let e2 = [
        ("AIDEMEMO_ACTOR_ID", "codex-two"),
        ("AIDEMEMO_SOURCE_ID", "team-a"),
    ];
    assert_eq!(
        c.sjson(&e2, "handoff inbox", &[])["assignments"][0]["handoff_id"],
        hid
    );

    let acc = c.sjson(
        &[("AIDEMEMO_ACTOR_ID", "codex-two")],
        "handoff accept",
        &[hid],
    );
    assert_eq!(acc["assignment"]["status"], "accepted");
    assert_eq!(acc["resume"]["env"]["AIDEMEMO_ACTOR_ID"], "codex-two");
    assert_eq!(acc["resume"]["env"]["AIDEMEMO_SESSION_ID"], sid);

    let hb = c.sjson(
        &[("AIDEMEMO_ACTOR_ID", "codex-two")],
        "handoff heartbeat",
        &[hid],
    );
    assert_eq!(hb["heartbeat_count"], 1);

    let board = c.sjson(
        &[],
        "handoff board --actor-id codex-two --stale-after 1h",
        &[],
    );
    assert_eq!(board["lanes"]["in_progress"], 1);
    assert_eq!(board["assignments"][0]["lifecycle_owner"], "hermes_kanban");

    let add_fact = |actor: &str, text: &str| -> String {
        let envs = [
            ("AIDEMEMO_SESSION_ID", sid),
            ("AIDEMEMO_SOURCE_ID", "team-a"),
            ("AIDEMEMO_ACTOR_ID", actor),
        ];
        let words = "fact add --entities Release --type note --source-id team-a";
        let v = c.sjson(&envs, words, &["--actor-id", actor, text]);
        v["id"].as_str().unwrap().to_owned()
    };

    let wrong_id = add_fact("claude-main", "Result from another actor");
    let ret_cmd = "handoff return --outcome succeeded";
    let rejected = c.serr(
        &[("AIDEMEMO_ACTOR_ID", "codex-two")],
        ret_cmd,
        &["--result-fact-id", &wrong_id, hid],
    );
    let stderr = err_str(&rejected);
    assert!(stderr.contains("receiving actor"), "stderr: {stderr}");

    let res_id = add_fact("codex-two", "Focused tests pass");
    let done = c.sjson(
        &[("AIDEMEMO_ACTOR_ID", "codex-two")],
        ret_cmd,
        &["--result-fact-id", &res_id, hid],
    );
    assert_eq!(done["status"], "completed");
    assert_eq!(done["result_fact_id"], res_id);

    let outbox = c.sjson(&[("AIDEMEMO_ACTOR_ID", "codex-one")], "handoff outbox", &[]);
    assert_eq!(outbox["assignments"][0]["result_fact_id"], res_id);
    assert_eq!(c.sjson(&[], "handoff show", &[hid])["outcome"], "succeeded");
    assert_eq!(
        c.sjson(
            &[("AIDEMEMO_ACTOR_ID", "codex-one")],
            "handoff status",
            &[hid]
        )["outcome"],
        "succeeded"
    );
}

#[test]
fn installation_profile_crud_stores_runtime_metadata_without_credentials() {
    let c = TestCtx::new();
    let codex_home = c.path("codex-two");
    let workspace = c.path("workspace");
    std::fs::create_dir_all(&codex_home).unwrap();
    std::fs::create_dir_all(&workspace).unwrap();

    let extra = [
        "--config-home",
        codex_home.to_str().unwrap(),
        "--workspace",
        workspace.to_str().unwrap(),
    ];
    let added = c.json(
        "installation add codex-two --agent codex --source-id team-a --pass-env RELEASE_CHANNEL",
        &extra,
    );
    assert_eq!(added["alias"], "codex-two");
    assert_eq!(added["installation"]["env_policy"], "core");
    assert_eq!(added["installation"]["pass_env"][0], "RELEASE_CHANNEL");

    let cfg = c.read(".aidememo/config.toml");
    assert!(cfg.contains("[installations.codex-two]"));
    let parsed: toml::Value = cfg.parse().unwrap();
    let profile = parsed["installations"]["codex-two"].as_table().unwrap();
    for key in ["token", "secret", "password"] {
        assert!(!profile.contains_key(key));
    }

    let shown = c.json("installation show codex-two", &[]);
    assert_eq!(
        shown["installation"]["config_home"],
        codex_home.to_str().unwrap()
    );
    c.json("installation remove codex-two", &[]);
}

#[test]
fn mcp_install_codex_honors_codex_home() {
    let c = TestCtx::new();
    let codex_home = c.path("isolated-codex");
    std::fs::create_dir_all(&codex_home).unwrap();
    let env = [("CODEX_HOME", codex_home.to_str().unwrap())];
    c.ok_env(
        &env,
        "mcp-install --target codex --source-id team-a --actor-id codex-two --no-verify",
        &[],
    );
    let cfg = std::fs::read_to_string(codex_home.join("config.toml")).unwrap();
    assert!(cfg.contains("AIDEMEMO_ACTOR_ID = \"codex-two\""));
    assert!(!c.path(".codex/config.toml").exists());
}

// ---------------------------------------------------------------------------
// `aidememo skill install`
// ---------------------------------------------------------------------------

#[test]
fn skill_install_list_targets_lists_all_supported() {
    let stdout = out_str(&run_ok(&["skill", "install", "--list-targets"]));
    assert_all(&stdout, &["claude", "hermes", "openclaw", "agents", "pi"]);
}

#[test]
fn skill_install_hermes_honors_hermes_home() {
    assert_isolated_skill(
        "hermes",
        "HERMES_HOME",
        "isolated-hermes",
        ".hermes/skills/aidememo/SKILL.md",
    );
}

#[test]
fn skill_install_claude_honors_claude_config_dir() {
    assert_isolated_skill(
        "claude",
        "CLAUDE_CONFIG_DIR",
        "isolated-claude",
        ".claude/skills/aidememo/SKILL.md",
    );
}

#[test]
fn skill_install_pi_uses_native_agent_skills_directory() {
    let (c, pi_dir, out) = assert_isolated_skill(
        "pi",
        "PI_CODING_AGENT_DIR",
        "isolated-pi-agent",
        ".config/pi/AGENTS.md",
    );
    assert!(pi_dir.join("skills/aidememo/REFERENCE.md").is_file());
    assert!(!c.path(".config/pi/AGENTS.md").exists());
    let stdout = out_str(&out);
    assert!(stdout.contains("Ready for pi"));
    assert!(!stdout.contains("mcp-install --target pi"));
}

#[test]
fn skill_install_writes_skill_and_reference() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("hermes-skill");
    run_ok(&[
        "skill",
        "install",
        "--target",
        "hermes",
        "--dest",
        dest.to_str().unwrap(),
    ]);

    let skill = std::fs::read_to_string(dest.join("SKILL.md")).unwrap();
    assert!(skill.starts_with("---"), "SKILL.md missing frontmatter");
    assert!(
        skill.contains("name: aidememo"),
        "name field missing in SKILL.md"
    );
    let reference = std::fs::read_to_string(dest.join("REFERENCE.md")).unwrap();
    assert!(!reference.is_empty(), "REFERENCE.md should not be empty");
}

#[test]
fn skill_install_refuses_existing_dest_without_force() {
    let (_dir, dest) = setup_skill_dest("existing-skill");
    let out = run(&[
        "skill",
        "install",
        "--target",
        "hermes",
        "--dest",
        dest.to_str().unwrap(),
    ]);
    assert!(!out.status.success(), "should refuse without --force");
    let stderr = err_str(&out);
    assert!(
        stderr.contains("already exists"),
        "expected 'already exists', got: {stderr}"
    );
    assert_eq!(
        std::fs::read_to_string(dest.join("SKILL.md")).unwrap(),
        "old content"
    );
}

#[test]
fn skill_install_overwrites_with_force() {
    let (_dir, dest) = setup_skill_dest("force-skill");
    run_ok(&[
        "skill",
        "install",
        "--target",
        "hermes",
        "--dest",
        dest.to_str().unwrap(),
        "--force",
    ]);

    let skill = std::fs::read_to_string(dest.join("SKILL.md")).unwrap();
    assert!(
        skill.contains("name: aidememo"),
        "should now have bundled SKILL.md"
    );
    assert!(
        !skill.contains("old content"),
        "old content should be replaced"
    );
}

#[test]
fn skill_install_unknown_target_errors() {
    let out = run(&["skill", "install", "--target", "nope"]);
    assert!(!out.status.success());
    let stderr = err_str(&out);
    assert!(
        stderr.contains("unknown target"),
        "unexpected stderr: {stderr}"
    );
}

// ---------------------------------------------------------------------------
// `aidememo mcp-install` — file-edit targets (codex, cursor)
// ---------------------------------------------------------------------------

#[test]
fn mcp_install_codex_writes_fresh_config() {
    let c = TestCtx::new();
    c.ok("mcp-install --target codex");

    let parsed = c.toml(".codex/config.toml");
    let entry = &parsed["mcp_servers"]["aidememo"];
    assert_eq!(entry["command"].as_str(), Some("aidememo"));
    assert_eq!(
        entry["env_vars"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect::<Vec<_>>(),
        vec!["REX_BLOCK"]
    );
    let args: Vec<Value> = entry["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| Value::String(v.as_str().unwrap().into()))
        .collect();
    assert_mcp_args(&args);
}

#[test]
fn mcp_install_codex_multi_profile_pins_shared_store_and_distinct_actors() {
    let c = TestCtx::new();
    let pa = c.path("codex-a");
    let pb = c.path("codex-b");
    let store = c.path("shared.sqlite");
    let extra = [
        "--store",
        store.to_str().unwrap(),
        "--codex-home",
        pa.to_str().unwrap(),
        "--actor-id",
        "codex:account-a",
        "--codex-home",
        pb.to_str().unwrap(),
        "--actor-id",
        "codex:account-b",
    ];
    c.ok_args(
        "mcp-install --target codex --source-id project:aidememo",
        &extra,
    );

    for (profile, actor_id) in [(pa, "codex:account-a"), (pb, "codex:account-b")] {
        let parsed: toml::Value = std::fs::read_to_string(profile.join("config.toml"))
            .unwrap()
            .parse()
            .unwrap();
        let entry = &parsed["mcp_servers"]["aidememo"];
        assert_eq!(
            entry["args"].as_array().unwrap()[3].as_str(),
            store.to_str()
        );
        assert_eq!(
            entry["env"]["AIDEMEMO_SOURCE_ID"].as_str(),
            Some("project:aidememo")
        );
        assert_eq!(entry["env"]["AIDEMEMO_ACTOR_ID"].as_str(), Some(actor_id));
    }
}

#[test]
fn mcp_install_codex_preserves_existing_entries() {
    let c = TestCtx::new();
    let cfg = c.path(".codex/config.toml");
    std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
    std::fs::write(
        &cfg,
        "[mcp_servers.context7]\ncommand = \"uvx\"\nargs = [\"context7-mcp\"]\n",
    )
    .unwrap();

    c.ok("mcp-install --target codex");
    let parsed = c.toml(".codex/config.toml");
    assert_eq!(
        parsed["mcp_servers"]["context7"]["command"].as_str(),
        Some("uvx")
    );
    assert_eq!(
        parsed["mcp_servers"]["aidememo"]["command"].as_str(),
        Some("aidememo")
    );
}

#[test]
fn mcp_install_codex_refuses_overwrite_without_force() {
    let c = TestCtx::new();
    c.ok("mcp-install --target codex");
    let stderr = err_str(&c.err("mcp-install --target codex"));
    assert!(
        stderr.contains("already exists"),
        "expected 'already exists', got: {stderr}"
    );
}

#[test]
fn mcp_install_codex_force_overwrites() {
    let c = TestCtx::new();
    c.ok("mcp-install --target codex");
    let stdout = out_str(&c.ok("mcp-install --target codex --force"));
    assert!(
        stdout.contains("Updated"),
        "expected 'Updated' verb, got: {stdout}"
    );
}

#[test]
fn mcp_install_codex_forwards_rex_block_and_preserves_env_on_reinstall() {
    let c = TestCtx::new();
    let cfg_path = c.path(".codex/config.toml");
    std::fs::create_dir_all(cfg_path.parent().unwrap()).unwrap();
    std::fs::write(
        &cfg_path,
        concat!(
            "[mcp_servers.aidememo]\n",
            "command = \"aidememo\"\n",
            "args = [\"mcp\"]\n",
            "env_vars = [\"CUSTOM_PASSTHROUGH\"]\n\n",
            "[mcp_servers.aidememo.env]\n",
            "CUSTOM_KEY = \"keep-me\"\n",
            "AIDEMEMO_ACTOR_ID = \"old-actor\"\n",
        ),
    )
    .unwrap();

    c.ok("mcp-install --target codex --force --actor-id new-actor");
    let parsed = c.toml(".codex/config.toml");
    let entry = &parsed["mcp_servers"]["aidememo"];
    assert_eq!(
        entry["env_vars"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect::<Vec<_>>(),
        vec!["CUSTOM_PASSTHROUGH", "REX_BLOCK"]
    );
    assert_eq!(entry["env"]["CUSTOM_KEY"].as_str(), Some("keep-me"));
    assert_eq!(
        entry["env"]["AIDEMEMO_ACTOR_ID"].as_str(),
        Some("new-actor")
    );

    // Reinstalling without --actor-id keeps existing env values and deduplicates env_vars.
    c.ok("mcp-install --target codex --force");
    let parsed_again = c.toml(".codex/config.toml");
    let entry_again = &parsed_again["mcp_servers"]["aidememo"];
    assert_eq!(
        entry_again["env_vars"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect::<Vec<_>>(),
        vec!["CUSTOM_PASSTHROUGH", "REX_BLOCK"]
    );
    assert_eq!(entry_again["env"]["CUSTOM_KEY"].as_str(), Some("keep-me"));
    assert_eq!(
        entry_again["env"]["AIDEMEMO_ACTOR_ID"].as_str(),
        Some("new-actor")
    );
}

#[test]
fn init_agent_codex_initializes_store_and_mcp_config() {
    let c = TestCtx::new();
    let root = tempfile::tempdir().unwrap();
    let wiki = root.path().join("wiki");
    std::fs::create_dir_all(&wiki).unwrap();
    std::fs::write(wiki.join("redis.md"), "# Redis\n\nRedis note.\n").unwrap();
    let store = root.path().join("wiki.sqlite");

    let extra = ["--store", store.to_str().unwrap(), wiki.to_str().unwrap()];
    let report = c.json("init --agent codex --no-ingest", &extra);
    assert_eq!(report["agent"], "codex");
    assert_eq!(report["no_ingest"], true);
    let steps = report["steps"].as_array().unwrap();
    assert!(
        steps
            .iter()
            .any(|s| s["name"] == "agent_skill_install" && s["status"] == "skipped")
    );
    assert!(
        steps
            .iter()
            .any(|s| s["name"] == "agent_mcp_install" && s["status"] == "ok")
    );

    let parsed = c.toml(".codex/config.toml");
    assert_eq!(
        parsed["mcp_servers"]["aidememo"]["command"].as_str(),
        Some("aidememo")
    );
    assert!(store.exists(), "init should create the store");
}

#[test]
fn overview_honors_global_json_flag() {
    let c = TestCtx::new();
    c.sok(
        "fact add",
        &["Overview JSON smoke fact", "--entities", "Overview"],
    );
    let payload = c.sjson(&[], "overview --recent-days 365", &[]);
    assert_eq!(payload["stats"]["fact_count"], 1);
    assert_eq!(payload["current_fact_count"], 1);
}

#[test]
fn mcp_install_cursor_writes_fresh_config() {
    let c = TestCtx::new();
    c.ok("mcp-install --target cursor");

    let parsed = c.json_file(".cursor/mcp.json");
    assert_eq!(parsed["mcpServers"]["aidememo"]["command"], "aidememo");
    assert_mcp_args(parsed["mcpServers"]["aidememo"]["args"].as_array().unwrap());
}

#[test]
fn mcp_install_cursor_preserves_user_keys() {
    let c = TestCtx::new();
    let cfg = c.path(".cursor/mcp.json");
    std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
    let existing = r#"{"globalIgnore": [".env"], "mcpServers": {"context7": {"command": "uvx"}}}"#;
    std::fs::write(&cfg, existing).unwrap();

    c.ok("mcp-install --target cursor");

    let parsed = c.json_file(".cursor/mcp.json");
    assert_eq!(parsed["globalIgnore"][0], ".env");
    assert_eq!(parsed["mcpServers"]["context7"]["command"], "uvx");
    assert_eq!(parsed["mcpServers"]["aidememo"]["command"], "aidememo");
}

#[test]
fn mcp_install_print_mode_does_not_touch_filesystem() {
    let c = TestCtx::new();
    let stdout = out_str(&c.ok("mcp-install --target cursor --print"));
    assert!(
        !c.path(".cursor/mcp.json").exists(),
        "--print must not touch fs"
    );
    assert!(stdout.contains("Would run"), "stdout: {stdout}");
}

#[test]
fn mcp_install_list_targets_lists_all_supported() {
    let stdout = out_str(&run_ok(&["mcp-install", "--list-targets"]));
    assert_all(
        &stdout,
        &["claude", "hermes", "openclaw", "codex", "cursor"],
    );
}

#[test]
fn mcp_install_file_edit_reports_verified() {
    let c = TestCtx::new();
    let stdout = out_str(&c.ok("mcp-install --target codex"));
    assert!(
        stdout.contains("verified:"),
        "expected verification line: {stdout}"
    );
}

#[test]
fn mcp_install_print_mode_does_not_show_verified() {
    let c = TestCtx::new();
    let stdout = out_str(&c.ok("mcp-install --target codex --print"));
    assert!(
        !stdout.contains("verified:"),
        "print mode should not verify: {stdout}"
    );
}

// ---------------------------------------------------------------------------
// `aidememo doctor` — agent integration matrix
// ---------------------------------------------------------------------------

#[test]
fn doctor_reports_agent_matrix_with_no_installs() {
    let c = TestCtx::new();
    let payload = c.doctor_json();
    let agents = payload["agents"].as_array().unwrap();
    let names: Vec<&str> = agents
        .iter()
        .map(|a| a["target"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "claude", "hermes", "openclaw", "codex", "cursor", "opencode", "pi"
        ]
    );

    for (targets, expected, desc) in [
        (
            &["claude", "hermes", "openclaw"][..],
            Value::Null,
            "null when PATH is stripped",
        ),
        (
            &["codex", "cursor"][..],
            Value::Bool(false),
            "false with empty home",
        ),
    ] {
        for target in targets {
            let entry = agents.iter().find(|a| a["target"] == *target).unwrap();
            assert_eq!(
                entry["mcp_registered"], expected,
                "{target}: expected {desc}"
            );
        }
    }
}

#[test]
fn doctor_detects_codex_and_cursor_after_mcp_install() {
    let c = TestCtx::new();
    c.ok("mcp-install --target codex");
    c.ok("mcp-install --target cursor");

    let payload = c.doctor_json();
    let agents = payload["agents"].as_array().unwrap();
    assert_eq!(
        agents.iter().find(|a| a["target"] == "codex").unwrap()["mcp_registered"],
        true
    );
    assert_eq!(
        agents.iter().find(|a| a["target"] == "cursor").unwrap()["mcp_registered"],
        true
    );
}

#[test]
fn doctor_detects_skill_installation() {
    let c = TestCtx::new();
    let dest = c.path(".hermes/skills/aidememo");
    c.ok_args(
        "skill install --target hermes --dest",
        &[dest.to_str().unwrap()],
    );

    let payload = c.doctor_json();
    let agents = payload["agents"].as_array().unwrap();
    let hermes = agents.iter().find(|a| a["target"] == "hermes").unwrap();
    assert_eq!(
        hermes["skill_installed"],
        true,
        "hermes at {}",
        dest.display()
    );
    let claude = agents.iter().find(|a| a["target"] == "claude").unwrap();
    assert_eq!(
        claude["skill_installed"], false,
        "claude should not be installed"
    );
}

#[test]
fn doctor_fix_lists_install_commands_for_gaps() {
    let c = TestCtx::new();
    let stdout = out_str(&c.doctor("doctor --fix"));
    assert!(
        stdout.contains("Suggested fixes"),
        "missing fixes section: {stdout}"
    );
    assert_all(
        &stdout,
        &[
            "aidememo skill install --target claude",
            "aidememo skill install --target hermes",
            "aidememo skill install --target openclaw",
            "aidememo --backend sqlite mcp-install --target codex",
            "aidememo --backend sqlite mcp-install --target cursor",
        ],
    );
    assert_none(
        &stdout,
        &[
            "aidememo skill install --target codex",
            "aidememo skill install --target cursor",
            "aidememo --backend sqlite mcp-install --target openclaw",
        ],
    );
}

#[test]
fn doctor_without_fix_emits_tip_when_gaps_present() {
    let c = TestCtx::new();
    let stdout = out_str(&c.doctor("doctor"));
    assert!(
        stdout.contains("Run `aidememo doctor --fix`"),
        "missing tip: {stdout}"
    );
    assert!(!stdout.contains("Suggested fixes"));
}

#[test]
fn doctor_json_includes_fixes_array() {
    let c = TestCtx::new();
    let payload = c.doctor_json();
    let fixes = payload["fixes"].as_array().expect("fixes array");
    let kinds: Vec<&str> = fixes.iter().map(|f| f["kind"].as_str().unwrap()).collect();
    for kind in ["skill", "mcp", "sharing"] {
        assert!(kinds.contains(&kind), "fixes should include {kind}");
    }
    let commands: Vec<&str> = fixes
        .iter()
        .map(|f| f["command"].as_str().unwrap())
        .collect();
    for needle in [
        "aidememo skill install",
        "aidememo --backend sqlite mcp-install",
        "aidememo config set store.lock_retry_ms 5000",
    ] {
        assert!(commands.iter().any(|cmd| cmd.contains(needle)));
    }
}

#[test]
fn doctor_json_includes_workflow_readiness_hints() {
    let c = TestCtx::new();
    let payload = c.doctor_json();
    let wf = &payload["workflow"];
    assert_eq!(wf["ready"], false);
    assert_eq!(wf["recent_ticket_count"], 0);
    let hints = wf["hints"].as_array().expect("hints array");
    assert_hints(
        hints,
        &["workflow_no_mcp_agent", "workflow_no_recent_tickets"],
        "workflow",
    );
}

#[test]
fn doctor_json_includes_shared_store_guidance() {
    let c = TestCtx::new();
    let payload = c.doctor_json();
    let sh = &payload["sharing"];
    assert_eq!(sh["lock_retry_ms"], 0);
    assert_eq!(sh["serverless_recommended_writers"], 4);
    assert_eq!(sh["high_concurrency_writers"], 8);
    assert_eq!(sh["daemon"]["state"], "none");
    assert_eq!(sh["recommended_mode"], "serverless_fail_fast");
    let hints = sh["hints"].as_array().expect("sharing hints array");
    assert_hints(
        hints,
        &[
            "sharing_retry_disabled",
            "sharing_daemon_for_high_concurrency",
        ],
        "sharing",
    );
}

#[test]
fn doctor_fix_shell_emits_only_commands_one_per_line() {
    let c = TestCtx::new();
    let stdout = out_str(&c.doctor("doctor --fix --shell"));
    let lines: Vec<&str> = stdout.lines().collect();
    assert!(!lines.is_empty(), "expected at least one fix line");
    for line in &lines {
        assert!(line.starts_with("aidememo "), "unexpected line: {line:?}");
        assert!(!line.contains('#'), "comment leaked into --shell: {line:?}");
    }

    let plain_stdout = out_str(&c.doctor("doctor --fix"));
    for line in &lines {
        assert!(
            plain_stdout.contains(line),
            "missing `{line}` in --fix output"
        );
    }
}

#[test]
fn doctor_human_output_includes_agent_section() {
    let c = TestCtx::new();
    let stdout = out_str(&c.doctor("doctor"));
    assert!(stdout.contains("Agent integration:"));
    assert_all(
        &stdout,
        &["claude", "hermes", "openclaw", "codex", "cursor", "legend:"],
    );
}

#[test]
fn handoff_send_supports_unregistered_actor_auto_session_and_upstream_metadata() {
    let c = TestCtx::with_store("regent-handoff.sqlite");

    // Without --allow-unregistered, an ad-hoc actor is still rejected.
    let rejected = c.serr(
        &[("AIDEMEMO_ACTOR_ID", "regent")],
        "handoff send ad-hoc-reviewer",
        &["--auto-session", "--focus", "Should fail"],
    );
    let stderr = err_str(&rejected);
    assert!(stderr.contains("is not connected"), "stderr: {stderr}");

    // Combining --allow-unregistered with --rex-spawn fails closed.
    let spawn_err = c.serr(
        &[("AIDEMEMO_ACTOR_ID", "regent")],
        "handoff send ad-hoc-reviewer",
        &[
            "--allow-unregistered",
            "--auto-session",
            "--rex-spawn",
            "window",
        ],
    );
    let spawn_stderr = err_str(&spawn_err);
    assert!(
        spawn_stderr.contains("--rex-spawn requires a registered agent installation"),
        "stderr: {spawn_stderr}"
    );

    // Full ad-hoc dispatch on an unbound tab with --allow-unregistered, --auto-session, and generic --upstream-*.
    let send_args = [
        "--allow-unregistered",
        "--auto-session",
        "--from",
        "regent",
        "--source-id",
        "rex-tab:window:9",
        "--focus",
        "Verify mobile handoff",
        "--done-when",
        "Fact recorded and returned",
        "--upstream-system",
        "regent",
        "--upstream-task-id",
        "macbook-pro::window:9",
        "--upstream-board-id",
        "fleet-1",
        "--rex-session",
        "session:1",
        "--rex-tab",
        "window:9",
    ];
    let sent = c.sjson(&[], "handoff send ad-hoc-reviewer", &send_args);
    let hid = sent["handoff_id"].as_str().expect("handoff_id");
    let sid = sent["session_id"].as_str().expect("session_id");
    assert!(sid.starts_with("session-"), "unexpected session_id: {sid}");
    assert_eq!(sent["from_actor"].as_str(), Some("regent"));
    assert_eq!(sent["to_actor"].as_str(), Some("ad-hoc-reviewer"));
    assert_eq!(sent["to_agent"].as_str(), Some("manual"));
    assert_eq!(sent["source_id"].as_str(), Some("rex-tab:window:9"));
    assert_eq!(sent["upstream_system"].as_str(), Some("regent"));
    assert_eq!(
        sent["upstream_task_id"].as_str(),
        Some("macbook-pro::window:9")
    );
    assert_eq!(sent["upstream_board_id"].as_str(), Some("fleet-1"));
    assert_eq!(sent["target_rex_session"].as_str(), Some("session:1"));
    assert_eq!(sent["target_rex_tab"].as_str(), Some("window:9"));

    let board = c.sjson(
        &[],
        "handoff board --actor-id ad-hoc-reviewer --stale-after 1h",
        &[],
    );
    assert_eq!(board["lanes"]["ready"], 1);
    assert_eq!(board["assignments"][0]["lifecycle_owner"], "regent");

    // Target ad-hoc actor can accept, record a scoped fact, and return evidence.
    let acc = c.sjson(
        &[("AIDEMEMO_ACTOR_ID", "ad-hoc-reviewer")],
        "handoff accept",
        &[hid],
    );
    assert_eq!(acc["assignment"]["status"], "accepted");

    let fact = c.sjson(
        &[
            ("AIDEMEMO_SESSION_ID", sid),
            ("AIDEMEMO_SOURCE_ID", "rex-tab:window:9"),
            ("AIDEMEMO_ACTOR_ID", "ad-hoc-reviewer"),
        ],
        "fact add --entities Release --type note --source-id rex-tab:window:9",
        &["Mobile handoff verified"],
    );
    let rfid = fact["id"].as_str().expect("result fact id");
    let ret = c.sjson(
        &[("AIDEMEMO_ACTOR_ID", "ad-hoc-reviewer")],
        "handoff return --outcome succeeded",
        &["--result-fact-id", rfid, hid],
    );
    assert_eq!(ret["status"], "completed");
    assert_eq!(ret["outcome"], "succeeded");
}
