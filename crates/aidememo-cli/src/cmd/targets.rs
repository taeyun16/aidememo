//! Declarative agent target matrix shared by `doctor`, `skill`, `mcp-install`, and `init`.

use aidememo_core::AideMemoError;
use std::path::{Path, PathBuf};

use crate::rex_tty::env_nonempty;

pub(crate) const SKILL_AGENTS_BEGIN: &str = "<!-- BEGIN aidememo-skill -->";
pub(crate) const SKILL_AGENTS_END: &str = "<!-- END aidememo-skill -->";

#[derive(Debug, Clone, Copy)]
pub(crate) enum SkillSpec {
    None,
    Dir {
        env_var: Option<&'static str>,
        default_rel: &'static str,
    },
    AgentsMd {
        rel_path: &'static str,
    },
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum McpSpec {
    None {
        doctor_detail: &'static str,
    },
    Cli {
        list_hint: &'static str,
    },
    Toml {
        env_var: &'static str,
        default_dir: &'static str,
        file: &'static str,
        list_hint: &'static str,
    },
    Json {
        env_var: Option<&'static str>,
        default_dir: &'static str,
        file: &'static str,
        servers_key: &'static str,
        list_hint: &'static str,
    },
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct AgentTarget {
    pub id: &'static str,
    pub aliases: &'static [&'static str],
    pub in_doctor: bool,
    pub skill: SkillSpec,
    pub mcp: McpSpec,
}

const fn dir_skill(env_var: Option<&'static str>, default_rel: &'static str) -> SkillSpec {
    SkillSpec::Dir {
        env_var,
        default_rel,
    }
}

pub(crate) const AGENT_TARGETS: &[AgentTarget] = &[
    AgentTarget {
        id: "claude",
        aliases: &["claude-code"],
        in_doctor: true,
        skill: dir_skill(Some("CLAUDE_CONFIG_DIR"), ".claude"),
        mcp: McpSpec::Cli {
            list_hint: "claude mcp add -s user aidememo [-e KEY=VALUE ...] -- aidememo --backend <resolved> --store <path> mcp",
        },
    },
    AgentTarget {
        id: "hermes",
        aliases: &[],
        in_doctor: true,
        skill: dir_skill(Some("HERMES_HOME"), ".hermes"),
        mcp: McpSpec::Cli {
            list_hint: "hermes mcp add aidememo --command aidememo [--env KEY=VALUE ...] --args --backend <resolved> --store <path> mcp",
        },
    },
    AgentTarget {
        id: "openclaw",
        aliases: &[],
        in_doctor: true,
        skill: dir_skill(None, ".openclaw"),
        mcp: McpSpec::Cli {
            list_hint: "openclaw mcp set aidememo '{\"command\":\"aidememo\",\"args\":[\"--backend\",\"<resolved>\",\"mcp\"]}'",
        },
    },
    AgentTarget {
        id: "codex",
        aliases: &[],
        in_doctor: true,
        skill: SkillSpec::None,
        mcp: McpSpec::Toml {
            env_var: "CODEX_HOME",
            default_dir: ".codex",
            file: "config.toml",
            list_hint: "edit ~/.codex/config.toml: add [mcp_servers.aidememo]",
        },
    },
    AgentTarget {
        id: "cursor",
        aliases: &[],
        in_doctor: true,
        skill: SkillSpec::None,
        mcp: McpSpec::Json {
            env_var: None,
            default_dir: ".cursor",
            file: "mcp.json",
            servers_key: "mcpServers",
            list_hint: "edit ~/.cursor/mcp.json: add mcpServers.aidememo",
        },
    },
    AgentTarget {
        id: "opencode",
        aliases: &[],
        in_doctor: true,
        skill: SkillSpec::AgentsMd {
            rel_path: ".config/opencode/AGENTS.md",
        },
        mcp: McpSpec::Json {
            env_var: None,
            default_dir: ".config/opencode",
            file: "opencode.json",
            servers_key: "mcp",
            list_hint: "edit ~/.config/opencode/opencode.json: add mcp.aidememo",
        },
    },
    AgentTarget {
        id: "pi",
        aliases: &[],
        in_doctor: true,
        skill: dir_skill(Some("PI_CODING_AGENT_DIR"), ".pi/agent"),
        mcp: McpSpec::None {
            doctor_detail: "(no MCP — pi only consumes skills)",
        },
    },
    AgentTarget {
        id: "agents",
        aliases: &["shared"],
        in_doctor: false,
        skill: dir_skill(None, ".agents"),
        mcp: McpSpec::None {
            doctor_detail: "(shared skill path)",
        },
    },
    AgentTarget {
        id: "antigravity",
        aliases: &[],
        in_doctor: false,
        skill: SkillSpec::None,
        mcp: McpSpec::Json {
            env_var: Some("ANTIGRAVITY_CONFIG_DIR"),
            default_dir: ".gemini/antigravity",
            file: "mcp_config.json",
            servers_key: "mcpServers",
            list_hint: "edit ~/.gemini/antigravity/mcp_config.json: add mcpServers.aidememo",
        },
    },
];

pub(crate) fn find_target(name: &str) -> Option<&'static AgentTarget> {
    AGENT_TARGETS
        .iter()
        .find(|t| t.id == name || t.aliases.contains(&name))
}

pub(crate) fn doctor_targets() -> impl Iterator<Item = &'static AgentTarget> {
    AGENT_TARGETS.iter().filter(|t| t.in_doctor)
}

pub(crate) fn skill_targets() -> impl Iterator<Item = &'static AgentTarget> {
    AGENT_TARGETS
        .iter()
        .filter(|t| !matches!(t.skill, SkillSpec::None))
}

pub(crate) fn mcp_targets() -> impl Iterator<Item = &'static AgentTarget> {
    AGENT_TARGETS
        .iter()
        .filter(|t| !matches!(t.mcp, McpSpec::None { .. }))
}

fn env_or_home(env_var: Option<&str>, default_rel: &str) -> Option<PathBuf> {
    env_var
        .and_then(env_nonempty)
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(default_rel)))
}

impl AgentTarget {
    pub fn skill_dir(&self) -> Option<PathBuf> {
        match self.skill {
            SkillSpec::Dir {
                env_var,
                default_rel,
            } => Some(env_or_home(env_var, default_rel)?.join("skills/aidememo")),
            _ => None,
        }
    }

    pub fn agents_md_path(&self) -> Option<PathBuf> {
        match self.skill {
            SkillSpec::AgentsMd { rel_path } => Some(dirs::home_dir()?.join(rel_path)),
            _ => None,
        }
    }

    pub fn skill_display_path(&self) -> Option<PathBuf> {
        self.skill_dir().or_else(|| self.agents_md_path())
    }

    pub fn probe_skill(&self) -> (Option<String>, Option<bool>) {
        if let Some(dir) = self.skill_dir() {
            return (
                Some(dir.display().to_string()),
                Some(dir.join("SKILL.md").exists()),
            );
        }
        if let Some(file) = self.agents_md_path() {
            let installed = std::fs::read_to_string(&file)
                .ok()
                .is_some_and(|c| c.contains(SKILL_AGENTS_BEGIN));
            return (Some(file.display().to_string()), Some(installed));
        }
        (None, None)
    }

    pub fn mcp_config_path(&self, dir_override: Option<&Path>) -> Result<PathBuf, AideMemoError> {
        let (env_var, default_dir, file) = match self.mcp {
            McpSpec::Toml {
                env_var,
                default_dir,
                file,
                ..
            } => (Some(env_var), default_dir, file),
            McpSpec::Json {
                env_var,
                default_dir,
                file,
                ..
            } => (env_var, default_dir, file),
            _ => {
                return Err(AideMemoError::Internal(format!(
                    "target {} has no config file path",
                    self.id
                )));
            }
        };
        let root = dir_override
            .map(Path::to_path_buf)
            .or_else(|| env_or_home(env_var, default_dir))
            .ok_or_else(|| AideMemoError::Internal("could not resolve $HOME".to_string()))?;
        Ok(root.join(file))
    }

    pub fn mcp_method(&self) -> &'static str {
        match self.mcp {
            McpSpec::Cli { .. } => "shell-out",
            McpSpec::Toml { .. } | McpSpec::Json { .. } => "file-edit",
            McpSpec::None { .. } => "none",
        }
    }

    pub fn mcp_list_hint(&self) -> &'static str {
        match self.mcp {
            McpSpec::Cli { list_hint }
            | McpSpec::Toml { list_hint, .. }
            | McpSpec::Json { list_hint, .. } => list_hint,
            McpSpec::None { doctor_detail } => doctor_detail,
        }
    }

    pub fn doctor_mcp_detail(&self) -> String {
        match self.mcp {
            McpSpec::Cli { .. } => format!("via `{} mcp list`", self.id),
            McpSpec::Toml {
                default_dir, file, ..
            }
            | McpSpec::Json {
                default_dir, file, ..
            } => self
                .mcp_config_path(None)
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| format!("~/{default_dir}/{file}")),
            McpSpec::None { doctor_detail } => doctor_detail.to_string(),
        }
    }
}

pub(crate) fn probe_json_mcp(path: &Path, servers_key: &str) -> Option<bool> {
    if !path.exists() {
        return Some(false);
    }
    let body = std::fs::read_to_string(path).ok()?;
    let parsed: serde_json::Value = serde_json::from_str(&body).ok()?;
    Some(
        parsed
            .get(servers_key)
            .and_then(|s| s.as_object())
            .is_some_and(|s| s.contains_key("aidememo")),
    )
}
