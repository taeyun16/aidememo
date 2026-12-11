//! `aidememo auth` — bearer-token UX helpers for the Phase 2 sync surface.
//!
//! Three pieces:
//!   * `generate` — emit a fresh random hex token (default 32 bytes)
//!     so operators don't have to remember `openssl rand -hex 32`.
//!   * `login <URL> --token T | --token-file PATH` — retain the legacy
//!     URL-keyed token used by `sync pull`.
//!   * `login <URL> --profile NAME --project-id ID ...` — persist a named
//!     server identity. Multiple profiles may use the same URL with distinct
//!     bearer tokens, which is required for isolated Codex accounts.
//!   * `logout <URL|PROFILE>` / `list` — manage stored entries.
//!
//! Storage lives at `~/.aidememo/auth.json`; the `aidememo-cli` `sync pull`
//! handler reads via `load_token_for(url)` defined here.

use aidememo_core::AideMemoError;
use bpaf::*;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::cmd::{Command, internal_err};

#[derive(Debug, Clone, Bpaf)]
pub enum AuthSub {
    /// Print a fresh high-entropy bearer token to stdout
    #[bpaf(command("generate"))]
    Generate {
        /// Token byte length before hex-encoding (default 32 → 64 hex chars)
        #[bpaf(long("bytes"), argument("N"))]
        bytes: Option<usize>,
    },
    /// Persist a legacy URL token or a named remote SSOT profile
    #[bpaf(command("login"))]
    Login {
        /// Named credential profile; allows multiple actors to share one server URL
        #[bpaf(long("profile"), argument("NAME"))]
        profile: Option<String>,
        /// Remote SSOT project selected by this named profile
        #[bpaf(long("project-id"), argument("PROJECT_ID"))]
        project_id: Option<String>,
        /// Bearer token literal. Mutually exclusive with --token-file
        #[bpaf(long("token"), argument("TOKEN"))]
        token: Option<String>,
        /// Path to a file holding the token (single line, trimmed)
        #[bpaf(long("token-file"), argument("PATH"))]
        token_file: Option<PathBuf>,
        /// Upstream AideMemo server base URL (e.g. http://team-host:3030)
        #[bpaf(positional("URL"))]
        url: String,
    },
    /// Remove a stored token from ~/.aidememo/auth.json
    #[bpaf(command("logout"))]
    Logout {
        /// Named profile or legacy URL whose stored credential should be removed
        #[bpaf(positional("URL_OR_PROFILE"))]
        target: String,
    },
    /// List the URLs that currently have a stored token (token values redacted)
    #[bpaf(command("list"))]
    List,
}

pub fn auth_command() -> impl Parser<Command> {
    auth_sub()
        .map(Command::Auth)
        .to_options()
        .command("auth")
        .help(
            "Bearer-token UX helpers. Subcommands: \
             `generate` (random token), \
             `login <URL> [--token T | --token-file P]` (store token), \
             `logout <URL>`, `list`.",
        )
}

pub fn run_auth(sub: AuthSub) -> Result<String, AideMemoError> {
    match sub {
        AuthSub::Generate { bytes } => {
            let n = bytes.unwrap_or(32);
            if n == 0 || n > 256 {
                return Err(AideMemoError::InvalidInput(format!(
                    "auth generate --bytes must be in 1..=256, got {n}"
                )));
            }
            generate_token_hex(n)
        }
        AuthSub::Login {
            profile,
            project_id,
            token,
            token_file,
            url,
        } => {
            let resolved = resolve_token_input(token, token_file)?;
            let key = validate_server_url(&url)?;
            let path = auth_file_path()?;
            let mut store = load_auth_file(&path);
            let added_at = aidememo_core::time::current_epoch_ms();
            let message = if let Some(profile) = profile {
                let profile = validate_profile_name(&profile)?;
                let project_id = project_id.ok_or_else(|| {
                    AideMemoError::InvalidInput(
                        "named auth profiles require --project-id".to_owned(),
                    )
                })?;
                let project_id = validate_identity("--project-id", &project_id)?;
                store.profiles.insert(
                    profile.clone(),
                    RemoteAuthProfile {
                        name: profile.clone(),
                        url: key.clone(),
                        project_id,
                        token: resolved,
                        added_at,
                    },
                );
                format!("stored remote profile {profile} for {key}")
            } else {
                if project_id.is_some() {
                    return Err(AideMemoError::InvalidInput(
                        "--project-id requires --profile".to_owned(),
                    ));
                }
                store.remotes.insert(
                    key.clone(),
                    StoredAuth {
                        token: resolved,
                        added_at,
                    },
                );
                format!("stored token for {key}")
            };
            save_auth_file(&path, &store)?;
            Ok(format!("{message} (in {})", path.display()))
        }
        AuthSub::Logout { target } => {
            let key = canonical_url(&target);
            let path = auth_file_path()?;
            let mut store = load_auth_file(&path);
            let removed_profile = store.profiles.remove(target.trim()).is_some();
            let removed_legacy = store.remotes.remove(&key).is_some();
            let removed = removed_profile || removed_legacy;
            if removed {
                save_auth_file(&path, &store)?;
                Ok(format!("removed stored credential for {}", target.trim()))
            } else {
                Ok(format!(
                    "no stored credential for {} — nothing to do",
                    target.trim()
                ))
            }
        }
        AuthSub::List => {
            let path = auth_file_path()?;
            let store = load_auth_file(&path);
            if store.remotes.is_empty() && store.profiles.is_empty() {
                return Ok(format!("no stored tokens (file: {})", path.display()));
            }
            let mut out = format!("stored tokens ({}):\n", path.display());
            for (name, entry) in &store.profiles {
                let prefix: String = entry.token.chars().take(6).collect();
                out.push_str(&format!(
                    "  profile={}  url={}  project={}  token={}…  added_at={}\n",
                    name, entry.url, entry.project_id, prefix, entry.added_at
                ));
            }
            for (url, entry) in &store.remotes {
                let prefix: String = entry.token.chars().take(6).collect();
                out.push_str(&format!(
                    "  {}  token={}…  added_at={}\n",
                    url, prefix, entry.added_at
                ));
            }
            Ok(out)
        }
    }
}

/// Read `~/.aidememo/auth.json` and return the token associated with `url`,
/// if any. Used by `handle_sync_pull` as the last step in the
/// resolution chain.
pub fn load_token_for(url: &str) -> Option<String> {
    let path = auth_file_path().ok()?;
    let store = load_auth_file(&path);
    store
        .remotes
        .get(&canonical_url(url))
        .map(|e| e.token.clone())
}

// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
struct AuthFile {
    /// Keyed by canonical URL (trailing slash stripped).
    remotes: BTreeMap<String, StoredAuth>,
    /// Named actor credentials; several entries may share one URL.
    #[serde(default)]
    profiles: BTreeMap<String, RemoteAuthProfile>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct StoredAuth {
    token: String,
    added_at: u64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct RemoteAuthProfile {
    name: String,
    url: String,
    project_id: String,
    token: String,
    added_at: u64,
}

fn auth_file_path() -> Result<PathBuf, AideMemoError> {
    let home = std::env::var("HOME").map_err(|_| {
        AideMemoError::InvalidInput(
            "HOME env var not set — can't resolve ~/.aidememo/auth.json".into(),
        )
    })?;
    let dir = PathBuf::from(home).join(".aidememo");
    if !dir.exists() {
        std::fs::create_dir_all(&dir)
            .map_err(|e| internal_err(&format!("create {}", dir.display()), e))?;
    }
    Ok(dir.join("auth.json"))
}

fn canonical_url(url: &str) -> String {
    url.trim_end_matches('/').to_string()
}

fn validate_server_url(url: &str) -> Result<String, AideMemoError> {
    let url = canonical_url(url.trim());
    if url.is_empty()
        || url.chars().any(char::is_whitespace)
        || !(url.starts_with("http://") || url.starts_with("https://"))
    {
        return Err(AideMemoError::InvalidInput(
            "remote URL must be an absolute http:// or https:// URL without whitespace".to_owned(),
        ));
    }
    Ok(url)
}

fn validate_profile_name(value: &str) -> Result<String, AideMemoError> {
    let value = value.trim();
    if value.is_empty()
        || value.len() > 64
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return Err(AideMemoError::InvalidInput(
            "profile name must contain 1 to 64 ASCII letters, digits, '-', '_', or '.'".to_owned(),
        ));
    }
    Ok(value.to_owned())
}

fn validate_identity(flag: &str, value: &str) -> Result<String, AideMemoError> {
    let value = value.trim();
    if value.is_empty()
        || value.len() > 128
        || !value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':' | b'@')
        })
    {
        return Err(AideMemoError::InvalidInput(format!(
            "{flag} contains an invalid server identity"
        )));
    }
    Ok(value.to_owned())
}

fn load_auth_file(path: &Path) -> AuthFile {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_auth_file(path: &Path, store: &AuthFile) -> Result<(), AideMemoError> {
    let bytes = serde_json::to_vec_pretty(store).map_err(|e| AideMemoError::Serialize {
        context: "auth.json".into(),
        source: e,
    })?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes)
        .map_err(|e| internal_err(&format!("write {}", tmp.display()), e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, path).map_err(|e| internal_err("rename auth.json", e))?;
    Ok(())
}

fn resolve_token_input(
    token: Option<String>,
    token_file: Option<PathBuf>,
) -> Result<String, AideMemoError> {
    match (token, token_file) {
        (Some(_), Some(_)) => Err(AideMemoError::InvalidInput(
            "pass --token OR --token-file, not both".into(),
        )),
        (Some(t), None) => {
            let trimmed = t.trim().to_string();
            if trimmed.is_empty() {
                return Err(AideMemoError::InvalidInput("--token is empty".into()));
            }
            Ok(trimmed)
        }
        (None, Some(p)) => read_token_file(&p),
        (None, None) => Err(AideMemoError::InvalidInput(
            "aidememo auth login requires --token or --token-file".into(),
        )),
    }
}

/// Read and validate an authentication token file.
/// Trims trailing newlines and rejects empty files.
pub(crate) fn read_token_file(path: &Path) -> Result<String, AideMemoError> {
    let raw = std::fs::read_to_string(path).map_err(|e| {
        AideMemoError::InvalidInput(format!(
            "failed to read auth token file {}: {e}",
            path.display()
        ))
    })?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AideMemoError::InvalidInput(format!(
            "auth token file {} is empty after trimming whitespace",
            path.display()
        )));
    }
    Ok(trimmed.to_string())
}

fn generate_token_hex(byte_len: usize) -> Result<String, AideMemoError> {
    use std::io::Read;
    let mut buf = vec![0u8; byte_len];
    let mut f =
        std::fs::File::open("/dev/urandom").map_err(|e| internal_err("open /dev/urandom", e))?;
    f.read_exact(&mut buf)
        .map_err(|e| internal_err("read /dev/urandom", e))?;
    let mut hex = String::with_capacity(byte_len * 2);
    for b in &buf {
        use std::fmt::Write;
        let _ = write!(hex, "{:02x}", b);
    }
    Ok(hex)
}
