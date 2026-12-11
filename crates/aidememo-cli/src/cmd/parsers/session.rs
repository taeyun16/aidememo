//! Parser definitions for `aidememo session ...` subcommands.

use bpaf::*;
use std::path::PathBuf;

use super::{limit_opt, source_id_opt};
use crate::cmd::Command;

#[derive(Debug, Clone, Bpaf)]
pub struct SessionHandoffArgs {
    /// Write the Markdown handoff packet to PATH instead of stdout
    #[bpaf(long("output"), short('o'), argument("PATH"))]
    pub output: Option<PathBuf>,
    #[bpaf(external(limit_opt))]
    pub limit: Option<usize>,
    /// Include superseded facts for historical/audit handoffs
    #[bpaf(long("include-superseded"), switch)]
    pub include_superseded: bool,
    #[bpaf(external(source_id_opt))]
    pub source_id: Option<String>,
    /// Sending account/installation alias; falls back to AIDEMEMO_ACTOR_ID
    #[bpaf(long("from-actor"), argument("ACTOR_ID"))]
    pub from_actor: Option<String>,
    /// Producing route shorthand AGENT[/PROFILE], e.g. codex/coding
    #[bpaf(long("from"), argument("AGENT[/PROFILE]"))]
    pub from_route: Option<String>,
    /// Receiving route shorthand AGENT[/PROFILE], e.g. hermes/reviewer
    #[bpaf(long("to"), argument("AGENT[/PROFILE]"))]
    pub to_route: Option<String>,
    /// Producing agent, e.g. codex or hermes
    #[bpaf(long("from-agent"), argument("AGENT"))]
    pub from_agent: Option<String>,
    /// Producing agent profile, e.g. coding
    #[bpaf(long("from-profile"), argument("PROFILE"))]
    pub from_profile: Option<String>,
    /// Receiving agent, e.g. claude-code or hermes
    #[bpaf(long("to-agent"), argument("AGENT"))]
    pub to_agent: Option<String>,
    /// Receiving agent profile, e.g. reviewer
    #[bpaf(long("to-profile"), argument("PROFILE"))]
    pub to_profile: Option<String>,
    /// Receiving account/installation alias, e.g. codex-two
    #[bpaf(long("to-actor"), argument("ACTOR_ID"))]
    pub to_actor: Option<String>,
    /// Explicit next objective for the receiving agent
    #[bpaf(long("focus"), argument("TEXT"))]
    pub focus: Option<String>,
    /// Observable completion condition for the receiving agent
    #[bpaf(long("done-when"), argument("TEXT"))]
    pub done_when: Option<String>,
    /// Persist a pending assignment for --to-actor; default remains read-only preview
    #[bpaf(long("dispatch"), switch)]
    pub dispatch: bool,
    #[bpaf(positional("SESSION"))]
    pub session: Option<String>,
}

#[derive(Debug, Clone, Bpaf)]
pub enum SessionSub {
    /// Return one envelope: stats + pinned + recent + top entities + open issues
    #[bpaf(command("start"))]
    Start {
        /// Max pinned facts to surface (default 20)
        #[bpaf(long("pinned-limit"), argument("N"))]
        pinned_limit: Option<usize>,
        /// Max recent facts to surface (default 10)
        #[bpaf(long("recent-limit"), argument("N"))]
        recent_limit: Option<usize>,
        /// Lookback window for recent facts (default 7)
        #[bpaf(long("recent-days"), argument("DAYS"))]
        recent_days: Option<u64>,
        /// Max top-entities to surface (default 10)
        #[bpaf(long("top-entities"), argument("N"))]
        top_entities_limit: Option<usize>,
        #[bpaf(external(source_id_opt))]
        source_id: Option<String>,
    },
    /// Create a tracked session entity for TOPIC and print `export AIDEMEMO_SESSION_ID=...`
    #[bpaf(command("new"))]
    New {
        #[bpaf(external(source_id_opt))]
        source_id: Option<String>,
        #[bpaf(positional("TOPIC"))]
        topic: String,
    },
    /// Show the current session entity (per AIDEMEMO_SESSION_ID env)
    #[bpaf(command("current"))]
    Current {
        #[bpaf(external(source_id_opt))]
        source_id: Option<String>,
    },
    /// Validate an existing tracked session and print shell exports
    #[bpaf(command("resume"))]
    Resume {
        #[bpaf(external(source_id_opt))]
        source_id: Option<String>,
        #[bpaf(positional("SESSION"))]
        session: String,
    },
    /// List recent session entities (entity_type=session)
    #[bpaf(command("list"))]
    List {
        /// Max sessions to return (default 20)
        #[bpaf(long("limit"), argument("N"))]
        limit: Option<usize>,
        #[bpaf(external(source_id_opt))]
        source_id: Option<String>,
    },
    /// Export a tracked session as Markdown plus a Mermaid fact graph
    #[bpaf(command("canvas"))]
    Canvas {
        /// Write the Markdown canvas to PATH instead of stdout
        #[bpaf(long("output"), short('o'), argument("PATH"))]
        output: Option<PathBuf>,
        #[bpaf(external(limit_opt))]
        limit: Option<usize>,
        /// Include facts superseded after the session was recorded
        #[bpaf(long("include-superseded"), switch)]
        include_superseded: bool,
        #[bpaf(external(source_id_opt))]
        source_id: Option<String>,
        #[bpaf(positional("SESSION"))]
        session: Option<String>,
    },
    /// Export a bounded, evidence-linked packet that another coding agent or Hermes profile can resume
    #[bpaf(command("handoff"))]
    Handoff(#[bpaf(external(boxed_session_handoff))] Box<SessionHandoffArgs>),
}

fn boxed_session_handoff() -> impl Parser<Box<SessionHandoffArgs>> {
    session_handoff_args().map(Box::new)
}

pub(super) fn session_command() -> impl Parser<Command> {
    session_sub()
        .map(Command::Session)
        .to_options()
        .command("session")
        .help("Agent session helpers: warmup envelope + tracked sessions")
}
