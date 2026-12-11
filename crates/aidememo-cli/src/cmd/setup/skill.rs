//! `aidememo skill check` — validate Agent Skills (SKILL.md) files.
//!
//! Conforms to the agentskills.io open standard so a skill that passes
//! here is portable to Claude Code, OpenAI Codex, GitHub Copilot,
//! Hermes Agent, OpenClaw, and VS Code without per-platform editing.
//! The spec is at <https://agentskills.io/specification>.
//!
//! Validation rules (matching the open spec):
//! - Frontmatter (YAML between `---` markers) must exist and parse.
//! - Required fields: `name`, `description`.
//! - `name`: 1–64 chars, lowercase ASCII + digits + hyphens; must not
//!   start/end with a hyphen, must not contain consecutive hyphens.
//! - `description`: 1–1024 chars (warns if outside the bound).
//! - Optional but recognized: `license`, `compatibility`, `metadata`,
//!   `allowed-tools`.
//! - `allowed-tools` items: each must be either `Bash(...)` /
//!   `Bash(...:...)` or a known MCP tool name (`aidememo_search`,
//!   `aidememo_query`, …). Unknown names warn so users catch typos.
//! - Body (after frontmatter) must be ≥ 50 chars.
//!
//! `when_to_use` is *not* in the open spec — it's a Claude Code
//! extension. We still recognize it (so legacy skills don't break)
//! but no longer warn when it's missing; the spec puts that
//! information in the description text or under `metadata`.

use bpaf::*;
use std::path::{Path, PathBuf};

use crate::cmd::Command;
use crate::cmd::mcp_tools::list_tools;
use crate::cmd::targets::{SKILL_AGENTS_BEGIN, SKILL_AGENTS_END, find_target, skill_targets};
use aidememo_core::AideMemoError;

// Bundled skill — included at compile time so `aidememo skill install`
// works on a fresh machine without the source tree present.
const BUNDLED_SKILL_MD: &str = include_str!("../../../assets/aidememo-skill/SKILL.md");
const BUNDLED_REFERENCE_MD: &str = include_str!("../../../assets/aidememo-skill/REFERENCE.md");

#[derive(Debug, Clone, Bpaf)]
pub enum SkillSub {
    /// Validate a SKILL.md file or directory of skills (use global --json for JSON)
    #[bpaf(command("check"))]
    Check {
        /// SKILL.md file or directory of skills
        #[bpaf(positional("PATH"))]
        path: PathBuf,
    },
    /// Install the bundled aidememo skill into an agent's skills directory
    #[bpaf(command("install"))]
    Install {
        /// Target agent: claude, hermes, openclaw, or 'list' (also via --list-targets)
        #[bpaf(
            long("target"),
            argument("TARGET"),
            fallback("claude".to_string())
        )]
        target: String,
        /// Override install directory (defaults to the agent's standard skills path)
        #[bpaf(long("dest"), argument("DIR"))]
        dest: Option<PathBuf>,
        /// Overwrite an existing installation without prompting
        #[bpaf(long("force"), switch)]
        force: bool,
        /// Print supported agents and the directory each install would write to
        #[bpaf(long("list-targets"), switch)]
        list_targets: bool,
    },
}

pub fn skill_command() -> impl Parser<Command> {
    skill_sub()
        .map(Command::Skill)
        .to_options()
        .command("skill")
        .help("Manage Agent Skills (agentskills.io SKILL.md files)")
}

// ---------------------------------------------------------------------------
// Validation report types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, serde::Serialize, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Issue {
    pub severity: Severity,
    pub code: String,
    pub message: String,
}

#[derive(Debug, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    Skill,
    Doc,
}

#[derive(Debug, serde::Serialize)]
pub struct FileReport {
    pub path: String,
    pub kind: FileKind,
    pub ok: bool,
    pub issues: Vec<Issue>,
}

#[derive(Debug, serde::Serialize)]
pub struct CheckSummary {
    pub total_files: usize,
    pub skills_checked: usize,
    pub docs_skipped: usize,
    pub passing: usize,
    pub error_count: usize,
    pub warning_count: usize,
    pub files: Vec<FileReport>,
}

// ---------------------------------------------------------------------------
// Mini YAML parser (just enough for our 4 frontmatter fields)
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct SkillFm {
    /// `kind: skill` (default) or `kind: doc` — docs are skipped from
    /// validation. Other values are treated like `doc` (non-skill, skipped).
    kind: Option<String>,
    name: Option<String>,
    description: Option<String>,
    /// True if a top-level `metadata:` block was seen. We don't parse
    /// the nested keys; presence is enough to suppress legacy
    /// `missing-when-to-use` warnings (clients can park trigger hints
    /// under `metadata.claude.when_to_use`).
    has_metadata: bool,
    /// Legacy Claude Code extension; not in the open spec.
    when_to_use: Option<Vec<String>>,
    allowed_tools: Option<Vec<String>>,
}

fn split_frontmatter(content: &str) -> Option<(&str, &str)> {
    let trimmed = content.trim_start();
    let rest = trimmed.strip_prefix("---")?;
    let rest = rest.trim_start_matches('\n');
    let end = rest.find("\n---")?;
    let fm = &rest[..end];
    let after = &rest[end + 4..];
    Some((fm, after.trim_start_matches('\n')))
}

fn unquote(s: &str) -> String {
    s.trim().trim_matches(|c| c == '"' || c == '\'').to_string()
}

fn parse_inline_array(s: &str) -> Vec<String> {
    let s = s.trim().trim_start_matches('[').trim_end_matches(']');
    s.split(',')
        .map(unquote)
        .filter(|x| !x.is_empty())
        .collect()
}

fn parse_skill_frontmatter(fm: &str) -> SkillFm {
    let mut out = SkillFm::default();
    let mut current_list_key: Option<String> = None;
    let mut current_list: Vec<String> = Vec::new();

    let commit_list = |fm: &mut SkillFm, key: &str, items: Vec<String>| match key {
        "when_to_use" => fm.when_to_use = Some(items),
        "allowed-tools" | "allowed_tools" => fm.allowed_tools = Some(items),
        _ => {}
    };

    for raw_line in fm.lines() {
        let line = raw_line.trim_end();
        if line.trim().is_empty() {
            continue;
        }
        if line.starts_with("  - ") || line.starts_with("- ") {
            current_list.push(unquote(
                line.trim_start_matches(' ').trim_start_matches('-').trim(),
            ));
            continue;
        }
        if line.starts_with("  ") {
            continue;
        }
        let Some((k, raw_v)) = line.split_once(':') else {
            continue;
        };
        if let Some(prev_key) = current_list_key.take() {
            commit_list(&mut out, &prev_key, std::mem::take(&mut current_list));
        }
        let (key, value) = (k.trim(), raw_v.trim());
        if value.is_empty() {
            current_list_key = Some(key.to_string());
            current_list.clear();
            if key == "metadata" {
                out.has_metadata = true;
            }
            continue;
        }
        if value.starts_with('[') {
            commit_list(&mut out, key, parse_inline_array(value));
            continue;
        }
        let v = unquote(value);
        match key {
            "kind" => out.kind = Some(v),
            "name" => out.name = Some(v),
            "description" => out.description = Some(v),
            "allowed-tools" | "allowed_tools" => {
                out.allowed_tools = Some(
                    v.split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect(),
                );
            }
            _ => {}
        }
    }
    if let Some(prev_key) = current_list_key {
        commit_list(&mut out, &prev_key, current_list);
    }
    out
}

// ---------------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------------

fn known_mcp_tool_names() -> Vec<String> {
    list_tools().iter().map(|t| t.name.clone()).collect()
}

/// agentskills.io `name` rules. Returns `None` if the name conforms.
fn validate_skill_name(name: &str) -> Option<Issue> {
    if name.is_empty() {
        return Some(issue(Severity::Error, "empty-name", "`name` is empty"));
    }
    if name.len() > 64 {
        return Some(issue(
            Severity::Warning,
            "name-too-long",
            format!(
                "`name` is {} chars; agentskills.io spec caps it at 64",
                name.len()
            ),
        ));
    }
    let reason = if name.starts_with('-') || name.ends_with('-') {
        Some("must not start or end with a hyphen")
    } else if name.contains("--") {
        Some("must not contain consecutive hyphens")
    } else if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        Some("must be lowercase ASCII letters, digits, and hyphens only")
    } else {
        None
    }?;
    Some(issue(
        Severity::Warning,
        "name-format",
        format!("`name` {reason} (agentskills.io spec); got `{name}`"),
    ))
}

fn validate_allowed_tool(spec: &str, mcp_tools: &[String]) -> Option<Issue> {
    let s = spec.trim();
    if s.is_empty() {
        return Some(Issue {
            severity: Severity::Warning,
            code: "empty-tool".into(),
            message: "empty entry in allowed-tools".into(),
        });
    }
    // Bash(...) form: anything inside parens is OK for MVP.
    if s.starts_with("Bash(") && s.ends_with(')') {
        return None;
    }
    // MCP tool name (e.g. `aidememo_search`)
    if mcp_tools.iter().any(|t| t == s) {
        return None;
    }
    // Common non-Bash forms used by Claude Code (Read, Write, Edit, …) — accept.
    let known_builtins = [
        "Read",
        "Write",
        "Edit",
        "Glob",
        "Grep",
        "WebFetch",
        "WebSearch",
        "TaskCreate",
        "TaskUpdate",
    ];
    if known_builtins.contains(&s) {
        return None;
    }
    Some(Issue {
        severity: Severity::Warning,
        code: "unknown-tool".into(),
        message: format!(
            "allowed-tool '{}' is neither Bash(…), an AideMemo MCP tool, nor a known Claude Code built-in",
            s
        ),
    })
}

fn issue(severity: Severity, code: &str, message: impl Into<String>) -> Issue {
    Issue {
        severity,
        code: code.to_string(),
        message: message.into(),
    }
}

fn check_description(description: Option<&String>, issues: &mut Vec<Issue>) {
    match description {
        None => issues.push(issue(
            Severity::Error,
            "missing-description",
            "frontmatter is missing required `description` field",
        )),
        Some(d) if d.len() < 30 => issues.push(issue(
            Severity::Warning,
            "short-description",
            format!(
                "`description` is only {} chars; longer descriptions improve auto-trigger accuracy",
                d.len()
            ),
        )),
        Some(d) if d.len() > 1024 => issues.push(issue(
            Severity::Warning,
            "long-description",
            format!(
                "`description` is {} chars; agentskills.io spec caps it at 1024",
                d.len()
            ),
        )),
        Some(_) => {}
    }
}

fn check_one(path: &Path) -> std::io::Result<FileReport> {
    let content = std::fs::read_to_string(path)?;
    let Some((fm_text, body)) = split_frontmatter(&content) else {
        return Ok(FileReport {
            path: path.display().to_string(),
            kind: FileKind::Skill,
            ok: false,
            issues: vec![issue(
                Severity::Error,
                "missing-frontmatter",
                "no `---`-delimited YAML frontmatter at top of file",
            )],
        });
    };

    let fm = parse_skill_frontmatter(fm_text);
    if matches!(fm.kind.as_deref(), Some(k) if k != "skill") {
        return Ok(FileReport {
            path: path.display().to_string(),
            kind: FileKind::Doc,
            ok: true,
            issues: Vec::new(),
        });
    }

    let mut issues = Vec::new();
    match &fm.name {
        None => issues.push(issue(
            Severity::Error,
            "missing-name",
            "frontmatter is missing required `name` field",
        )),
        Some(name) => issues.extend(validate_skill_name(name)),
    }
    check_description(fm.description.as_ref(), &mut issues);

    if fm.when_to_use.is_none()
        && !fm.has_metadata
        && fm.description.as_deref().is_some_and(|d| d.len() < 200)
    {
        issues.push(issue(
            Severity::Warning,
            "missing-when-to-use",
            "short description and no `metadata:` / `when_to_use:` — agents may struggle to know when to invoke this skill",
        ));
    }

    if let Some(tools) = &fm.allowed_tools {
        let mcp_tools = known_mcp_tool_names();
        issues.extend(
            tools
                .iter()
                .filter_map(|spec| validate_allowed_tool(spec, &mcp_tools)),
        );
    }

    let body_trimmed = body.trim();
    if body_trimmed.len() < 50 {
        issues.push(issue(
            Severity::Warning,
            "thin-body",
            format!(
                "skill body is {} chars; agents need real instructions, not just frontmatter",
                body_trimmed.len()
            ),
        ));
    }

    let ok = !issues.iter().any(|i| i.severity == Severity::Error);
    Ok(FileReport {
        path: path.display().to_string(),
        kind: FileKind::Skill,
        ok,
        issues,
    })
}

fn collect_files(path: &Path) -> std::io::Result<Vec<PathBuf>> {
    if path.is_file() {
        return Ok(vec![path.to_path_buf()]);
    }
    let mut out: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let p = entry.path();
        if p.is_file() && p.extension().is_some_and(|e| e == "md") {
            out.push(p);
        } else if p.is_dir() {
            out.extend(collect_files(&p)?);
        }
    }
    out.sort();
    Ok(out)
}

// ---------------------------------------------------------------------------
// Runner
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// `aidememo skill install` — write the bundled skill into an agent's
// skills directory.
// ---------------------------------------------------------------------------

fn install_into_agents_md(
    target: &str,
    path: PathBuf,
    force: bool,
    json: bool,
) -> Result<String, AideMemoError> {
    let block = format!(
        "{SKILL_AGENTS_BEGIN}\n\n# aidememo — AideMemo (auto-installed)\n\
         <!-- to update, run: aidememo skill install --target {target} --force -->\n\n\
         {}\n\
         {SKILL_AGENTS_END}\n",
        BUNDLED_SKILL_MD
    );

    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let already = existing.contains(SKILL_AGENTS_BEGIN);
    if already && !force {
        return Err(AideMemoError::InvalidInput(format!(
            "{} already has an aidememo-skill section — pass --force to overwrite",
            path.display()
        )));
    }

    let merged = if already {
        let (prefix, suffix) = existing
            .split_once(SKILL_AGENTS_BEGIN)
            .map(|(before, rest)| {
                let after = rest
                    .split_once(SKILL_AGENTS_END)
                    .map(|(_, a)| a)
                    .unwrap_or("");
                (before, after)
            })
            .unwrap_or(("", ""));
        let mut merged = prefix.trim_end().to_string();
        if !merged.is_empty() {
            merged.push_str("\n\n");
        }
        merged.push_str(&block);
        if !suffix.trim().is_empty() {
            merged.push('\n');
            merged.push_str(suffix.trim_start());
        }
        merged
    } else if existing.trim().is_empty() {
        block
    } else {
        format!("{}\n\n{}", existing.trim_end(), block)
    };

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| AideMemoError::Internal(format!("create {}: {e}", parent.display())))?;
    }
    std::fs::write(&path, &merged)
        .map_err(|e| AideMemoError::Internal(format!("write {}: {e}", path.display())))?;

    let report = InstallReport {
        target: target.to_string(),
        dest: path.display().to_string(),
        files: vec!["AGENTS.md".to_string()],
        overwrote: already,
    };
    if json {
        return crate::to_pretty_json(&report, "skill install (agents.md)");
    }
    let verb = if already { "Updated" } else { "Installed" };
    Ok(format!(
        "{verb} aidememo skill section in {} (agents.md format)\n\
         Next: register the MCP server with `aidememo --backend libsqlite mcp-install --target {target}`; add `--source-id <namespace>` when sharing one store (replace libsqlite if you selected another backend).\n",
        path.display()
    ))
}

#[derive(serde::Serialize)]
struct InstallReport {
    target: String,
    dest: String,
    files: Vec<String>,
    overwrote: bool,
}

#[derive(serde::Serialize)]
struct TargetEntry {
    target: &'static str,
    path: String,
}

fn list_skill_targets(json: bool) -> Result<String, AideMemoError> {
    let entries: Vec<TargetEntry> = skill_targets()
        .map(|spec| TargetEntry {
            target: spec.id,
            path: spec
                .skill_display_path()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "<HOME unknown>".to_string()),
        })
        .collect();
    if json {
        return crate::to_pretty_json(&entries, "skill install --list-targets");
    }
    let mut out = String::from("Supported targets:\n");
    for e in entries {
        out.push_str(&format!("  {:<10}  {}\n", e.target, e.path));
    }
    Ok(out)
}

fn run_install(
    target: String,
    dest: Option<PathBuf>,
    force: bool,
    list_targets: bool,
    json: bool,
) -> Result<String, AideMemoError> {
    if list_targets || target == "list" {
        return list_skill_targets(json);
    }

    let spec = find_target(target.as_str());
    if dest.is_none()
        && let Some(agents_path) = spec.and_then(|t| t.agents_md_path())
    {
        return install_into_agents_md(&target, agents_path, force, json);
    }

    let resolved_dest = match dest {
        Some(d) => d,
        None => spec.and_then(|t| t.skill_dir()).ok_or_else(|| {
            let supported = skill_targets().map(|t| t.id).collect::<Vec<_>>().join(", ");
            AideMemoError::InvalidInput(format!(
                "unknown target `{target}` — supported: {supported} (or pass --dest)"
            ))
        })?,
    };

    let already_exists = resolved_dest.exists();
    if already_exists && !force {
        return Err(AideMemoError::InvalidInput(format!(
            "{} already exists; pass --force to overwrite",
            resolved_dest.display()
        )));
    }

    std::fs::create_dir_all(&resolved_dest)
        .map_err(|e| AideMemoError::Internal(format!("create {}: {e}", resolved_dest.display())))?;
    for (name, body) in [
        ("SKILL.md", BUNDLED_SKILL_MD),
        ("REFERENCE.md", BUNDLED_REFERENCE_MD),
    ] {
        let path = resolved_dest.join(name);
        std::fs::write(&path, body)
            .map_err(|e| AideMemoError::Internal(format!("write {}: {e}", path.display())))?;
    }

    let report = InstallReport {
        target: target.clone(),
        dest: resolved_dest.display().to_string(),
        files: vec!["SKILL.md".to_string(), "REFERENCE.md".to_string()],
        overwrote: already_exists,
    };
    if json {
        return crate::to_pretty_json(&report, "skill install");
    }

    let verb = if already_exists {
        "Updated"
    } else {
        "Installed"
    };
    let mut out = format!(
        "{verb} aidememo skill for {target} → {}\n  SKILL.md\n  REFERENCE.md\n\n",
        resolved_dest.display()
    );
    if target == "pi" {
        out.push_str(
            "Ready for pi: restart pi or start a new session, then invoke `/skill:aidememo` \
             or ask pi to search the project memory. pi uses the AideMemo CLI through its \
             bash tool; no MCP registration is required.\n",
        );
    } else {
        out.push_str(&format!(
            "Next: register the MCP server with `aidememo --backend libsqlite mcp-install --target {target}`; add `--source-id <namespace>` when sharing one store, and replace libsqlite if you selected another backend (or run `aidememo --backend libsqlite mcp` directly from your agent's tool config).\n"
        ));
    }
    Ok(out)
}

pub fn run_skill(sub: SkillSub, json: bool) -> Result<String, AideMemoError> {
    match sub {
        SkillSub::Install {
            target,
            dest,
            force,
            list_targets,
        } => run_install(target, dest, force, list_targets, json),
        SkillSub::Check { path } => {
            let files = collect_files(&path).map_err(|e| {
                AideMemoError::FileRead(path.clone(), format!("read skill path: {}", e))
            })?;
            if files.is_empty() {
                return Err(AideMemoError::InvalidInput(format!(
                    "no .md files found at {}",
                    path.display()
                )));
            }
            let mut reports: Vec<FileReport> = Vec::with_capacity(files.len());
            for f in &files {
                let report =
                    check_one(f).map_err(|e| AideMemoError::FileRead(f.clone(), e.to_string()))?;
                reports.push(report);
            }
            let skills_checked = reports
                .iter()
                .filter(|r| matches!(r.kind, FileKind::Skill))
                .count();
            let docs_skipped = reports.len() - skills_checked;
            let summary = CheckSummary {
                total_files: reports.len(),
                skills_checked,
                docs_skipped,
                passing: reports
                    .iter()
                    .filter(|r| matches!(r.kind, FileKind::Skill) && r.ok)
                    .count(),
                error_count: reports
                    .iter()
                    .flat_map(|r| &r.issues)
                    .filter(|i| matches!(i.severity, Severity::Error))
                    .count(),
                warning_count: reports
                    .iter()
                    .flat_map(|r| &r.issues)
                    .filter(|i| matches!(i.severity, Severity::Warning))
                    .count(),
                files: reports,
            };
            if json {
                crate::to_pretty_json(&summary, "skill check")
            } else {
                Ok(format_human(&summary))
            }
        }
    }
}

fn format_human(s: &CheckSummary) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "aidememo skill check — {} file(s)  ({} skill(s) passing, {} doc(s) skipped, {} error(s), {} warning(s))\n\n",
        s.total_files, s.passing, s.docs_skipped, s.error_count, s.warning_count
    ));
    for f in &s.files {
        let mark = match (&f.kind, f.ok) {
            (FileKind::Doc, _) => "·",
            (FileKind::Skill, true) => "✓",
            (FileKind::Skill, false) => "✗",
        };
        let tag = match f.kind {
            FileKind::Doc => " (doc, skipped)",
            FileKind::Skill => "",
        };
        out.push_str(&format!("{} {}{}\n", mark, f.path, tag));
        for i in &f.issues {
            let prefix = match i.severity {
                Severity::Error => "  [error]",
                Severity::Warning => "  [warn ]",
            };
            out.push_str(&format!("{} [{}] {}\n", prefix, i.code, i.message));
        }
        if !f.issues.is_empty() {
            out.push('\n');
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn check_str(content: &str) -> Vec<Issue> {
        // Write to a temp file and check it.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("SKILL.md");
        std::fs::write(&path, content).unwrap();
        check_one(&path).unwrap().issues
    }

    fn codes(issues: &[Issue]) -> Vec<&str> {
        issues.iter().map(|i| i.code.as_str()).collect()
    }

    #[test]
    fn valid_skill_passes() {
        let body = "---\nname: aidememo\ndescription: A long enough description for the skill to make sense to anyone reading it.\nwhen_to_use:\n  - User asks something\nallowed-tools: Bash(aidememo:*)\n---\n\n# Body\n\nThis is a real skill with actual usage instructions and content for the agent.";
        let issues = check_str(body);
        assert_eq!(codes(&issues), Vec::<&str>::new(), "{:?}", issues);
    }

    #[test]
    fn missing_frontmatter_errors() {
        let issues = check_str("# No frontmatter\n\nbody");
        assert!(codes(&issues).contains(&"missing-frontmatter"));
    }

    #[test]
    fn missing_name_errors() {
        let issues = check_str(
            "---\ndescription: long enough description for the skill to make some sense.\n---\n\nbody body body body body body body body body",
        );
        assert!(codes(&issues).contains(&"missing-name"));
    }

    #[test]
    fn short_description_warns() {
        let issues = check_str(
            "---\nname: aidememo\ndescription: short\n---\n\nbody body body body body body body body body body",
        );
        assert!(codes(&issues).contains(&"short-description"));
    }

    #[test]
    fn name_format_warns_on_uppercase() {
        let issues = check_str(
            "---\nname: WG\ndescription: A long enough description that makes sense to readers.\n---\n\nbody body body body body body body body body body",
        );
        assert!(codes(&issues).contains(&"name-format"));
    }

    #[test]
    fn unknown_tool_warns() {
        let issues = check_str(
            "---\nname: aidememo\ndescription: A long enough description that makes sense to readers.\nallowed-tools: [some_random_tool, Bash(ls:*)]\n---\n\nbody body body body body body body body body body",
        );
        assert!(
            codes(&issues).contains(&"unknown-tool"),
            "expected unknown-tool warning, got {:?}",
            issues
        );
    }

    #[test]
    fn known_mcp_tool_passes() {
        let issues = check_str(
            "---\nname: aidememo\ndescription: A long enough description that makes sense to readers.\nallowed-tools: [aidememo_search, aidememo_query, Bash(aidememo:*)]\n---\n\nbody body body body body body body body body body",
        );
        assert!(
            codes(&issues).iter().all(|c| *c != "unknown-tool"),
            "{:?}",
            issues
        );
    }

    #[test]
    fn block_list_when_to_use_parses() {
        let issues = check_str(
            "---\nname: aidememo\ndescription: A long enough description that makes sense to readers.\nwhen_to_use:\n  - First trigger\n  - Second trigger\nallowed-tools: [Bash(aidememo:*)]\n---\n\nbody body body body body body body body body body",
        );
        // missing-when-to-use should NOT appear since it parsed.
        assert!(
            !codes(&issues).contains(&"missing-when-to-use"),
            "{:?}",
            issues
        );
    }

    #[test]
    fn kind_doc_skips_validation() {
        // No `name`/`description` — would normally error — but `kind: doc` means
        // skip and pass.
        let body = "---\nkind: doc\ntitle: Some setup guide\n---\n\nany body";
        let report = check_one_str(body);
        assert_eq!(report.kind, FileKind::Doc);
        assert!(report.ok);
        assert!(report.issues.is_empty(), "{:?}", report.issues);
    }

    #[test]
    fn kind_skill_explicit_still_validates() {
        let body = "---\nkind: skill\nname: aidememo\ndescription: A long enough description for the skill.\nallowed-tools: [Bash(aidememo:*)]\n---\n\nbody body body body body body body body body body";
        let report = check_one_str(body);
        assert_eq!(report.kind, FileKind::Skill);
        assert!(report.ok, "{:?}", report.issues);
    }

    fn check_one_str(content: &str) -> FileReport {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("SKILL.md");
        std::fs::write(&path, content).unwrap();
        check_one(&path).unwrap()
    }

    #[test]
    fn thin_body_warns() {
        let issues = check_str(
            "---\nname: aidememo\ndescription: A long enough description that makes sense to readers.\nallowed-tools: [Bash(aidememo:*)]\n---\n\ntoo short",
        );
        assert!(codes(&issues).contains(&"thin-body"));
    }

    #[test]
    fn install_into_agents_md_creates_a_new_file_with_marker() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".config/opencode/AGENTS.md");
        let out = install_into_agents_md("opencode", path.clone(), false, false).unwrap();
        assert!(out.contains("Installed aidememo skill section"));
        assert!(out.contains("--source-id <namespace>"));
        let body = std::fs::read_to_string(&path).unwrap();
        assert!(body.contains(SKILL_AGENTS_BEGIN));
        assert!(body.contains(SKILL_AGENTS_END));
        assert!(body.contains("# aidememo — AideMemo"));
    }

    #[test]
    fn install_into_agents_md_force_replaces_marker_block_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".config/opencode/AGENTS.md");

        // Pre-populate with user content above and below the AideMemo block,
        // plus an old AideMemo block.
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            format!(
                "# My project notes\n\nUser content above.\n\n{SKILL_AGENTS_BEGIN}\nOLD aidememo content\n{SKILL_AGENTS_END}\n\nUser content below.\n"
            ),
        )
        .unwrap();

        // Re-running without --force should fail with a useful message.
        let err = install_into_agents_md("opencode", path.clone(), false, false).unwrap_err();
        assert!(format!("{err}").contains("--force"));

        // With --force, our block is replaced; user content stays.
        install_into_agents_md("opencode", path.clone(), true, false).unwrap();
        let body = std::fs::read_to_string(&path).unwrap();
        assert!(body.contains("User content above"));
        assert!(body.contains("User content below"));
        assert!(!body.contains("OLD aidememo content"));
        assert!(body.contains("# aidememo — AideMemo"));
        // Exactly one aidememo block in the merged file.
        assert_eq!(body.matches(SKILL_AGENTS_BEGIN).count(), 1);
        assert_eq!(body.matches(SKILL_AGENTS_END).count(), 1);
    }
}
