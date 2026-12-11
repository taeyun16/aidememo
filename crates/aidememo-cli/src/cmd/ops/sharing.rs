//! Shared-store ergonomics report used by both `doctor` and MCP `aidememo_doctor`.

use std::path::Path;

use crate::cmd::daemon::{self, RegistryState};

pub(crate) const SERVERLESS_RECOMMENDED_WRITERS: u8 = 4;
pub(crate) const HIGH_CONCURRENCY_WRITERS: u8 = 8;
pub(crate) const RECOMMENDED_LOCK_RETRY_MS: u64 = 5_000;

#[derive(Debug, serde::Serialize)]
pub(crate) struct SharingReport {
    pub lock_retry_ms: u64,
    pub serverless_recommended_writers: u8,
    pub high_concurrency_writers: u8,
    pub daemon: DaemonStatus,
    pub recommended_mode: &'static str,
    pub hints: Vec<SharingHint>,
}

#[derive(Debug, serde::Serialize)]
pub(crate) struct DaemonStatus {
    pub state: &'static str,
    pub port: Option<u16>,
    pub pid: Option<u32>,
    pub store: Option<String>,
    pub backend: Option<String>,
}

#[derive(Debug, serde::Serialize)]
pub(crate) struct SharingHint {
    pub code: &'static str,
    pub severity: &'static str,
    pub message: String,
    pub action: String,
}

pub(crate) fn collect_sharing_status(
    store_path: &Path,
    backend: &str,
    lock_retry_ms: u64,
) -> SharingReport {
    let daemon = match daemon::registry_state(store_path, backend) {
        RegistryState::Healthy(reg) => DaemonStatus {
            state: "healthy",
            port: Some(reg.port),
            pid: Some(reg.pid),
            store: Some(reg.store.display().to_string()),
            backend: reg.backend.clone(),
        },
        RegistryState::StaleRegistry => DaemonStatus {
            state: "stale_registry",
            port: None,
            pid: None,
            store: None,
            backend: None,
        },
        RegistryState::None => DaemonStatus {
            state: "none",
            port: None,
            pid: None,
            store: None,
            backend: None,
        },
    };

    let mut hints = Vec::new();
    if lock_retry_ms == 0 && daemon.state != "healthy" {
        hints.push(SharingHint {
            code: "sharing_retry_disabled",
            severity: "info",
            message: format!(
                "serverless shared writes fail fast without lock retry; measured smooth path uses {RECOMMENDED_LOCK_RETRY_MS} ms"
            ),
            action: format!("aidememo config set store.lock_retry_ms {RECOMMENDED_LOCK_RETRY_MS}"),
        });
    }
    if daemon.state == "stale_registry" {
        hints.push(SharingHint {
            code: "sharing_stale_daemon_registry",
            severity: "warn",
            message: "daemon registry exists but the daemon is not healthy for this store/backend"
                .to_string(),
            action: "aidememo daemon status".to_string(),
        });
    }
    if daemon.state != "healthy" {
        hints.push(SharingHint {
            code: "sharing_daemon_for_high_concurrency",
            severity: "info",
            message: format!(
                "use a shared daemon when more than {SERVERLESS_RECOMMENDED_WRITERS} agents write to the same store concurrently"
            ),
            action: "aidememo daemon start".to_string(),
        });
    }
    if let Some(hint) = backend_path_hint(store_path, backend) {
        hints.push(hint);
    }

    let recommended_mode = if daemon.state == "healthy" {
        "daemon"
    } else if lock_retry_ms >= RECOMMENDED_LOCK_RETRY_MS {
        "serverless_retry"
    } else {
        "serverless_fail_fast"
    };

    SharingReport {
        lock_retry_ms,
        serverless_recommended_writers: SERVERLESS_RECOMMENDED_WRITERS,
        high_concurrency_writers: HIGH_CONCURRENCY_WRITERS,
        daemon,
        recommended_mode,
        hints,
    }
}

pub(crate) fn backend_path_hint(store_path: &Path, backend: &str) -> Option<SharingHint> {
    let ext = store_path
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)?;
    let backend = backend.to_ascii_lowercase();
    if !matches!(backend.as_str(), "sqlite" | "libsqlite")
        || matches!(ext.as_str(), "sqlite" | "sqlite3" | "db")
    {
        return None;
    }

    Some(SharingHint {
        code: "storage_backend_path_extension_mismatch",
        severity: "warn",
        message: format!(
            "store.backend is {backend} but store path ends with .{ext}; this works, but makes the persistence layer ambiguous"
        ),
        action: "rename or export/import the store to a .sqlite path for SQLite stores, then run `aidememo config set store.path ./_meta/wiki.sqlite`".to_string(),
    })
}
