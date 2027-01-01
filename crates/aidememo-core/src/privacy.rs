//! Optional write-time privacy filtering.
//!
//! The default path is disabled and does not call a model. When configured,
//! this module calls a local OpenAI Privacy Filter-compatible sidecar before a
//! fact is persisted, then applies AideMemo's policy locally.

use crate::config::PrivacyConfig;
use crate::error::{AideMemoError, Result};
use serde::Deserialize;
use std::collections::BTreeMap;

#[cfg(feature = "semantic")]
#[derive(Debug, Clone, Deserialize)]
struct SidecarResponse {
    #[serde(default)]
    detected_spans: Vec<DetectedSpan>,
    #[serde(default)]
    spans: Vec<DetectedSpan>,
    #[serde(default, rename = "redacted_text")]
    _redacted_text: Option<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct DetectedSpan {
    pub label: String,
    pub start: usize,
    pub end: usize,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub placeholder: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrivacyAction {
    Unchanged,
    Reported,
    Redacted,
    Blocked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrivacyFilterResult {
    pub content: String,
    pub action: PrivacyAction,
    pub span_count: usize,
    pub by_label: BTreeMap<String, usize>,
}

impl PrivacyFilterResult {
    fn unchanged(content: String) -> Self {
        Self {
            content,
            action: PrivacyAction::Unchanged,
            span_count: 0,
            by_label: BTreeMap::new(),
        }
    }
}

pub fn screen_text(content: &str, config: &PrivacyConfig) -> Result<PrivacyFilterResult> {
    config.screen_text(content)
}

pub fn screen_fact_content(content: String, config: &PrivacyConfig) -> Result<String> {
    if !config.enabled() {
        return Ok(content);
    }
    Ok(config.screen_text(&content)?.content)
}

impl PrivacyConfig {
    fn screen_text(&self, content: &str) -> Result<PrivacyFilterResult> {
        if !self.enabled() {
            return Ok(PrivacyFilterResult::unchanged(content.to_string()));
        }
        let mut spans = detect_local_secret_spans(content);
        spans.extend(self.fetch_spans(content)?);
        self.apply_policy(content, spans)
    }

    fn apply_policy(&self, content: &str, spans: Vec<DetectedSpan>) -> Result<PrivacyFilterResult> {
        let spans = normalize_spans(spans);
        if spans.is_empty() {
            return Ok(PrivacyFilterResult::unchanged(content.to_string()));
        }

        let by_label = summarize(&spans);
        let mode = self.mode.trim().to_ascii_lowercase();
        let mut blocked_labels: Vec<String> = Vec::new();
        for span in &spans {
            if self.should_block(&span.label, &mode) && !blocked_labels.contains(&span.label) {
                blocked_labels.push(span.label.clone());
            }
        }
        if !blocked_labels.is_empty() {
            tracing::warn!(
                labels = ?blocked_labels,
                span_count = spans.len(),
                "privacy filter blocked fact write"
            );
            return Err(AideMemoError::InvalidInput(format!(
                "privacy filter blocked fact write; labels={}",
                blocked_labels.join(",")
            )));
        }

        match mode.as_str() {
            "report" => {
                tracing::warn!(
                    labels = ?by_label,
                    span_count = spans.len(),
                    "privacy filter reported sensitive spans"
                );
                Ok(PrivacyFilterResult {
                    content: content.to_string(),
                    action: PrivacyAction::Reported,
                    span_count: spans.len(),
                    by_label,
                })
            }
            "redact" => {
                let redact_spans: Vec<DetectedSpan> = spans
                    .iter()
                    .filter(|span| label_in(&span.label, &self.redact_labels))
                    .cloned()
                    .collect();
                if redact_spans.is_empty() {
                    tracing::warn!(
                        labels = ?by_label,
                        span_count = spans.len(),
                        "privacy filter reported review-only spans"
                    );
                    return Ok(PrivacyFilterResult {
                        content: content.to_string(),
                        action: PrivacyAction::Reported,
                        span_count: spans.len(),
                        by_label,
                    });
                }
                let redacted = redact_content(content, &redact_spans)?;
                tracing::warn!(
                    labels = ?by_label,
                    span_count = spans.len(),
                    redacted_count = redact_spans.len(),
                    "privacy filter redacted fact content"
                );
                Ok(PrivacyFilterResult {
                    content: redacted,
                    action: PrivacyAction::Redacted,
                    span_count: spans.len(),
                    by_label,
                })
            }
            "block" => {
                // Reaching this branch means every detected span was review-only.
                tracing::warn!(
                    labels = ?by_label,
                    span_count = spans.len(),
                    "privacy filter reported review-only spans in block mode"
                );
                Ok(PrivacyFilterResult {
                    content: content.to_string(),
                    action: PrivacyAction::Reported,
                    span_count: spans.len(),
                    by_label,
                })
            }
            other => Err(AideMemoError::InvalidInput(format!(
                "privacy.mode must be 'report', 'redact', or 'block', got '{other}'"
            ))),
        }
    }

    fn should_block(&self, label: &str, mode: &str) -> bool {
        if label_in(label, &self.block_labels) {
            return mode == "redact" || mode == "block";
        }
        mode == "block" && label_in(label, &self.redact_labels)
    }

    #[cfg(feature = "semantic")]
    fn fetch_spans(&self, content: &str) -> Result<Vec<DetectedSpan>> {
        let endpoint = self.privacy_endpoint()?;
        let body = serde_json::json!({
            "text": content,
            "mode": self.mode,
            "block_labels": self.block_labels,
            "redact_labels": self.redact_labels,
            "review_labels": self.review_labels,
        });
        let mut req = ureq::post(&endpoint).set("Content-Type", "application/json");
        if let Some(token) = self.privacy_token() {
            req = req.set("Authorization", &format!("Bearer {token}"));
        }
        let value: serde_json::Value = req
            .send_json(body)
            .map_err(|e| AideMemoError::Internal(format!("privacy filter POST {endpoint}: {e}")))?
            .into_json()
            .map_err(|e| AideMemoError::Internal(format!("privacy filter response parse: {e}")))?;
        let response: SidecarResponse = serde_json::from_value(value)
            .map_err(|e| AideMemoError::Internal(format!("privacy filter response shape: {e}")))?;
        Ok(spans_from_response(response))
    }

    #[cfg(not(feature = "semantic"))]
    fn fetch_spans(&self, _content: &str) -> Result<Vec<DetectedSpan>> {
        Err(AideMemoError::InvalidInput(
            "privacy.provider requires a build with the semantic feature".to_string(),
        ))
    }

    #[cfg(feature = "semantic")]
    fn privacy_endpoint(&self) -> Result<String> {
        let endpoint = self.endpoint.trim();
        if endpoint.is_empty() {
            return Err(AideMemoError::InvalidInput(
                "privacy.endpoint is required when privacy.provider is set".to_string(),
            ));
        }
        let trimmed = endpoint.trim_end_matches('/');
        if trimmed.ends_with("/filter") || trimmed.ends_with("/redact") {
            Ok(trimmed.to_string())
        } else {
            Ok(format!("{trimmed}/filter"))
        }
    }

    #[cfg(feature = "semantic")]
    fn privacy_token(&self) -> Option<String> {
        let env = self.api_key_env.trim();
        if env.is_empty() {
            return None;
        }
        std::env::var(env).ok().filter(|value| !value.is_empty())
    }
}

fn label_in(label: &str, labels: &[String]) -> bool {
    labels
        .iter()
        .any(|candidate| candidate.eq_ignore_ascii_case(label))
}

fn normalize_spans(mut spans: Vec<DetectedSpan>) -> Vec<DetectedSpan> {
    spans.retain(|span| span.start < span.end && !span.label.trim().is_empty());
    for span in &mut spans {
        span.label = span.label.trim().to_ascii_lowercase();
    }
    spans.sort_by_key(|span| (span.start, span_priority(&span.label), span.end));
    let mut out: Vec<DetectedSpan> = Vec::new();
    for span in spans {
        if let Some(prev) = out.last_mut()
            && span.start < prev.end
        {
            if span_priority(&span.label) < span_priority(&prev.label) {
                *prev = span;
            }
            continue;
        }
        out.push(span);
    }
    out
}

fn span_priority(label: &str) -> u8 {
    if label.eq_ignore_ascii_case("secret") {
        0
    } else {
        1
    }
}

/// Check known credential prefixes without contacting a configured sidecar.
#[must_use]
pub fn contains_local_secret(content: &str) -> bool {
    !detect_local_secret_spans(content).is_empty()
}

fn detect_local_secret_spans(content: &str) -> Vec<DetectedSpan> {
    const PREFIXES: &[(&str, usize)] = &[
        ("github_pat_", 20),
        ("sk-proj-", 12),
        ("xoxb-", 12),
        ("ghp_", 12),
        ("gho_", 12),
        ("AKIA", 16),
        ("AIza", 16),
        ("sk-", 12),
    ];

    let bytes = content.as_bytes();
    let mut spans = Vec::new();
    let mut idx = 0usize;
    while idx < bytes.len() {
        let prefix = PREFIXES.iter().find(|(prefix, _)| {
            bytes[idx..].starts_with(prefix.as_bytes())
                && idx
                    .checked_sub(1)
                    .and_then(|prev| bytes.get(prev))
                    .is_none_or(|prev| !is_secret_char(*prev))
        });
        let Some((prefix, min_len)) = prefix else {
            idx += 1;
            continue;
        };
        let mut end = idx + prefix.len();
        while end < bytes.len() && is_secret_char(bytes[end]) {
            end += 1;
        }
        if end - idx >= *min_len {
            spans.push(DetectedSpan {
                label: "secret".to_string(),
                start: byte_to_char_idx(content, idx),
                end: byte_to_char_idx(content, end),
                text: content[idx..end].to_string(),
                placeholder: String::new(),
            });
            idx = end;
        } else {
            idx += prefix.len();
        }
    }
    spans
}

fn is_secret_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')
}

fn byte_to_char_idx(s: &str, byte_idx: usize) -> usize {
    s[..byte_idx].chars().count()
}

fn summarize(spans: &[DetectedSpan]) -> BTreeMap<String, usize> {
    let mut by_label = BTreeMap::new();
    for span in spans {
        *by_label.entry(span.label.clone()).or_insert(0) += 1;
    }
    by_label
}

fn redact_content(content: &str, spans: &[DetectedSpan]) -> Result<String> {
    let mut out = String::new();
    let mut cursor = 0usize;
    for span in spans {
        let start = char_to_byte(content, span.start).ok_or_else(|| {
            AideMemoError::InvalidInput(format!(
                "privacy filter span start {} is outside content",
                span.start
            ))
        })?;
        let end = char_to_byte(content, span.end).ok_or_else(|| {
            AideMemoError::InvalidInput(format!(
                "privacy filter span end {} is outside content",
                span.end
            ))
        })?;
        if start < cursor || start > end {
            continue;
        }
        out.push_str(&content[cursor..start]);
        out.push_str(&placeholder_for(&span.label));
        cursor = end;
    }
    out.push_str(&content[cursor..]);
    Ok(out)
}

fn placeholder_for(label: &str) -> String {
    format!("[{label}]")
}

fn char_to_byte(s: &str, char_idx: usize) -> Option<usize> {
    if char_idx == s.chars().count() {
        return Some(s.len());
    }
    s.char_indices().nth(char_idx).map(|(idx, _)| idx)
}

#[cfg(feature = "semantic")]
fn spans_from_response(mut response: SidecarResponse) -> Vec<DetectedSpan> {
    if !response.detected_spans.is_empty() {
        return response.detected_spans;
    }
    response.spans.append(&mut response.detected_spans);
    response.spans
}
