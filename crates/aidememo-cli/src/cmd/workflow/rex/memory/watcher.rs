//! Store-local observer. Only a matched hook receives previews over the user-private socket.
use super::{
    bootstrap::{RecentFactSummary, collect_tab_facts},
    connections::{Agent, Tracker, Turn},
    directory, env_nonempty, normalize_store_path,
    topology::{self, ResolvedRexScope, RexLocation},
};
use crate::rex_tty::scrub_command;
use aidememo_core::{AideMemo, Config};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    os::unix::{fs::MetadataExt, net::UnixStream, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

const LUA: &str = include_str!("../../../../../assets/rex/aidememo-memory.lua");
const MAX_AGE: Duration = Duration::from_secs(15);

pub(super) fn socket(store: &Path) -> Result<PathBuf> {
    let digest = Sha256::digest(store.as_os_str().as_encoded_bytes());
    let key = u64::from_be_bytes(digest[..8].try_into()?);
    Ok(directory()?.join(format!("{key:016x}")))
}

pub(super) fn request(store: &Path, msg: &Value, timeout: Duration) -> Result<Value> {
    let mut stream = UnixStream::connect(socket(store)?)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    stream.write_all(&serde_json::to_vec(msg)?)?;
    stream.shutdown(std::net::Shutdown::Write)?;
    Ok(serde_json::from_reader(stream.take(128 * 1024))?)
}

pub(super) fn control(store: &Path, stop: bool) -> Result<Value> {
    let path = socket(store)?;
    let stopped = json!({"running":false,"connected":false});
    if !path.exists() {
        return Ok(stopped);
    }
    let reply = request(
        store,
        &json!({"op":if stop {"stop"} else {"status"}}),
        Duration::from_secs(2),
    );
    match reply {
        Err(e)
            if e.downcast_ref::<std::io::Error>().is_some_and(|e| {
                matches!(
                    e.kind(),
                    std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound
                )
            }) =>
        {
            Ok(stopped)
        }
        _ => reply,
    }
}

pub(super) fn start(store: &Path) -> Result<Value> {
    ensure!(store.is_file(), "store not found: {}", store.display());
    ensure!(!topology::is_rex_disabled(), "Rex integration disabled");
    let current = control(store, false)?;
    if current["running"] == true {
        return Ok(current);
    }
    let mut command = Command::new(std::env::current_exe()?);
    scrub_command(&mut command);
    for key in [
        "AIDEMEMO_ACTOR_ID",
        "AIDEMEMO_SOURCE_ID",
        "AIDEMEMO_SESSION_ID",
        "REX_BLOCK",
        "REX_HOST",
        "CODEX_HOME",
        "CLAUDE_CONFIG_DIR",
    ] {
        command.env_remove(key);
    }
    // Resolve the path before leaving the caller's checkout. Do not pin a worktree
    // as the background process's working directory.
    let mut worker = command
        .current_dir(topology::rex_home_dir()?)
        .arg("--store")
        .arg(store)
        .args(["rex", "memory", "run"])
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    for _ in 0..60 {
        std::thread::sleep(Duration::from_millis(100));
        if let Ok(status) = control(store, false)
            && status["connected"] == true
        {
            return Ok(status);
        }
        if worker.try_wait()?.is_some() {
            break;
        }
    }
    if worker.try_wait()?.is_none() {
        let _ = worker.kill();
        let _ = worker.wait();
    }
    anyhow::bail!(
        "no Rex snapshot received. Check rex whoami and run aidememo rex memory run for diagnostics"
    )
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Key {
    block: String,
    host: String,
    session: String,
    window: String,
    cwd: PathBuf,
    source: String,
}

impl Key {
    fn new(scope: &ResolvedRexScope, block: String, cwd: PathBuf) -> Option<Self> {
        Some(Self {
            block,
            cwd,
            host: scope.host_id.clone()?,
            session: scope.rex_session_id.clone()?,
            window: scope.window_id.clone()?,
            source: scope.read_source_id.clone()?,
        })
    }
}

pub(super) fn lookup(
    store: &Path,
    scope: &ResolvedRexScope,
    agent: Option<&str>,
) -> Option<Vec<RecentFactSummary>> {
    if !topology::rex_home_dir()
        .ok()?
        .join(".aidememo/rex-memory")
        .is_dir()
    {
        return None;
    }
    let key = Key::new(
        scope,
        env_nonempty("REX_BLOCK")?,
        std::env::current_dir().ok()?.canonicalize().ok()?,
    )?;
    let msg = json!({"op":"read","key":key,"agent":agent});
    let reply = request(
        &normalize_store_path(store),
        &msg,
        Duration::from_millis(120),
    )
    .ok()?;
    serde_json::from_value(reply).ok()
}

#[derive(Deserialize)]
struct Pane {
    session: String,
    window: String,
    cwd: PathBuf,
    pid: u32,
    program: String,
    #[serde(default)]
    turn: Turn,
}
struct Entry {
    key: Key,
    pid: u32,
    facts: Vec<RecentFactSummary>,
}
#[derive(Default, Serialize)]
struct Counts {
    panes: usize,
    hits: u64,
    misses: u64,
    empty_hits: u64,
    nonempty_hits: u64,
    miss_reasons: BTreeMap<&'static str, u64>,
}

impl Counts {
    fn record(&mut self, outcome: Result<bool, &'static str>) {
        match outcome {
            Ok(nonempty) => {
                self.hits += 1;
                if nonempty {
                    self.nonempty_hits += 1
                } else {
                    self.empty_hits += 1
                }
            }
            Err(reason) => {
                self.misses += 1;
                *self.miss_reasons.entry(reason).or_default() += 1;
            }
        }
    }
}

#[derive(Default)]
struct State {
    connections: Tracker,
    panes: BTreeMap<String, Entry>,
    agents: BTreeMap<String, Counts>,
    sessions: BTreeMap<String, Counts>,
    reader: Option<Reader>,
    version: Option<i64>,
    scanned: Option<Instant>,
    scans: u64,
    loads: u64,
    reconnects: u64,
}

// SQLite data_version detects commits from other connections even in WAL
// mode. A restored file needs a new handle, regardless of its version.
struct Reader {
    file: (u64, u64),
    wiki: AideMemo,
}
fn identity(store: &Path) -> std::io::Result<(u64, u64)> {
    let m = store.metadata()?;
    Ok((m.dev(), m.ino()))
}

impl State {
    fn scan(&mut self, store: &Path, host: &str, raw: &str) -> Result<()> {
        let mut message: Value = serde_json::from_str(raw)?;
        let panes: BTreeMap<String, Pane> = match message["panes"].take() {
            Value::Array(items) if items.is_empty() => BTreeMap::new(),
            data => serde_json::from_value(data)?,
        };
        let config = Config::load()?;
        let registry = topology::load_registry(&topology::rex_sessions_path()?)?;
        let file = identity(store)?;
        if self.reader.as_ref().is_none_or(|r| r.file != file) {
            self.reader = Some(Reader {
                file,
                wiki: AideMemo::open(store, config.clone())?,
            });
            self.version = None;
        }
        let wiki = &self.reader.as_ref().context("reader unavailable")?.wiki;
        let before = wiki.data_version()?;
        let mut entries = BTreeMap::new();
        let mut by_source = BTreeMap::<String, Vec<RecentFactSummary>>::new();

        for counts in self.agents.values_mut().chain(self.sessions.values_mut()) {
            counts.panes = 0
        }
        let mut agents = Vec::new();
        for (block, pane) in panes {
            if !pane.cwd.is_absolute() {
                continue;
            }
            let Ok(cwd) = pane.cwd.canonicalize() else {
                continue;
            };
            let loc = RexLocation {
                host_id: Some(host.into()),
                session_id: pane.session,
                window_id: Some(pane.window),
                block_id: Some(block.clone()),
                ..Default::default()
            };
            let scope = topology::with_workspace(
                topology::scope_for_location(store, &config, &registry, loc),
                || crate::cmd::project::workspace_source_at(&config, store, &cwd),
            );
            let Some(key) = Key::new(&scope, block.clone(), cwd) else {
                continue;
            };
            let entry = if let Some(old) = self.panes.remove(&block)
                && self.version == Some(before)
                && old.key == key
                && old.pid == pane.pid
            {
                old
            } else {
                let facts = match by_source.get(&key.source) {
                    Some(cached) => cached.clone(),
                    None => {
                        let facts = collect_tab_facts(wiki, &scope)?;
                        self.loads += 1;
                        by_source.insert(key.source.clone(), facts.clone());
                        facts
                    }
                };
                Entry {
                    key,
                    pid: pane.pid,
                    facts,
                }
            };
            if matches!(pane.program.as_str(), "codex" | "claude") {
                agents.push(Agent {
                    block_id: block.clone(),
                    session_id: entry.key.session.clone(),
                    agent: pane.program.clone(),
                    pid: pane.pid,
                    turn: pane.turn,
                    source: scope.write_source_id.clone().unwrap_or_default(),
                });
            }
            self.agents.entry(pane.program).or_default().panes += 1;
            self.sessions
                .entry(entry.key.session.clone())
                .or_default()
                .panes += 1;
            entries.insert(block, entry);
        }
        self.version = (wiki.data_version()? == before).then_some(before);
        // Session rows have the lifetime of the observed session. Never allocate
        // rows for arbitrary identifiers supplied by a socket request.
        self.sessions.retain(|_, counts| counts.panes != 0);
        if !self.connected() {
            self.connections = Tracker::default();
        }
        self.connections.scan(store, agents);
        self.panes = entries;
        self.scanned = Some(Instant::now());
        self.scans += 1;
        Ok(())
    }

    fn connected(&self) -> bool {
        self.scanned.is_some_and(|t| t.elapsed() < MAX_AGE)
    }

    fn respond(&mut self, store: &Path, msg: Value) -> Result<Value> {
        match msg["op"].as_str() {
            Some("connections") => {
                Ok(json!({"connected":self.connected(),"agents":self.connections.agents()}))
            }
            Some("read") => {
                let key: Key = serde_json::from_value(msg["key"].clone())?;
                let result = match self.panes.get(&key.block) {
                    _ if !self.connected() => Err("stale_snapshot"),
                    None => Err("unseen_pane"),
                    Some(e)
                        if e.key.host != key.host
                            || e.key.session != key.session
                            || e.key.window != key.window =>
                    {
                        Err("location_changed")
                    }
                    Some(e) if e.key.cwd != key.cwd => Err("cwd_changed"),
                    Some(e) if e.key.source != key.source => Err("source_changed"),
                    Some(e)
                        if e.key == key
                            && self.version.is_some()
                            && self.reader.as_ref().is_some_and(|r| {
                                Some(r.file) == identity(store).ok()
                                    && r.wiki.data_version().ok() == self.version
                            }) =>
                    {
                        Ok(&e.facts)
                    }
                    _ => Err("store_changed"),
                };
                let agent = match msg["agent"].as_str() {
                    Some("claude") => "claude",
                    Some("codex") => "codex",
                    Some("agy") => "agy",
                    _ => "other",
                };
                let outcome = result.map(|facts| !facts.is_empty());
                self.agents.entry(agent.into()).or_default().record(outcome);
                if let Some(counts) = self.sessions.get_mut(&key.session) {
                    counts.record(outcome);
                }
                Ok(json!(result.ok()))
            }
            Some("status") => Ok(json!({
                "running": true,
                "connected": self.connected(),
                "pid": std::process::id(),
                "panes": self.panes.len(),
                "agents": self.agents,
                "sessions": self.sessions,
                "empty_hits": self.agents.values().map(|a|a.empty_hits).sum::<u64>(),
                "nonempty_hits": self.agents.values().map(|a|a.nonempty_hits).sum::<u64>(),
                "scans": self.scans,
                "loads": self.loads,
                "reconnects": self.reconnects,
                "hits": self.agents.values().map(|a|a.hits).sum::<u64>(),
                "misses": self.agents.values().map(|a|a.misses).sum::<u64>(),
            })),
            Some("stop") => Ok(json!({"running":false,"connected":false})),
            _ => anyhow::bail!("unknown request"),
        }
    }
}

async fn serve_request(
    mut socket: tokio::net::UnixStream,
    store: &Path,
    state: &mut State,
) -> Result<bool> {
    let mut buf = Vec::new();
    (&mut socket).take(16384).read_to_end(&mut buf).await?;
    let msg: Value = serde_json::from_slice(&buf)?;
    let stop = msg["op"] == "stop";
    let reply = state.respond(store, msg)?;
    socket.write_all(&serde_json::to_vec(&reply)?).await?;
    Ok(stop)
}

async fn stop_requested(
    incoming: std::io::Result<(tokio::net::UnixStream, tokio::net::unix::SocketAddr)>,
    store: &Path,
    state: &mut State,
) -> Result<bool> {
    let (socket, _) = incoming?;
    let reply = tokio::time::timeout(
        Duration::from_millis(200),
        serve_request(socket, store, state),
    )
    .await;
    Ok(matches!(reply, Ok(Ok(true))))
}

async fn observe(listener: &UnixListener, store: &Path, state: &mut State) -> Result<()> {
    let mut who = tokio::process::Command::new(topology::rex_binary());
    scrub_command(who.as_std_mut());
    let out = who
        .args(["--autostart=false", "--timeout", "2s", "whoami", "--json"])
        .env_remove("REX_BLOCK")
        .kill_on_drop(true)
        .output()
        .await?;
    ensure!(out.status.success(), "rex whoami failed");
    let location: Value = serde_json::from_slice(&out.stdout)?;
    ensure!(
        location["endpoint"]
            .as_str()
            .is_some_and(|s| s.starts_with("unix:")),
        "only local Rex sockets are supported"
    );
    let host = location["host_id"].as_str().context("missing Rex host")?;
    let uid = directory()?.metadata()?.uid();
    let mut cmd = tokio::process::Command::new(topology::rex_binary());
    scrub_command(cmd.as_std_mut());
    let mut child = cmd
        .args([
            "--autostart=false",
            "do",
            "--all",
            "--fail-fast",
            "-e",
            LUA,
            "--args",
        ])
        .arg(json!({"host":host,"uid":uid}).to_string())
        .env_remove("REX_BLOCK")
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut lines = BufReader::new(child.stdout.take().context("missing Rex stream")?).lines();
    let mut deadline = tokio::time::Instant::now() + MAX_AGE;
    loop {
        tokio::select! {
            line = lines.next_line() => {
                let Some(line) = line? else { anyhow::bail!("Rex stream ended") };
                state.scan(store, host, &line)?;
                deadline = tokio::time::Instant::now() + MAX_AGE;
            }
            incoming = listener.accept() => {
                if stop_requested(incoming, store, state).await? {
                    let _ = child.kill().await;
                    return Ok(());
                }
            }
            _ = tokio::time::sleep_until(deadline) => anyhow::bail!("Rex snapshot timeout"),
            _ = tokio::signal::ctrl_c() => return Ok(()),
        }
    }
}

async fn supervise(listener: UnixListener, store: &Path) -> Result<()> {
    let mut state = State::default();
    loop {
        match observe(&listener, store, &mut state).await {
            Ok(()) => return Ok(()),
            Err(e) if state.scans == 0 => return Err(e),
            Err(e) => tracing::warn!("Rex observer reconnect: {e}"),
        }
        state.panes.clear();
        state.connections = Tracker::default();
        state.reader = None;
        state.version = None;
        state.scanned = None;
        state.reconnects += 1;
        for counts in state.agents.values_mut().chain(state.sessions.values_mut()) {
            counts.panes = 0;
        }
        let retry = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            tokio::select! {
                incoming = listener.accept() => {
                    if stop_requested(incoming, store, &mut state).await? {
                        return Ok(());
                    }
                }
                _ = tokio::time::sleep_until(retry) => break,
                _ = tokio::signal::ctrl_c() => return Ok(()),
            }
        }
    }
}

pub(super) fn run(store: &Path) -> Result<()> {
    ensure!(!topology::is_rex_disabled(), "Rex integration disabled");
    let path = socket(store)?;
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_extension("lock"))?;
    lock.try_lock().context("observer already running")?;
    if path.exists() {
        fs::remove_file(&path)?
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(async { supervise(UnixListener::bind(&path)?, store).await });
    let _ = fs::remove_file(path);
    result
}
