#![cfg(unix)]
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    os::unix::{fs::PermissionsExt, net::UnixListener},
    path::PathBuf,
    process::{Child, ChildStdout, Command, Stdio},
    thread,
};

use serde_json::{Value, json};

struct Fixture(tempfile::TempDir);

impl Fixture {
    fn new() -> Self {
        let home = tempfile::tempdir_in("/tmp").expect("home");
        let mut cfg = aidememo_core::Config::default();
        cfg.model.auto_download = false;
        cfg.search.auto_hybrid = false;
        cfg.search.semantic_weight = 0.0;
        cfg.save_to(&home.path().join(".aidememo/config.toml"))
            .expect("config");
        Self(home)
    }

    fn cmd(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_aidememo"));
        cmd.env_clear()
            .env("HOME", self.0.path())
            .env("PATH", "/usr/bin:/bin")
            .arg("--store")
            .arg(self.0.path().join("store.sqlite"))
            .arg("mcp");
        cmd
    }

    fn manage(&self, op: &str) -> Value {
        let out = self.cmd().args(["--shared", op]).output().expect("manage");
        assert!(out.status.success(), "{op}: {out:?}");
        serde_json::from_slice(&out.stdout).expect("status")
    }

    fn client(&self, name: &str) -> Client {
        let mut child = self
            .cmd()
            .env("AIDEMEMO_SOURCE_ID", name)
            .env("AIDEMEMO_ACTOR_ID", format!("{name}-actor"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("proxy");
        let reader = BufReader::new(child.stdout.take().expect("stdout"));
        Client(child, reader)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.cmd().args(["--shared", "stop"]).output();
    }
}

struct Client(Child, BufReader<ChildStdout>);
impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
impl Client {
    fn request(&mut self, tool: &str, args: Value) -> Value {
        let req = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tool,"arguments":args}});
        writeln!(self.0.stdin.as_mut().expect("input"), "{req}").expect("send");
        let mut line = String::new();
        self.1.read_line(&mut line).expect("reply");
        let reply: Value = serde_json::from_str(&line).expect("rpc");
        assert_eq!(reply["id"], 1);
        reply
    }
    fn call(&mut self, tool: &str, args: Value) -> Value {
        let reply = self.request(tool, args);
        assert!(
            reply["error"].is_null() && reply["result"]["isError"] != true,
            "{reply}"
        );
        serde_json::from_str(
            reply["result"]["content"][0]["text"]
                .as_str()
                .expect("text"),
        )
        .expect("payload")
    }
}

#[test]
fn concurrent_start_scopes_restart_and_disable() {
    let fixture = Fixture::new();
    let initial = fixture.manage("enable");
    let path = PathBuf::from(initial["socket"].as_str().expect("path"));
    assert_eq!(
        path.metadata().expect("socket").permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        path.parent()
            .expect("dir")
            .metadata()
            .expect("dir")
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    let mut a = fixture.client("alpha");
    let mut b = fixture.client("beta");
    assert_eq!(fixture.manage("stop")["running"], false);
    thread::scope(|s| {
        s.spawn(|| a.call("aidememo_fact_add", json!({"content":"one"})));
        s.spawn(|| b.call("aidememo_fact_add", json!({"content":"two"})));
    });
    let status = fixture.manage("status");
    assert_eq!(status["requests"], 2);
    assert_ne!(status["pid"], initial["pid"]);
    let restarted = fixture.manage("restart");
    assert_ne!(status["pid"], restarted["pid"]);
    for (client, source, content) in [(&mut a, "alpha", "one"), (&mut b, "beta", "two")] {
        let payload = client.call("aidememo_fact_list", json!({}));
        let facts = payload["facts"].as_array().expect("facts");
        assert_eq!(facts.len(), 1);
        assert_eq!(facts[0]["source_id"], source);
        assert_eq!(facts[0]["content"], content);
        assert_eq!(facts[0]["actor_id"], format!("{source}-actor"));
    }
    assert_eq!(fixture.manage("status")["requests"], 2);
    assert_eq!(fixture.manage("disable")["enabled"], false);
    assert_eq!(
        a.call("aidememo_fact_list", json!({}))["facts"][0]["content"],
        "one"
    );
    assert!(!path.exists());
}

#[test]
fn lost_write_reply_never_replays_or_falls_back() {
    let fixture = Fixture::new();
    let status = fixture.manage("enable");
    let path = PathBuf::from(status["socket"].as_str().expect("socket"));
    fixture.manage("stop");
    let fake = UnixListener::bind(&path).expect("bind");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("permissions");
    let mut a = fixture.client("alpha");
    let request = thread::spawn(move || {
        let (mut stream, _) = fake.accept().expect("accept");
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).expect("request");
        serde_json::from_slice::<Value>(&buf).expect("envelope")
    });
    let reply = a.request("aidememo_fact_add", json!({"content":"lost"}));
    assert_eq!(reply["error"]["code"], -32000);
    assert_eq!(
        request.join().expect("join")["rpc"]["params"]["name"],
        "aidememo_fact_add"
    );
    assert_eq!(fixture.manage("status")["running"], false);
    assert_eq!(a.call("aidememo_fact_list", json!({}))["facts"], json!([]));
    assert_eq!(fixture.manage("status")["requests"], 1);
}

#[test]
fn refuses_unsafe_files_and_directories() {
    let fixture = Fixture::new();
    let path = PathBuf::from(fixture.manage("status")["socket"].as_str().expect("path"));
    fs::write(&path, b"keep").expect("file");
    assert!(
        !fixture
            .cmd()
            .args(["--shared", "enable"])
            .status()
            .expect("enable")
            .success()
    );
    assert_eq!(fs::read(&path).expect("file"), b"keep");
    fs::remove_file(&path).expect("remove");
    fs::set_permissions(
        path.parent().expect("dir"),
        fs::Permissions::from_mode(0o755),
    )
    .expect("permissions");
    assert!(
        !fixture
            .cmd()
            .args(["--shared", "enable"])
            .status()
            .expect("enable")
            .success()
    );
}

#[test]
fn model_idle_retires_server_and_unchanged_proxy_reconnects() {
    let fixture = Fixture::new();
    let home = fixture.0.path();
    let model = home.join("model");
    fs::create_dir(&model).expect("model");
    let vocab =
        r#"{"model":{"type":"WordLevel","vocab":{"[UNK]":0,"walnut":1},"unk_token":"[UNK]"}}"#;
    fs::write(model.join("tokenizer.json"), vocab).expect("tokenizer");
    fs::write(model.join("config.json"), "{}").expect("model config");
    let header = br#"{"embeddings":{"dtype":"F32","shape":[2,1],"data_offsets":[0,8]}}"#;
    let mut weights = (header.len() as u64).to_le_bytes().to_vec();
    weights.extend(header);
    weights.extend(0f32.to_le_bytes());
    weights.extend(1f32.to_le_bytes());
    fs::write(model.join("model.safetensors"), weights).expect("weights");
    let mut cfg = aidememo_core::Config::default();
    cfg.model.name = model.display().to_string();
    cfg.model.auto_download = false;
    cfg.save_to(&home.join(".aidememo/config.toml"))
        .expect("config");
    let out = fixture
        .cmd()
        .env("AIDEMEMO_MCP_MODEL_IDLE_SECS", "1")
        .args(["--shared", "enable"])
        .output()
        .expect("enable");
    assert!(out.status.success(), "{out:?}");
    let initial: Value = serde_json::from_slice(&out.stdout).expect("status");
    let mut client = fixture.client("alpha");
    client.call("aidememo_fact_add", json!({"content":"walnut"}));
    let hits = client.call(
        "aidememo_search",
        json!({"query":"walnut","auto_hybrid":false}),
    );
    assert_eq!(hits["results"][0]["content"], "walnut");
    let socket = PathBuf::from(initial["socket"].as_str().expect("socket"));
    for _ in 0..50 {
        if !socket.exists() {
            break;
        }
        thread::sleep(std::time::Duration::from_millis(100));
    }
    assert_eq!(fixture.manage("status")["running"], false);
    assert_eq!(
        client.call("aidememo_fact_list", json!({}))["facts"][0]["content"],
        "walnut"
    );
    assert_ne!(fixture.manage("status")["pid"], initial["pid"]);
}
