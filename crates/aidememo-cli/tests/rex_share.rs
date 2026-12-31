//! Two homes, two local stores, a private Unix forward, no installed Rex.
#![cfg(unix)]
use serde_json::Value;
use std::{
    fs, io,
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::Duration,
};

struct Node {
    home: PathBuf,
}
impl Node {
    fn new(root: &Path, name: &str) -> Self {
        let node = Self {
            home: root.join(name),
        };
        fs::create_dir(&node.home).unwrap();
        for project in ["shared", "private"] {
            fs::create_dir(node.home.join(project)).unwrap();
            let out = node
                .cmd()
                .args([
                    "project",
                    "create",
                    project,
                    "--workspace",
                    project,
                    "--path",
                    "db.sqlite",
                ])
                .output()
                .unwrap();
            assert!(out.status.success(), "{:?}", out.stderr);
        }
        node.add("shared", "decision", name, &[]);
        node
    }
    fn cmd(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_aidememo"));
        c.env_clear()
            .env("HOME", &self.home)
            .env("PATH", "/bin:/usr/bin")
            .current_dir(&self.home)
            .args(["--store", "db.sqlite", "--json"]);
        c
    }
    fn json(&self, args: &[&str]) -> Value {
        let out = self.cmd().args(args).output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }
    fn add(&self, project: &str, kind: &str, content: &str, extra: &[&str]) {
        self.json(
            &[
                "fact",
                "add",
                "--source-id",
                project,
                "--type",
                kind,
                content,
            ]
            .into_iter()
            .chain(extra.iter().copied())
            .collect::<Vec<_>>(),
        );
    }
    fn share(&self) -> PathBuf {
        self.home.join(".aidememo/rex-share")
    }
    fn configure(&self, role: &str, extra: &[&str]) {
        self.json(
            &[
                "rex", "share", "setup", "--role", role, "--source", "shared",
            ]
            .into_iter()
            .chain(extra.iter().copied())
            .collect::<Vec<_>>(),
        );
    }
}
struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn relay(from: UnixStream, mut to: UnixStream) {
    let _ = io::copy(&mut &from, &mut to);
    let _ = to.shutdown(std::net::Shutdown::Write);
}
fn exchange(client: &Node, primary: &Node, expect_ok: bool) -> Option<Value> {
    let socket = client.share().join("peer.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).unwrap();
    let addr = primary.share().join("primary.sock");
    let mut command = client
        .cmd()
        .args(["rex", "share", "sync"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut link = None;
    for _ in 0..300 {
        if let Ok((c, _)) = listener.accept() {
            link = Some(c);
            break;
        }
        if command.try_wait().unwrap().is_some() {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    let c = link.expect("client connected");
    c.set_nonblocking(false).unwrap();
    let p = UnixStream::connect(addr).unwrap();
    let (cr, pr) = (c.try_clone().unwrap(), p.try_clone().unwrap());
    let worker = thread::spawn(move || relay(cr, p));
    relay(pr, c);
    worker.join().unwrap();
    fs::remove_file(socket).unwrap();
    let out = command.wait_with_output().unwrap();
    assert_eq!(
        out.status.success(),
        expect_ok,
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    expect_ok.then(|| serde_json::from_slice(&out.stdout).unwrap())
}

#[test]
fn only_mutually_selected_knowledge_crosses_and_reconnect_is_idempotent() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let a = Node::new(root.path(), "primary");
    let b = Node::new(root.path(), "client");
    for source in ["*", "GLOBAL", "shared|private", "rex-tab:w", "unregistered"] {
        assert!(
            !b.cmd()
                .args([
                    "rex", "share", "setup", "--role", "client", "--source", source
                ])
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    a.configure("primary", &["--source", "private", "--include-notes"]);
    b.configure("client", &[]);
    a.add("private", "decision", "other project", &[]);
    a.add("shared", "note", "ordinary", &[]);
    a.add("shared", "lesson", "personal", &["--tags", "private"]);
    a.add("shared", "decision", "keep here", &["--tags", "local-only"]);
    a.add(
        "shared",
        "lesson",
        "sk-proj-12345678901234567890123456",
        &[],
    );
    b.add(
        "shared",
        "convention",
        "use checks",
        &["--entities", "sensitive-name", "--actor-id", "local-owner"],
    );
    let _server = Server(a.cmd().args(["rex", "share", "run"]).spawn().unwrap());
    for _ in 0..300 {
        if a.share().join("primary.sock").exists() {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        !b.cmd()
            .args(["rex", "share", "sync"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let first = exchange(&b, &a, true).unwrap();
    assert_eq!(first["sent"], 2);
    assert_eq!(first["accepted"], 1);
    assert_eq!(first["last_projects"], serde_json::json!(["shared"]));
    let facts = b.json(&["fact", "list", "--source-id", "shared"]);
    assert_eq!(facts.as_array().unwrap().len(), 3);
    assert!(!facts.to_string().contains("personal"));
    assert!(
        b.json(&["fact", "list", "--source-id", "private"])
            .as_array()
            .unwrap()
            .is_empty()
    );
    let items = a
        .json(&["fact", "list", "--source-id", "shared"])
        .to_string();
    assert!(
        items.contains("use checks")
            && !items.contains("sensitive-name")
            && !items.contains("local-owner")
    );
    let again = exchange(&b, &a, true).unwrap();
    assert_eq!(again["sent"], 0);
    assert_eq!(again["accepted"], 0);
    a.json(&["rex", "share", "pause"]);
    exchange(&b, &a, false);
    a.json(&["rex", "share", "resume"]);
    b.configure("client", &["--include-notes"]);
    exchange(&b, &a, true);
    let end = b.json(&["fact", "list", "--source-id", "shared"]);
    assert_eq!(end.as_array().unwrap().len(), 4);
    assert!(end.to_string().contains("ordinary"));
    assert!(
        !b.json(&["rex", "share", "status"])
            .to_string()
            .contains("ordinary")
    );
}

#[test]
fn replacement_follows_offline_chain_but_protects_local_records_and_private_hops() {
    use aidememo_core::{AideMemo, Config, FactListOpts, types::FactUpdate};
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let a = Node::new(root.path(), "primary");
    let b = Node::new(root.path(), "client");
    a.configure("primary", &[]);
    b.configure("client", &[]);
    for name in [
        "pinned",
        "edited",
        "collision",
        "before private",
        "before delete",
    ] {
        a.add("shared", "decision", name, &[]);
    }
    b.add("shared", "decision", "collision", &[]);
    let _server = Server(a.cmd().args(["rex", "share", "run"]).spawn().unwrap());
    for _ in 0..300 {
        if a.share().join("primary.sock").exists() {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    let first = exchange(&b, &a, true).unwrap();
    assert_eq!(first["replacements"], true);
    let open =
        |node: &Node| AideMemo::open(&node.home.join("db.sqlite"), Config::default()).unwrap();
    let left = open(&a);
    let right = open(&b);
    let get = |wiki: &AideMemo, content: &str| {
        wiki.fact_list(FactListOpts {
            source_id: Some("shared".to_owned()),
            limit: None,
            ..Default::default()
        })
        .unwrap()
        .into_iter()
        .find(|f| f.content == content)
        .unwrap()
    };
    let old = get(&right, "primary");
    assert!(old.tags.iter().any(|t| t.starts_with("rex-version:")));
    let pinned = get(&right, "pinned");
    right.fact_pin(&pinned.id, true).unwrap();
    let edited = get(&right, "edited");
    right
        .fact_update(
            &edited.id,
            FactUpdate {
                content: Some("local edit".into()),
                ..Default::default()
            },
        )
        .unwrap();
    a.add("shared", "decision", "middle", &[]);
    a.add("shared", "decision", "latest", &[]);
    a.add("shared", "decision", "hidden", &["--tags", "local-only"]);
    let latest = get(&left, "latest").id;
    for (before, after) in [
        ("primary", "middle"),
        ("middle", "latest"),
        ("pinned", "latest"),
        ("edited", "latest"),
        ("collision", "latest"),
        ("before private", "hidden"),
        ("hidden", "latest"),
    ] {
        left.fact_supersede(&get(&left, before).id, &get(&left, after).id)
            .unwrap();
    }
    left.fact_delete(&get(&left, "before delete").id).unwrap();
    b.add("shared", "lesson", "client update", &[]);
    right
        .fact_supersede(&get(&right, "client").id, &get(&right, "client update").id)
        .unwrap();
    let result = exchange(&b, &a, true).unwrap();
    assert_eq!(result["superseded"], 1);
    let received = get(&right, "latest").id;
    assert_ne!(received, latest);
    assert_eq!(
        right.fact_get(&old.id).unwrap().superseded_by,
        Some(received)
    );
    assert_eq!(
        get(&left, "client").superseded_by,
        Some(get(&left, "client update").id)
    );
    for name in [
        "pinned",
        "local edit",
        "collision",
        "before private",
        "before delete",
    ] {
        assert!(get(&right, name).superseded_at.is_none(), "{name}");
    }
    assert!(
        !right
            .fact_list(FactListOpts::default())
            .unwrap()
            .iter()
            .any(|f| matches!(f.content.as_str(), "hidden" | "middle"))
    );
    let replay = exchange(&b, &a, true).unwrap();
    assert_eq!(replay["accepted"], 0);
    assert_eq!(replay["superseded"], 0);
    assert_eq!(
        right.fact_get(&old.id).unwrap().superseded_by,
        Some(received)
    );
}
