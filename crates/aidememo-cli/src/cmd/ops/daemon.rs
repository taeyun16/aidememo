//! `aidememo daemon` — manage long-lived `aidememo mcp-serve` background processes.

use aidememo_core::AideMemoError;
use bpaf::*;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::{Child, Command as ProcCommand, Stdio};
use std::time::{Duration, Instant};

use crate::cmd::{Command, internal_err};
use crate::rex_tty::{normalize_store_path, scrub_command, write_atomic};

const START_HEALTH_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Bpaf)]
pub enum DaemonSub {
    /// Spawn `aidememo mcp-serve` in the background
    #[bpaf(command("start"))]
    Start {
        /// Port for the background mcp-serve (default: auto-pick)
        #[bpaf(long("port"), argument("PORT"))]
        port: Option<u16>,
        /// Store path the daemon should serve (defaults to resolved CLI store)
        #[bpaf(long("store"), argument("PATH"))]
        store: Option<PathBuf>,
    },
    /// Stop the background daemon
    #[bpaf(command("stop"))]
    Stop,
    /// Show registered daemon info + health
    #[bpaf(command("status"))]
    Status,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonRegistry {
    pub port: u16,
    pub pid: u32,
    pub store: PathBuf,
    #[serde(default)]
    pub backend: Option<String>,
    pub started_at: u64, // epoch ms
}

pub fn daemon_command() -> impl Parser<Command> {
    daemon_sub()
        .map(Command::Daemon)
        .to_options()
        .command("daemon")
        .help("Manage a long-lived background mcp-serve")
}

// === Registry I/O ===

fn aidememo_dir() -> Result<PathBuf, AideMemoError> {
    dirs::home_dir()
        .map(|h| h.join(".aidememo"))
        .ok_or_else(|| AideMemoError::Internal("no home directory".into()))
}

fn store_hash16(store: &Path) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write as _;
    let digest = Sha256::digest(normalize_store_path(store).to_string_lossy().as_bytes());
    let mut hex = String::with_capacity(16);
    for byte in &digest[..8] {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn legacy_registry_path_in(base_dir: &Path) -> PathBuf {
    base_dir.join("daemon.json")
}
fn store_registry_path_in(base_dir: &Path, store: &Path) -> PathBuf {
    base_dir
        .join("daemons")
        .join(format!("{}.json", store_hash16(store)))
}
fn store_log_path_in(base_dir: &Path, store: &Path) -> PathBuf {
    base_dir
        .join("daemons")
        .join(format!("daemon-{}.log", store_hash16(store)))
}
fn read_registry_file(path: &Path) -> Option<DaemonRegistry> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn per_store_json_paths(base_dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(base_dir.join("daemons")) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "json"))
        .collect();
    paths.sort();
    paths
}

fn load_registry_for_store_in(base_dir: &Path, store: &Path) -> Option<DaemonRegistry> {
    let per_store = store_registry_path_in(base_dir, store);
    if per_store.exists() {
        return read_registry_file(&per_store);
    }
    let reg = read_registry_file(&legacy_registry_path_in(base_dir))?;
    (normalize_store_path(&reg.store) == normalize_store_path(store)).then_some(reg)
}

fn save_registry_in(base_dir: &Path, reg: &DaemonRegistry) -> Result<(), AideMemoError> {
    let text =
        serde_json::to_string_pretty(reg).map_err(|e| internal_err("serialize registry", e))?;
    write_atomic(
        &store_registry_path_in(base_dir, &reg.store),
        text.as_bytes(),
    )
    .map_err(|e| internal_err("write registry", e))?;
    // Mirror to ~/.aidememo/daemon.json for legacy single-daemon callers.
    write_atomic(&legacy_registry_path_in(base_dir), text.as_bytes())
        .map_err(|e| internal_err("write legacy registry", e))
}

fn remove_file_if_exists(path: &Path) -> Result<(), AideMemoError> {
    if path.exists() {
        std::fs::remove_file(path)
            .map_err(|e| internal_err(&format!("remove {}", path.display()), e))?;
    }
    Ok(())
}

fn delete_registry_for_store_in(base_dir: &Path, store: &Path) -> Result<(), AideMemoError> {
    remove_file_if_exists(&store_registry_path_in(base_dir, store))?;
    let legacy = legacy_registry_path_in(base_dir);
    if legacy.exists()
        && read_registry_file(&legacy)
            .is_none_or(|r| normalize_store_path(&r.store) == normalize_store_path(store))
    {
        remove_file_if_exists(&legacy)?;
    }
    Ok(())
}

fn load_stop_target_in(base_dir: &Path, store: &Path) -> Option<(DaemonRegistry, bool)> {
    read_registry_file(&store_registry_path_in(base_dir, store))
        .map(|reg| (reg, false))
        .or_else(|| read_registry_file(&legacy_registry_path_in(base_dir)).map(|r| (r, true)))
}

// === Health probe & discovery ===

fn probe_health(port: u16) -> bool {
    ureq::get(&format!("http://127.0.0.1:{port}/health"))
        .timeout(Duration::from_millis(500))
        .call()
        .is_ok_and(|r| r.status() == 200)
}

/// Return a daemon URL the CLI should dispatch through, or None if unavailable.
pub fn registered_endpoint(want_store: &Path, want_backend: &str) -> Option<String> {
    if std::env::var("AIDEMEMO_NO_DAEMON").is_ok() {
        return None;
    }
    daemon_for_hint(want_store, want_backend).map(|reg| format!("http://127.0.0.1:{}", reg.port))
}

/// Discovery info used by error-hint code on the failure path (ignores `AIDEMEMO_NO_DAEMON`).
pub fn daemon_for_hint(want_store: &Path, want_backend: &str) -> Option<DaemonRegistry> {
    let reg = load_registry_for_store_in(&aidememo_dir().ok()?, want_store)?;
    (registry_matches_request(&reg, want_store, want_backend) && probe_health(reg.port))
        .then_some(reg)
}

/// Three-way classification for error-hint code.
pub enum RegistryState {
    Healthy(DaemonRegistry),
    StaleRegistry,
    None,
}

pub fn registry_state(want_store: &Path, want_backend: &str) -> RegistryState {
    let Ok(base_dir) = aidememo_dir() else {
        return RegistryState::None;
    };
    registry_state_in(&base_dir, want_store, want_backend, probe_health)
}

fn registry_state_in<F: Fn(u16) -> bool>(
    base_dir: &Path,
    want_store: &Path,
    want_backend: &str,
    health_check: F,
) -> RegistryState {
    let check = |reg: DaemonRegistry| {
        if registry_matches_request(&reg, want_store, want_backend) && health_check(reg.port) {
            RegistryState::Healthy(reg)
        } else {
            RegistryState::StaleRegistry
        }
    };
    let per_store = store_registry_path_in(base_dir, want_store);
    if per_store.exists() {
        return read_registry_file(&per_store).map_or(RegistryState::StaleRegistry, check);
    }
    let legacy = legacy_registry_path_in(base_dir);
    if !legacy.exists() {
        return RegistryState::None;
    }
    match read_registry_file(&legacy) {
        Some(reg) if normalize_store_path(&reg.store) == normalize_store_path(want_store) => {
            check(reg)
        }
        _ if per_store_json_paths(base_dir).is_empty() => RegistryState::StaleRegistry,
        _ => RegistryState::None,
    }
}

fn registry_matches_request(reg: &DaemonRegistry, want_store: &Path, want_backend: &str) -> bool {
    normalize_store_path(&reg.store) == normalize_store_path(want_store)
        && reg
            .backend
            .as_deref()
            .is_some_and(|b| canonical_backend(b) == canonical_backend(want_backend))
}

fn canonical_backend(backend: &str) -> String {
    match backend.trim().to_ascii_lowercase().as_str() {
        "" | "sqlite" | "libsqlite" => "sqlite".to_string(),
        other => other.to_string(),
    }
}

// === Subcommand handlers ===

fn pick_free_port() -> Option<u16> {
    std::net::TcpListener::bind("127.0.0.1:0")
        .ok()
        .and_then(|l| l.local_addr().ok())
        .map(|a| a.port())
}

pub fn run_daemon(
    sub: DaemonSub,
    store_path: PathBuf,
    store_backend: String,
) -> Result<String, AideMemoError> {
    match sub {
        DaemonSub::Start { port, store } => {
            start_daemon(port, store.unwrap_or(store_path), store_backend)
        }
        DaemonSub::Stop => stop_daemon(&store_path),
        DaemonSub::Status => Ok(status_daemon_in(
            &aidememo_dir()?,
            &store_path,
            &store_backend,
            probe_health,
        )),
    }
}

fn spawn_mcp_serve(
    base_dir: &Path,
    store: &Path,
    store_backend: &str,
    port: u16,
) -> Result<(Child, PathBuf), AideMemoError> {
    let exe = std::env::current_exe().map_err(|e| internal_err("current_exe", e))?;
    let log_path = store_log_path_in(base_dir, store);
    if let Some(parent) = log_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| internal_err(&format!("create {}", parent.display()), e))?;
    }
    let log = std::fs::File::create(&log_path)
        .map_err(|e| internal_err(&format!("create {}", log_path.display()), e))?;
    let log_err = log.try_clone().map_err(|e| internal_err("dup log fd", e))?;
    let mut cmd = ProcCommand::new(&exe);
    cmd.args(["--backend", store_backend, "mcp-serve", "--port"])
        .arg(port.to_string())
        .arg(store)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err));
    scrub_command(&mut cmd);
    let child = cmd
        .spawn()
        .map_err(|e| internal_err("spawn mcp-serve", e))?;
    Ok((child, log_path))
}

fn start_daemon(
    port: Option<u16>,
    store: PathBuf,
    store_backend: String,
) -> Result<String, AideMemoError> {
    let base_dir = aidememo_dir()?;
    let store = normalize_store_path(&store);
    let daemon_backend = canonical_backend(&store_backend);
    if let Some(reg) = load_registry_for_store_in(&base_dir, &store) {
        if registry_matches_request(&reg, &store, &daemon_backend) && probe_health(reg.port) {
            return Ok(format!(
                "aidememo daemon already running (pid={}, port={}, store={}, backend={})",
                reg.pid,
                reg.port,
                reg.store.display(),
                reg.backend.as_deref().unwrap_or("unknown"),
            ));
        }
        let _ = delete_registry_for_store_in(&base_dir, &store);
    }
    let port = port
        .or_else(pick_free_port)
        .ok_or_else(|| AideMemoError::Internal("no free port available".into()))?;
    let (mut child, log_path) = spawn_mcp_serve(&base_dir, &store, &store_backend, port)?;
    let pid = child.id();

    let deadline = Instant::now() + START_HEALTH_TIMEOUT;
    while Instant::now() < deadline {
        if probe_health(port) {
            let reg = DaemonRegistry {
                port,
                pid,
                store: store.clone(),
                backend: Some(daemon_backend.clone()),
                started_at: aidememo_core::time::current_epoch_ms(),
            };
            save_registry_in(&base_dir, &reg)?;
            return Ok(format!(
                "aidememo daemon started (pid={pid}, port={port}, store={}, backend={daemon_backend}, log={})",
                store.display(),
                log_path.display()
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = child.kill();
    let _ = child.wait();
    Err(AideMemoError::Internal(format!(
        "daemon spawned (pid={pid}) but /health didn't respond within {}s — see {}",
        START_HEALTH_TIMEOUT.as_secs(),
        log_path.display()
    )))
}

fn stop_daemon(store_path: &Path) -> Result<String, AideMemoError> {
    let base_dir = aidememo_dir()?;
    let (reg, from_legacy) = load_stop_target_in(&base_dir, store_path)
        .ok_or_else(|| AideMemoError::Internal("no daemon registry — nothing to stop".into()))?;

    #[cfg(unix)]
    {
        let pid = reg.pid as i32;
        // SAFETY: libc::kill sends SIGTERM to the PID we recorded in the registry.
        if unsafe { libc::kill(pid, libc::SIGTERM) } != 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() != Some(libc::ESRCH) {
                return Err(AideMemoError::Internal(format!(
                    "kill({pid}, SIGTERM): {err}"
                )));
            }
        }
    }
    #[cfg(not(unix))]
    return Err(AideMemoError::Internal(
        "aidememo daemon stop is only implemented on Unix (PR welcome)".into(),
    ));

    if from_legacy {
        let _ = remove_file_if_exists(&legacy_registry_path_in(&base_dir));
        let _ = delete_registry_for_store_in(&base_dir, &reg.store);
    } else {
        delete_registry_for_store_in(&base_dir, store_path)?;
    }
    Ok(format!("aidememo daemon stopped (pid was {})", reg.pid))
}

fn status_daemon_in<F: Fn(u16) -> bool>(
    base_dir: &Path,
    cli_store: &Path,
    cli_backend: &str,
    health_check: F,
) -> String {
    let norm_cli = normalize_store_path(cli_store);
    let primary = load_registry_for_store_in(base_dir, cli_store).or_else(|| {
        per_store_json_paths(base_dir)
            .is_empty()
            .then(|| read_registry_file(&legacy_registry_path_in(base_dir)))
            .flatten()
    });
    let other_healthy: Vec<DaemonRegistry> = per_store_json_paths(base_dir)
        .into_iter()
        .filter_map(|p| read_registry_file(&p))
        .filter(|reg| {
            let is_primary = primary.as_ref().is_some_and(|p| {
                normalize_store_path(&p.store) == normalize_store_path(&reg.store)
            });
            !is_primary && health_check(reg.port)
        })
        .collect();

    let mut out = match primary {
        None => format!(
            "aidememo daemon: not running for store {} (no registry at {} or ~/.aidememo/daemon.json)",
            norm_cli.display(),
            store_registry_path_in(base_dir, cli_store).display()
        ),
        Some(reg) => {
            let match_str = if registry_matches_request(&reg, cli_store, cli_backend) {
                "matches CLI store/backend"
            } else if normalize_store_path(&reg.store) == norm_cli {
                "same store but DIFFERENT/unknown backend (CLI will not auto-discover)"
            } else {
                "DIFFERENT from CLI store/backend (CLI will not auto-discover)"
            };
            format!(
                "aidememo daemon: pid={}, port={}, store={}, backend={}\nhealth: {}\nstore match: {}",
                reg.pid,
                reg.port,
                reg.store.display(),
                reg.backend.as_deref().unwrap_or("unknown"),
                if health_check(reg.port) {
                    "OK (responding)"
                } else {
                    "STALE (no /health)"
                },
                match_str,
            )
        }
    };
    if !other_healthy.is_empty() {
        out.push_str("\nother healthy daemons:");
        for r in other_healthy {
            out.push_str(&format!(
                "\n  pid={}, port={}, store={}, backend={}",
                r.pid,
                r.port,
                r.store.display(),
                r.backend.as_deref().unwrap_or("unknown"),
            ));
        }
    }
    out
}
