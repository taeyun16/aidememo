//! Local coding-agent installation profiles for external handoff workers.

use aidememo_core::{AideMemoError, Config, InstallationConfig};
use bpaf::*;
use std::path::Path;

use crate::cmd::Command;

#[derive(Debug, Clone)]
pub struct InstallationAddArgs {
    pub agent: String,
    pub binary: Option<String>,
    pub config_home: Option<String>,
    pub workspace: Option<String>,
    pub source_id: Option<String>,
    pub model: Option<String>,
    pub env_policy: String,
    pub pass_env: Vec<String>,
    pub rex_block: Option<String>,
    pub rex_host: Option<String>,
    pub rex_session: Option<String>,
    pub rex_tab: Option<String>,
    pub rex_mode: Option<String>,
    pub alias: String,
}

#[derive(Debug, Clone)]
pub enum InstallationSub {
    Add(Box<InstallationAddArgs>),
    List,
    Show { alias: String },
    Remove { alias: String },
}

fn installation_subcommands(
    agent_flag: &'static str,
    config_home_flag: &'static str,
) -> impl Parser<InstallationSub> {
    let agent = long(agent_flag)
        .help(
            "Worker adapter: codex, claude, gemini, opencode, pi, copilot, crush, vibe, or manual",
        )
        .argument::<String>("AGENT");
    let binary = long("binary")
        .help("Optional coding-agent executable override")
        .argument::<String>("PATH")
        .optional();
    let config_home = long(config_home_flag)
        .help("Agent state/config root; maps to CODEX_HOME for Codex")
        .argument::<String>("PATH")
        .optional();
    let workspace = long("workspace")
        .help("Default workspace for external handoff execution")
        .argument::<String>("PATH")
        .optional();
    let source_id = long("source-id")
        .help("Default AideMemo source namespace")
        .argument::<String>("SOURCE_ID")
        .optional();
    let model = long("model")
        .help("Optional coding-agent model override")
        .argument::<String>("MODEL")
        .optional();
    let env_policy = long("env-policy")
        .help("Child environment policy: core (default) or all")
        .argument::<String>("POLICY")
        .fallback("core".to_string());
    let pass_env = long("pass-env")
        .help("Environment-variable name to inherit without storing its value; repeatable")
        .argument::<String>("NAME")
        .many();
    let rex_block = long("rex-block")
        .help("Optional Rex terminal block id for split/wake dispatch")
        .argument::<String>("BLOCK_ID")
        .optional();
    let rex_host = long("rex-host")
        .help("Optional Rex host/socket override (-S) for remote Rex dispatch")
        .argument::<String>("HOST")
        .optional();
    let rex_session = long("rex-session")
        .help("Optional Rex session (label or ID) for cross-session dispatch")
        .argument::<String>("SESSION")
        .optional();
    let rex_tab = long("rex-tab")
        .help("Optional Rex tab/window (label or ID) for cross-tab dispatch")
        .argument::<String>("TAB")
        .optional();
    let rex_mode = long("rex-mode")
        .help("Optional Rex dispatch mode: direct, window, split, or wake")
        .argument::<String>("MODE")
        .optional();
    let alias = positional::<String>("ALIAS");
    let add = construct!(InstallationAddArgs {
        agent,
        binary,
        config_home,
        workspace,
        source_id,
        model,
        env_policy,
        pass_env,
        rex_block,
        rex_host,
        rex_session,
        rex_tab,
        rex_mode,
        alias,
    })
    .map(|args| InstallationSub::Add(Box::new(args)))
    .to_options()
    .command("add")
    .help("Add or replace a local coding-agent installation profile");

    let list = pure(InstallationSub::List)
        .to_options()
        .command("list")
        .help("List local coding-agent installation profiles");

    let alias = positional::<String>("ALIAS");
    let show = construct!(InstallationSub::Show { alias })
        .to_options()
        .command("show")
        .help("Show one local coding-agent installation profile");

    let alias = positional::<String>("ALIAS");
    let remove = construct!(InstallationSub::Remove { alias })
        .to_options()
        .command("remove")
        .help("Remove one local coding-agent installation profile");

    construct!([add, list, show, remove])
}

pub fn installation_command() -> impl Parser<Command> {
    installation_subcommands("agent", "config-home")
        .map(Command::Installation)
        .to_options()
        .command("installation")
        .help("Manage coding-agent runtime profiles (no stored credentials)")
}

/// Friendly alias for the infrastructure-oriented `installation` command.
///
/// `agent add codex-two --type codex --home ...` keeps the common path in the
/// vocabulary users already have while preserving the existing command for
/// scripts and advanced documentation.
pub fn agent_command() -> impl Parser<Command> {
    installation_subcommands("type", "home")
        .map(Command::Installation)
        .to_options()
        .command("agent")
        .help("Connect coding-agent accounts for cross-agent handoff")
}

pub fn run_installation(
    config: Config,
    sub: InstallationSub,
    json: bool,
) -> Result<String, AideMemoError> {
    match sub {
        InstallationSub::Add(args) => {
            let alias = validate_alias(&args.alias)?;
            let profile = InstallationConfig {
                agent: normalise_agent(&args.agent)?,
                binary: clean_optional(args.binary),
                config_home: validate_optional_dir("--config-home", args.config_home)?,
                workspace: validate_optional_dir("--workspace", args.workspace)?,
                source_id: clean_optional(args.source_id),
                model: clean_optional(args.model),
                env_policy: normalise_env_policy(&args.env_policy)?,
                pass_env: validate_env_names(args.pass_env)?,
                rex_block: clean_optional(args.rex_block),
                rex_host: clean_optional(args.rex_host),
                rex_session: clean_optional(args.rex_session),
                rex_tab: clean_optional(args.rex_tab),
                rex_mode: normalise_rex_mode(args.rex_mode)?,
            };
            save_installation(config, &alias, profile, json)
        }
        InstallationSub::List => list_installations(&config, json),
        InstallationSub::Show { alias } => show_installation(&config, &alias, json),
        InstallationSub::Remove { alias } => remove_installation(config, &alias, json),
    }
}

fn save_installation(
    mut config: Config,
    alias: &str,
    profile: InstallationConfig,
    json: bool,
) -> Result<String, AideMemoError> {
    let replaced = config
        .installations
        .insert(alias.to_string(), profile.clone())
        .is_some();
    config.save()?;
    if json {
        return crate::to_pretty_json(
            &serde_json::json!({
                "alias": alias,
                "replaced": replaced,
                "installation": profile,
            }),
            "installation add",
        );
    }
    Ok(format!(
        "{} agent profile {} ({})",
        if replaced { "Updated" } else { "Added" },
        alias,
        profile.agent
    ))
}

fn list_installations(config: &Config, json: bool) -> Result<String, AideMemoError> {
    if json {
        return crate::to_pretty_json(&config.installations, "installation list");
    }
    if config.installations.is_empty() {
        return Ok("(no connected agent profiles)".to_string());
    }
    let mut out = String::new();
    for (alias, profile) in &config.installations {
        out.push_str(&format!(
            "{} agent={} source={} workspace={}\n",
            alias,
            profile.agent,
            profile.source_id.as_deref().unwrap_or("-"),
            profile.workspace.as_deref().unwrap_or("-")
        ));
    }
    Ok(out.trim_end().to_string())
}

fn show_installation(config: &Config, alias: &str, json: bool) -> Result<String, AideMemoError> {
    let alias = validate_alias(alias)?;
    let profile = config
        .installations
        .get(&alias)
        .ok_or_else(|| AideMemoError::InvalidInput(format!("agent profile {alias:?} not found")))?;
    if json {
        return crate::to_pretty_json(
            &serde_json::json!({ "alias": alias, "installation": profile }),
            "installation show",
        );
    }
    toml::to_string_pretty(profile)
        .map(|body| format!("alias = {alias:?}\n{body}"))
        .map_err(|source| AideMemoError::Internal(format!("serialize installation: {source}")))
}

fn remove_installation(
    mut config: Config,
    alias: &str,
    json: bool,
) -> Result<String, AideMemoError> {
    let alias = validate_alias(alias)?;
    if config.installations.remove(&alias).is_none() {
        return Err(AideMemoError::InvalidInput(format!(
            "agent profile {alias:?} not found"
        )));
    }
    config.save()?;
    if json {
        Ok(serde_json::json!({"alias": alias, "removed": true}).to_string())
    } else {
        Ok(format!("Removed agent profile {alias}"))
    }
}

fn validate_alias(value: &str) -> Result<String, AideMemoError> {
    let value = value.trim();
    if value.is_empty()
        || !value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
    {
        return Err(AideMemoError::InvalidInput(
            "installation alias must use letters, digits, '.', '-', or '_'".to_string(),
        ));
    }
    Ok(value.to_string())
}

fn normalise_agent(value: &str) -> Result<String, AideMemoError> {
    let value = value.trim().to_ascii_lowercase();
    match value.as_str() {
        "codex" | "claude" | "gemini" | "opencode" | "pi" | "copilot" | "crush" | "vibe"
        | "manual" => Ok(value),
        _ => Err(AideMemoError::InvalidInput(
            "--agent must be codex, claude, gemini, opencode, pi, copilot, crush, vibe, or manual"
                .to_string(),
        )),
    }
}

fn normalise_rex_mode(value: Option<String>) -> Result<Option<String>, AideMemoError> {
    let Some(value) = clean_optional(value) else {
        return Ok(None);
    };
    let normalized = value.to_ascii_lowercase();
    match normalized.as_str() {
        "direct" | "window" | "split" | "wake" => Ok(Some(normalized)),
        _ => Err(AideMemoError::InvalidInput(format!(
            "--rex-mode must be direct, window, split, or wake, got {value:?}"
        ))),
    }
}

fn normalise_env_policy(value: &str) -> Result<String, AideMemoError> {
    let value = value.trim().to_ascii_lowercase();
    match value.as_str() {
        "core" | "all" => Ok(value),
        _ => Err(AideMemoError::InvalidInput(
            "--env-policy must be core or all".to_string(),
        )),
    }
}

fn clean_optional(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn validate_optional_dir(
    label: &str,
    value: Option<String>,
) -> Result<Option<String>, AideMemoError> {
    let Some(value) = clean_optional(value) else {
        return Ok(None);
    };
    let path = Path::new(&value);
    if !path.is_dir() {
        return Err(AideMemoError::InvalidInput(format!(
            "{label} must name an existing directory: {value}"
        )));
    }
    Ok(Some(value))
}

fn validate_env_names(values: Vec<String>) -> Result<Vec<String>, AideMemoError> {
    let mut out = Vec::new();
    for value in values {
        let value = value.trim();
        let valid = !value.is_empty()
            && value.chars().enumerate().all(|(index, ch)| {
                ch == '_' || ch.is_ascii_alphanumeric() && (index > 0 || !ch.is_ascii_digit())
            });
        if !valid {
            return Err(AideMemoError::InvalidInput(format!(
                "--pass-env expects an environment variable name, got {value:?}"
            )));
        }
        if !out.iter().any(|existing| existing == value) {
            out.push(value.to_string());
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_aliases_and_env_names() {
        assert_eq!(validate_alias("codex-two").unwrap(), "codex-two");
        assert!(validate_alias("codex two").is_err());
        assert_eq!(
            validate_env_names(vec!["OPENAI_API_KEY".to_string()]).unwrap(),
            vec!["OPENAI_API_KEY"]
        );
        assert_eq!(normalise_agent("manual").unwrap(), "manual");
        assert!(validate_env_names(vec!["1BAD".to_string()]).is_err());
    }

    #[test]
    fn normalises_all_supported_agents_and_rejects_unknown() {
        for agent in [
            "codex", "claude", "gemini", "opencode", "pi", "copilot", "crush", "vibe", "manual",
        ] {
            assert_eq!(
                normalise_agent(&format!("  {} ", agent.to_ascii_uppercase())).unwrap(),
                agent
            );
        }
        assert!(normalise_agent("unknown-agent").is_err());
    }

    #[test]
    fn validates_rex_modes_and_parses_rex_flags() {
        for mode in ["direct", "window", "split", "wake"] {
            assert_eq!(
                normalise_rex_mode(Some(format!(" {} ", mode.to_ascii_uppercase())))
                    .unwrap()
                    .as_deref(),
                Some(mode)
            );
        }
        assert_eq!(normalise_rex_mode(None).unwrap(), None);
        assert_eq!(normalise_rex_mode(Some("   ".to_string())).unwrap(), None);
        assert!(normalise_rex_mode(Some("tab".to_string())).is_err());

        let parsed = installation_subcommands("type", "home")
            .to_options()
            .run_inner(&[
                "add",
                "--type",
                "gemini",
                "--rex-block",
                "blk-42",
                "--rex-host",
                "studio",
                "--rex-mode",
                "split",
                "gemini-main",
            ])
            .expect("parse agent add with rex flags");
        match parsed {
            InstallationSub::Add(args) => {
                assert_eq!(args.agent, "gemini");
                assert_eq!(args.rex_block.as_deref(), Some("blk-42"));
                assert_eq!(args.rex_host.as_deref(), Some("studio"));
                assert_eq!(args.rex_mode.as_deref(), Some("split"));
                assert_eq!(args.alias, "gemini-main");
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }
}
