//! Terminal protocol helpers for Rex OSC 7501/7577 and shared runtime utilities.
//!
//! All OSC output is best-effort and restricted to interactive TTY stderr
//! unless `AIDEMEMO_NO_OSC` is set or `TERM=dumb`.

use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::io::{IsTerminal, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

const OSC7501_VALID_STATES: &[&str] = &["idle", "working", "done", "blocked", "error", "clear"];
const OSC7501_MAX_ID_BYTES: usize = 64;
const OSC7501_MAX_KIND_BYTES: usize = 32;
const OSC7501_MAX_TITLE_BYTES: usize = 192;
const OSC7501_MAX_MSG_BYTES: usize = 2048;
const OSC7501_MAX_SEQ_BYTES: usize = 4096;

static OSC7577_TOKEN: OnceLock<Option<String>> = OnceLock::new();

fn cached_token() -> Option<&'static str> {
    OSC7577_TOKEN
        .get_or_init(|| env_nonempty("OSC7577_TOKEN"))
        .as_deref()
}

/// Capture `OSC7577_TOKEN` once so child-process scrubbing never affects parent resume frames.
pub fn init() {
    let _ = cached_token();
}

/// Strip `OSC7577_TOKEN` from a child command's environment.
pub fn scrub_command(cmd: &mut Command) {
    cmd.env_remove("OSC7577_TOKEN");
}

pub(crate) fn clean_opt(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

pub(crate) fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name).ok().and_then(|v| clean_opt(Some(&v)))
}

/// Canonicalize a store path consistently across relative filenames and existing/non-existing targets.
pub(crate) fn normalize_store_path(store: &Path) -> PathBuf {
    if let Ok(canon) = std::fs::canonicalize(store) {
        return canon;
    }
    let joined = if store.is_absolute() {
        store.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(store))
            .unwrap_or_else(|_| store.to_path_buf())
    };
    let mut lex = PathBuf::new();
    for comp in joined.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !lex.pop() {
                    lex.push(comp);
                }
            }
            other => lex.push(other),
        }
    }
    if let (Some(parent), Some(name)) = (lex.parent(), lex.file_name())
        && let Ok(canon_parent) = std::fs::canonicalize(parent)
    {
        return canon_parent.join(name);
    }
    lex
}

/// Write `contents` to `path` via temp file + rename so concurrent readers never see half-written JSON.
pub(crate) fn write_atomic(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = path.with_extension(format!("tmp.{}.{nanos}", std::process::id()));
    let res = (|| -> std::io::Result<()> {
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(contents)?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

/// Encode bytes using RFC 4648 standard Base64 with `=` padding.
pub fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let n = ((chunk[0] as u32) << 16)
            | ((chunk.get(1).copied().unwrap_or(0) as u32) << 8)
            | (chunk.get(2).copied().unwrap_or(0) as u32);
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn is_control_char(ch: char) -> bool {
    ('\u{0000}'..='\u{001F}').contains(&ch)
        || ch == '\u{007F}'
        || ('\u{0080}'..='\u{009F}').contains(&ch)
}

#[cfg(unix)]
fn path_bytes(path: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str().as_bytes().to_vec()
}

#[cfg(not(unix))]
fn path_bytes(path: &Path) -> Vec<u8> {
    path.to_string_lossy().into_owned().into_bytes()
}

/// Strip C0/DEL/C1 control chars, collapse whitespace, and truncate safely on UTF-8 boundaries.
pub fn sanitize_osc_text(input: &str, max_bytes: usize) -> String {
    if max_bytes == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(input.len().min(max_bytes));
    let mut last_space = true;
    for ch in input.chars() {
        let c = match ch {
            '\r' | '\n' | '\t' | ' ' => ' ',
            c if is_control_char(c) => continue,
            c => c,
        };
        if c == ' ' && last_space {
            continue;
        }
        last_space = c == ' ';
        if out.len() + c.len_utf8() > max_bytes {
            break;
        }
        out.push(c);
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

fn valid_token(raw: &str, max_len: usize, allow: impl Fn(u8) -> bool) -> Option<&str> {
    let trimmed = raw.trim();
    (!trimmed.is_empty() && trimmed.len() <= max_len && trimmed.bytes().all(allow))
        .then_some(trimmed)
}

/// Format an OSC 7501 program status escape sequence.
pub fn format_osc7501(
    state: &str,
    id: Option<&str>,
    kind: Option<&str>,
    progress: Option<u8>,
    title: Option<&str>,
    msg: Option<&str>,
) -> Option<String> {
    if !OSC7501_VALID_STATES.contains(&state) {
        return None;
    }
    let mut body = format!("state={state}:app=aidememo");
    if let Some(v) = id.and_then(|s| {
        valid_token(s, OSC7501_MAX_ID_BYTES, |b| {
            b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')
        })
    }) {
        let _ = write!(body, ":id={v}");
    }
    if let Some(v) = kind.and_then(|s| {
        valid_token(s, OSC7501_MAX_KIND_BYTES, |b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_')
        })
    }) {
        let _ = write!(body, ":kind={v}");
    }
    if let Some(pct) = progress {
        let _ = write!(body, ":progress={}", pct.min(100));
    }
    if let Some(t) = title
        .map(|s| sanitize_osc_text(s, OSC7501_MAX_TITLE_BYTES))
        .filter(|s| !s.is_empty())
    {
        let _ = write!(body, ":title={}", encode_base64(t.as_bytes()));
    }
    if let Some(m) = msg
        .map(|s| sanitize_osc_text(s, OSC7501_MAX_MSG_BYTES))
        .filter(|s| !s.is_empty())
    {
        let b64 = encode_base64(m.as_bytes());
        if 7 + body.len() + 5 + b64.len() + 2 <= OSC7501_MAX_SEQ_BYTES {
            let _ = write!(body, ":msg={b64}");
        }
    }
    let seq = format!("\x1b]7501;{body}\x1b\\");
    (seq.len() <= OSC7501_MAX_SEQ_BYTES).then_some(seq)
}

fn should_emit_osc() -> bool {
    std::io::stderr().is_terminal()
        && std::env::var_os("AIDEMEMO_NO_OSC").is_none()
        && std::env::var("TERM").ok().as_deref() != Some("dumb")
}

fn write_stderr_osc(seq: &str) {
    let stderr = std::io::stderr();
    let mut handle = stderr.lock();
    let _ = handle.write_all(seq.as_bytes());
    let _ = handle.flush();
}

/// Emit an OSC 7501 program status update to stderr when running on a supported TTY.
pub fn emit_status(
    state: &str,
    id: Option<&str>,
    kind: Option<&str>,
    progress: Option<u8>,
    title: Option<&str>,
    msg: Option<&str>,
) {
    if should_emit_osc()
        && let Some(seq) = format_osc7501(state, id, kind, progress, title, msg)
    {
        write_stderr_osc(&seq);
    }
}

fn sha256_mac_hex(body: &str, token: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(body.as_bytes());
    hasher.update(b":");
    hasher.update(token.as_bytes());
    hasher
        .finalize()
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

/// Format an OSC 7577 program resume sequence signed with SHA-256 MAC.
pub fn format_osc7577_resume(
    pid: u32,
    epoch_secs: u64,
    cwd: Option<&Path>,
    argv: &[String],
    token: &str,
) -> Option<String> {
    let first = argv.first()?;
    if token.is_empty()
        || token.chars().any(is_control_char)
        || first.is_empty()
        || matches!(first.as_str(), "." | "..")
        || ((first.contains('/') || first.contains('\\')) && !Path::new(first).is_absolute())
        || argv.iter().any(|arg| arg.chars().any(is_control_char))
    {
        return None;
    }
    let encoded_args: Vec<String> = argv.iter().map(|a| encode_base64(a.as_bytes())).collect();
    let mut body = format!("pid={pid}:time={epoch_secs}");
    if let Some(dir) = cwd.filter(|d| {
        !d.as_os_str().is_empty()
            && d.is_absolute()
            && !path_bytes(d).iter().any(|&b| b <= 0x1F || b == 0x7F)
    }) {
        let _ = write!(body, ":cwd={}", encode_base64(&path_bytes(dir)));
    }
    let _ = write!(body, ":argv={}", encoded_args.join(","));
    Some(format!(
        "\x1b]7577;{body}:mac={}\x1b\\",
        sha256_mac_hex(&body, token)
    ))
}

/// Format an OSC 7577 program resume clear sequence signed with SHA-256 MAC.
pub fn format_osc7577_clear(pid: u32, epoch_secs: u64, token: &str) -> String {
    let body = format!("pid={pid}:time={epoch_secs}:clear=1");
    format!(
        "\x1b]7577;{body}:mac={}\x1b\\",
        sha256_mac_hex(&body, token)
    )
}

fn current_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Emit an OSC 7577 resume sequence for the current process on a supported TTY.
pub fn emit_resume_current(argv: &[String], cwd: Option<&Path>) {
    if let Some(token) = cached_token().filter(|_| should_emit_osc())
        && let Some(seq) =
            format_osc7577_resume(std::process::id(), current_epoch_secs(), cwd, argv, token)
    {
        write_stderr_osc(&seq);
    }
}

/// Emit an OSC 7577 clear sequence for the current process on a supported TTY.
pub fn emit_resume_clear() {
    if let Some(token) = cached_token().filter(|_| should_emit_osc()) {
        write_stderr_osc(&format_osc7577_clear(
            std::process::id(),
            current_epoch_secs(),
            token,
        ));
    }
}
