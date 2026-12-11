//! Cross-host worker-lane support: git patch capture/apply and HTTP `/mcp` ledger client.

use super::ResolvedWorkerConfig;
use crate::cmd::auth;
use crate::cmd::handoff::{HandoffAssignment, HandoffStatus};
use crate::rex_tty::{clean_opt, env_nonempty, scrub_command};
use aidememo_core::types::FactType;
use aidememo_core::{AideMemoError, Config};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

pub const MAX_PATCH_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone)]
pub(crate) struct RemoteLedgerClient {
    base_url: String,
    token: Option<String>,
}

impl RemoteLedgerClient {
    pub(crate) fn from_config(
        primary_url: Option<&str>,
        token_file: Option<&Path>,
        config: &Config,
    ) -> Result<Option<Self>, AideMemoError> {
        if let Some(url) = clean_opt(primary_url) {
            let trimmed = url.trim_end_matches('/').to_string();
            let token = match token_file {
                Some(path) => Some(read_token_tilde(path)?),
                None => env_nonempty("AIDEMEMO_MCP_AUTH_TOKEN")
                    .or_else(|| auth::load_token_for(&trimmed)),
            };
            return Ok(Some(Self {
                base_url: trimmed,
                token,
            }));
        }
        if let Some(url) = crate::cmd::rex::active_primary_endpoint(config) {
            let token = match token_file {
                Some(path) => Some(read_token_tilde(path)?),
                None => {
                    env_nonempty("AIDEMEMO_MCP_AUTH_TOKEN").or_else(|| auth::load_token_for(&url))
                }
            };
            return Ok(Some(Self {
                base_url: url,
                token,
            }));
        }
        Ok(None)
    }

    pub(crate) fn next_pending_handoff_id(
        &self,
        actor_id: &str,
        source_id: Option<&str>,
    ) -> Result<String, AideMemoError> {
        let mut args = serde_json::json!({
            "action": "list",
            "actor_id": actor_id,
            "include_completed": false,
            "limit": 1000,
        });
        if let Some(src) = clean_opt(source_id) {
            args["source_id"] = serde_json::Value::String(src);
        }
        let text = self.call_tool("aidememo_handoff_inbox", args)?;
        let val: serde_json::Value = serde_json::from_str(&text)
            .map_err(|e| AideMemoError::Internal(format!("parse remote inbox JSON: {e}")))?;
        let mut pending: Vec<HandoffAssignment> = serde_json::from_value(
            val.get("assignments")
                .cloned()
                .unwrap_or_else(|| serde_json::Value::Array(Vec::new())),
        )
        .map_err(|e| AideMemoError::Internal(format!("parse remote inbox assignments: {e}")))?;
        pending.retain(|row| row.status == HandoffStatus::Pending);
        if pending.is_empty() {
            return Err(AideMemoError::InvalidInput(format!(
                "no pending handoff for actor {actor_id:?} on Primary"
            )));
        }
        pending.sort_by_key(|row| row.created_at);
        Ok(pending[0].handoff_id.clone())
    }

    pub(crate) fn accept(
        &self,
        handoff_id: &str,
        actor_id: &str,
        claim_id: &str,
    ) -> Result<(HandoffAssignment, String), AideMemoError> {
        let text = self.call_tool(
            "aidememo_handoff_inbox",
            serde_json::json!({
                "action": "accept",
                "handoff_id": handoff_id,
                "actor_id": actor_id,
                "claim_id": claim_id,
            }),
        )?;
        let val: serde_json::Value = serde_json::from_str(&text)
            .map_err(|e| AideMemoError::Internal(format!("parse remote accept JSON: {e}")))?;
        let assignment: HandoffAssignment =
            serde_json::from_value(val.get("assignment").cloned().ok_or_else(|| {
                AideMemoError::Internal("remote accept missing assignment".into())
            })?)
            .map_err(|e| AideMemoError::Internal(format!("parse remote assignment: {e}")))?;
        let body = val
            .get("content")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        Ok((assignment, body))
    }

    pub(crate) fn heartbeat(&self, handoff_id: &str, actor_id: &str) -> Result<(), AideMemoError> {
        self.call_tool(
            "aidememo_handoff_inbox",
            serde_json::json!({
                "action": "heartbeat",
                "handoff_id": handoff_id,
                "actor_id": actor_id,
            }),
        )?;
        Ok(())
    }

    pub(crate) fn record_worker_fact(
        &self,
        session_id: &str,
        source_id: Option<&str>,
        resolved: &ResolvedWorkerConfig,
        handoff_id: &str,
        fact_type: FactType,
        content: String,
    ) -> Result<String, AideMemoError> {
        let mut args = serde_json::json!({
            "content": content,
            "fact_type": fact_type.to_string(),
            "entities": [
                session_id,
                "ExternalWorker",
                format!("ExternalWorker:{}", resolved.agent),
            ],
            "tags": ["worker-lane", resolved.agent, handoff_id],
            "actor_id": resolved.actor_id,
            "source_confidence": 1.0,
        });
        if let Some(src) = clean_opt(source_id) {
            args["source_id"] = serde_json::Value::String(src);
        }
        let text = self.call_tool("aidememo_fact_add", args)?;
        let val: serde_json::Value = serde_json::from_str(&text)
            .map_err(|e| AideMemoError::Internal(format!("parse remote fact_add JSON: {e}")))?;
        val.get("id")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .ok_or_else(|| AideMemoError::Internal("remote fact_add returned no id".into()))
    }

    pub(crate) fn return_result(
        &self,
        handoff_id: &str,
        actor_id: &str,
        result_fact_id: &str,
        outcome: &str,
    ) -> Result<HandoffAssignment, AideMemoError> {
        let text = self.call_tool(
            "aidememo_handoff_inbox",
            serde_json::json!({
                "action": "return",
                "handoff_id": handoff_id,
                "actor_id": actor_id,
                "result_fact_id": result_fact_id,
                "outcome": outcome,
            }),
        )?;
        let val: serde_json::Value = serde_json::from_str(&text)
            .map_err(|e| AideMemoError::Internal(format!("parse remote return JSON: {e}")))?;
        serde_json::from_value(
            val.get("assignment").cloned().ok_or_else(|| {
                AideMemoError::Internal("remote return missing assignment".into())
            })?,
        )
        .map_err(|e| AideMemoError::Internal(format!("parse remote return assignment: {e}")))
    }

    fn call_tool(&self, tool: &str, arguments: serde_json::Value) -> Result<String, AideMemoError> {
        let url = format!("{}/mcp", self.base_url);
        let body = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": tool, "arguments": arguments }
        });
        let mut req = ureq::post(&url)
            .timeout(std::time::Duration::from_secs(15))
            .set("Content-Type", "application/json");
        if let Some(ref tok) = self.token {
            req = req.set("Authorization", &format!("Bearer {tok}"));
        }
        let resp: serde_json::Value = req
            .send_json(body)
            .map_err(|e| AideMemoError::Internal(format!("remote POST {url} failed: {e}")))?
            .into_json()
            .map_err(|e| AideMemoError::Internal(format!("remote {tool} parse failed: {e}")))?;
        if let Some(err) = resp.get("error") {
            return Err(AideMemoError::Internal(format!(
                "remote {tool} error: {err}"
            )));
        }
        let result = resp.get("result");
        let is_err = result
            .and_then(|r| r.get("isError"))
            .and_then(|v| v.as_bool())
            == Some(true);
        let text = resp
            .pointer("/result/content/0/text")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                AideMemoError::Internal(format!("unexpected remote {tool} response: {resp}"))
            })?;
        if is_err {
            return Err(AideMemoError::InvalidInput(text.to_string()));
        }
        Ok(text.to_string())
    }
}

pub(crate) fn capture_git_patch(
    workspace: &Path,
) -> Result<(String, Option<String>), AideMemoError> {
    let mut rev_cmd = Command::new("git");
    scrub_command(&mut rev_cmd);
    let rev_out = rev_cmd
        .args(["-C"])
        .arg(workspace)
        .args(["rev-parse", "HEAD"])
        .output()
        .map_err(|e| AideMemoError::Internal(format!("run git rev-parse HEAD: {e}")))?;
    if !rev_out.status.success() {
        return Err(AideMemoError::InvalidInput(format!(
            "--with-patch failed: {} is not a git repository with HEAD",
            workspace.display()
        )));
    }
    let base_commit = String::from_utf8_lossy(&rev_out.stdout).trim().to_string();

    let mut diff_cmd = Command::new("git");
    scrub_command(&mut diff_cmd);
    let diff_out = diff_cmd
        .args(["-C"])
        .arg(workspace)
        .args(["diff", "HEAD", "--no-ext-diff", "--no-color"])
        .output()
        .map_err(|e| AideMemoError::Internal(format!("run git diff HEAD: {e}")))?;
    if !diff_out.status.success() {
        return Err(AideMemoError::Internal("git diff HEAD failed".into()));
    }
    if diff_out.stdout.is_empty() {
        return Ok((base_commit, None));
    }
    if diff_out.stdout.len() > MAX_PATCH_BYTES {
        return Err(AideMemoError::InvalidInput(format!(
            "uncommitted git diff is {} bytes (exceeds {MAX_PATCH_BYTES}-byte handoff patch limit); commit/push first",
            diff_out.stdout.len()
        )));
    }
    let patch = String::from_utf8_lossy(&diff_out.stdout).into_owned();
    Ok((base_commit, Some(patch)))
}

pub(super) fn apply_or_stage_patch(
    workspace: &Path,
    temp_dir: &Path,
    patch: &str,
) -> Result<String, AideMemoError> {
    if run_git_apply(workspace, &["apply", "--check", "-"], patch)?
        && run_git_apply(workspace, &["apply", "-"], patch)?
    {
        return Ok("Handoff git_patch applied cleanly to worker workspace.".to_string());
    }
    let staged = temp_dir.join("handoff.patch");
    std::fs::write(&staged, patch)
        .map_err(|e| AideMemoError::Internal(format!("stage handoff.patch: {e}")))?;
    Ok(format!(
        "Handoff git_patch did not apply cleanly (conflicts or already applied); staged at {}",
        staged.display()
    ))
}

fn run_git_apply(workspace: &Path, args: &[&str], patch: &str) -> Result<bool, AideMemoError> {
    let mut cmd = Command::new("git");
    scrub_command(&mut cmd);
    cmd.arg("-C")
        .arg(workspace)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = cmd
        .spawn()
        .map_err(|e| AideMemoError::Internal(format!("spawn git apply: {e}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(patch.as_bytes());
    }
    let status = child
        .wait()
        .map_err(|e| AideMemoError::Internal(format!("wait git apply: {e}")))?;
    Ok(status.success())
}

fn read_token_tilde(path: &Path) -> Result<String, AideMemoError> {
    let resolved = crate::cmd::expand_home(&path.display().to_string());
    auth::read_token_file(&resolved)
}
