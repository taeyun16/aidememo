//! Per-store Unix transport. One request per connection, with EOF as delimiter.
//! Only the stdio side resolves the calling agent's scope and remote routing.
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::{self, File},
    io::{ErrorKind, Read, Write},
    net::Shutdown,
    os::unix::{
        fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
        net::UnixStream,
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{self, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixListener,
    task::JoinSet,
    time::timeout,
};

use super::{mcp_stdio::model_idle_timeout, mcp_tools::dispatch};
use crate::{AideMemo, Config};

const MAX_REQUEST: u64 = 8 << 20;
const MAX_RESPONSE: u64 = 32 << 20;
const IO_TIMEOUT: Duration = Duration::from_secs(15);
const START_TIMEOUT: Duration = Duration::from_secs(10);

pub(super) struct Endpoint {
    home: PathBuf,
    store: PathBuf,
    socket: PathBuf,
}

impl Endpoint {
    pub(super) fn new(store: &Path) -> Option<Self> {
        let store = crate::rex_tty::normalize_store_path(store);
        let home = dirs::home_dir()?;
        let hash = Sha256::digest(store.as_os_str().as_encoded_bytes());
        let name: String = hash.iter().take(12).map(|b| format!("{b:02x}")).collect();
        let socket = home.join(".aidememo/run").join(format!("{name}.sock"));
        Some(Self {
            home,
            store,
            socket,
        })
    }

    pub(super) fn enabled(&self) -> bool {
        self.socket.with_extension("enabled").is_file()
    }

    fn prepare(&self) -> Result<u32> {
        let dir = self.socket.parent().context("invalid socket path")?;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        let meta = dir.symlink_metadata()?;
        let uid = self.home.metadata()?.uid();
        ensure!(
            meta.is_dir() && meta.uid() == uid && meta.mode() & 0o077 == 0,
            "{} must be a private directory owned by the home owner",
            dir.display()
        );
        Ok(uid)
    }

    fn file(&self, extension: &str) -> Result<File> {
        let path = self.socket.with_extension(extension);
        ensure!(!path.is_symlink(), "refusing symlink {}", path.display());
        Ok(File::options()
            .create(true)
            .read(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(path)?)
    }

    // Serialize competing launchers and admin actions, separate from the server lifetime lock.
    fn lock(&self, extension: &str, wait: Duration, shared: bool) -> Result<File> {
        let file = self.file(extension)?;
        let start = Instant::now();
        loop {
            let result = if shared {
                file.try_lock_shared()
            } else {
                file.try_lock()
            };
            match result {
                Ok(()) => return Ok(file),
                Err(std::fs::TryLockError::WouldBlock) if start.elapsed() < wait => {
                    thread::sleep(Duration::from_millis(25))
                }
                Err(e) => bail!("{extension} lock: {e}"),
            }
        }
    }

    fn connect(&self) -> Result<Option<UnixStream>> {
        let uid = self.prepare()?;
        match self.socket.symlink_metadata() {
            Ok(meta) => ensure!(
                meta.file_type().is_socket() && meta.uid() == uid && meta.mode() & 0o077 == 0,
                "unsafe socket {}",
                self.socket.display()
            ),
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        }
        match UnixStream::connect(&self.socket) {
            Ok(stream) => Ok(Some(stream)),
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => {
                Ok(None)
            }
            Err(e) => Err(e.into()),
        }
    }

    fn control(&self, op: &str) -> Result<Option<Value>> {
        self.connect()?
            .map(|s| exchange(s, &json!({"op": op}), IO_TIMEOUT))
            .transpose()
    }

    fn start(&self) -> Result<Value> {
        if let Some(status) = self.control("status")? {
            return Ok(status);
        }
        // Never inherit the first client's actor, source, Rex pane or credentials.
        let mut cmd = Command::new(env::current_exe()?);
        cmd.env_clear()
            .env("HOME", &self.home)
            .current_dir(&self.home)
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        for key in [
            "PATH",
            "HF_HOME",
            "HF_HUB_OFFLINE",
            "AIDEMEMO_MCP_MODEL_IDLE_SECS",
        ] {
            if let Some(value) = env::var_os(key) {
                cmd.env(key, value);
            }
        }
        let mut child = cmd
            .arg("--store")
            .arg(&self.store)
            .args(["mcp", "--shared", "run"])
            .spawn()?;
        let start = Instant::now();
        let result = (|| -> Result<Value> {
            while start.elapsed() < START_TIMEOUT {
                thread::sleep(Duration::from_millis(30));
                if let Some(status) = self.control("status")? {
                    return Ok(status);
                }
                if let Some(code) = child.try_wait()? {
                    bail!(
                        "server exited ({code}), check store and socket {}",
                        self.socket.display()
                    );
                }
            }
            bail!("server startup timed out")
        })();
        thread::spawn(move || {
            let _ = child.wait();
        });
        result
    }

    pub(super) fn forward(&self, req: &Value) -> Result<Option<Value>> {
        if !self.enabled() {
            return Ok(None);
        }
        // Synchronize connects with socket publication and graceful retirement.
        let connection = {
            let _reader = self.lock("launch", START_TIMEOUT, true)?;
            if !self.enabled() {
                return Ok(None);
            }
            self.connect()?
        };
        let stream = match connection {
            Some(s) => s,
            None => {
                let _guard = self.lock("launch", START_TIMEOUT, false)?;
                if !self.enabled() {
                    return Ok(None);
                }
                self.start()?;
                self.connect()?.context("server unavailable after launch")?
            }
        };
        // A lost reply can mean a committed write. Never reconnect or fall back after sending.
        exchange(stream, &json!({"rpc": req}), Duration::from_secs(120))
            .context("request outcome uncertain, not replayed")
            .map(Some)
    }

    async fn serve(&self, config: Config) -> Result<()> {
        let uid = self.prepare()?;
        let _retiring;
        let _held = self.lock("lock", Duration::ZERO, false)?;
        ensure!(self.connect()?.is_none(), "server already running");
        if self.socket.try_exists()? {
            fs::remove_file(&self.socket)?;
        }
        let idle = model_idle_timeout(
            &config.model.provider,
            env::var("AIDEMEMO_MCP_MODEL_IDLE_SECS").ok().as_deref(),
        );
        let wiki = Arc::new(AideMemo::open(&self.store, config)?);
        let listener = UnixListener::bind(&self.socket)?;
        fs::set_permissions(&self.socket, fs::Permissions::from_mode(0o600))?;
        let count = Arc::new(AtomicU64::new(0));
        let mut jobs = JoinSet::new();
        loop {
            // A model load can leave hundreds of MiB in the allocator even after
            // dropping the model. Retire only after all active RPCs finish.
            let mut wait = idle
                .filter(|_| jobs.is_empty())
                .and_then(|ttl| wiki.embedding_idle_remaining(ttl));
            if wait == Some(Duration::ZERO) {
                if let Ok(guard) = self.lock("launch", Duration::ZERO, false) {
                    _retiring = guard;
                    break;
                }
                wait = Some(Duration::from_millis(100));
            }
            tokio::select! {
                result = listener.accept(), if jobs.len() < 8 => {
                    let (stream, _) = result?;
                    if stream.peer_cred().map(|c| c.uid()).ok() == Some(uid) {
                        jobs.spawn(handle(stream, wiki.clone(), count.clone()));
                    }
                }
                Some(done) = jobs.join_next(), if !jobs.is_empty() => {
                    if matches!(done, Ok(Ok(true))) { break; }
                }
                _ = tokio::time::sleep(wait.unwrap_or_default()), if wait.is_some() => {}
            }
        }
        // The launch lock (held here or by the admin caller) excludes fresh
        // connections. Finish every request already queued in the listen backlog.
        fs::remove_file(&self.socket)?;
        let pending = listener.into_std()?;
        loop {
            if jobs.len() >= 8 {
                jobs.join_next().await;
            }
            let stream = match pending.accept() {
                Ok((s, _)) => s,
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) => return Err(e.into()),
            };
            stream.set_nonblocking(true)?;
            let stream = tokio::net::UnixStream::from_std(stream)?;
            if stream.peer_cred().map(|c| c.uid()).ok() == Some(uid) {
                jobs.spawn(handle(stream, wiki.clone(), count.clone()));
            }
        }
        while jobs.join_next().await.is_some() {}
        Ok(())
    }
}

fn exchange(mut stream: UnixStream, request: &Value, wait: Duration) -> Result<Value> {
    let bytes = serde_json::to_vec(request)?;
    ensure!(bytes.len() as u64 <= MAX_REQUEST, "request too large");
    stream.set_read_timeout(Some(wait))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    stream.write_all(&bytes)?;
    stream.shutdown(Shutdown::Write)?;
    let mut reply = Vec::new();
    stream.take(MAX_RESPONSE + 1).read_to_end(&mut reply)?;
    ensure!(reply.len() as u64 <= MAX_RESPONSE, "reply too large");
    Ok(serde_json::from_slice(&reply)?)
}

async fn handle(
    mut stream: tokio::net::UnixStream,
    wiki: Arc<AideMemo>,
    count: Arc<AtomicU64>,
) -> Result<bool> {
    let mut buf = Vec::new();
    timeout(
        IO_TIMEOUT,
        (&mut stream).take(MAX_REQUEST + 1).read_to_end(&mut buf),
    )
    .await??;
    ensure!(buf.len() as u64 <= MAX_REQUEST, "request too large");
    let mut request: Value = serde_json::from_slice(&buf)?;
    let op = request["op"].as_str();
    let stop = op == Some("stop");
    let reply = if stop || op == Some("status") {
        json!({"running": true, "pid": process::id(), "requests": count.load(Ordering::Relaxed)})
    } else {
        let rpc = request["rpc"].take();
        match serde_json::from_value(rpc) {
            Ok(req) => {
                count.fetch_add(1, Ordering::Relaxed);
                tokio::task::spawn_blocking(move || serde_json::to_value(dispatch(req, &wiki)))
                    .await??
            }
            Err(e) => {
                json!({"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":e.to_string()}})
            }
        }
    };
    let bytes = serde_json::to_vec(&reply)?;
    ensure!(bytes.len() as u64 <= MAX_RESPONSE, "reply too large");
    timeout(IO_TIMEOUT, stream.write_all(&bytes)).await??;
    Ok(stop)
}

pub(crate) fn manage(path: &Path, config: Config, action: &str) -> Result<String> {
    let ep = Endpoint::new(path).context("missing home directory")?;
    ep.prepare()?;
    if action == "run" {
        ensure!(
            [
                "AIDEMEMO_SOURCE_ID",
                "AIDEMEMO_ACTOR_ID",
                "AIDEMEMO_SESSION_ID",
                "REX_BLOCK"
            ]
            .iter()
            .all(|key| env::var_os(key).is_none()),
            "use --shared start from client environments"
        );
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(ep.serve(config))?;
        return Ok(String::new());
    }
    let _guard = ep.lock("launch", START_TIMEOUT, false)?;
    if action == "disable" && ep.enabled() {
        fs::remove_file(ep.socket.with_extension("enabled"))?;
    }
    if matches!(action, "disable" | "stop" | "restart") {
        ep.control("stop")?;
        // Wait for draining writes and listener cleanup, even after the socket disappears.
        let _stopped = ep.lock("lock", Duration::from_secs(120), false)?;
    }
    let mut status = match action {
        "enable" | "start" | "restart" => ep.start()?,
        "status" | "stop" | "disable" => ep
            .control("status")?
            .unwrap_or_else(|| json!({"running":false})),
        _ => bail!("expected enable, disable, start, stop, restart or status"),
    };
    if action == "enable" {
        ep.file("enabled")?;
    }
    status["enabled"] = json!(ep.enabled());
    status["socket"] = json!(ep.socket);
    Ok(status.to_string())
}
