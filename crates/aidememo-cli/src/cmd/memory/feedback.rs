//! `aidememo feedback` — record feedback for a search result.

use bpaf::*;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::cmd::Command;
use aidememo_core::{AideMemo, AideMemoError, Config, SearchFeedback};

#[derive(Debug, Clone, Bpaf)]
pub struct FeedbackSub {
    /// Mark feedback as helpful
    #[bpaf(long("helpful"), switch)]
    pub helpful: bool,
    /// Mark feedback as not helpful
    #[bpaf(long("not-helpful"), switch)]
    pub not_helpful: bool,
    /// Search session ID
    #[bpaf(positional("SESSION_ID"))]
    pub session_id: String,
    /// Fact ID from the search result
    #[bpaf(positional("FACT_ID"))]
    pub fact_id: String,
}

pub fn feedback_command() -> impl Parser<Command> {
    feedback_sub()
        .map(Command::Feedback)
        .to_options()
        .command("feedback")
        .help("Record search result feedback")
}

pub fn run_feedback(
    store_path: &Path,
    config: Config,
    sub: FeedbackSub,
) -> Result<String, AideMemoError> {
    if sub.helpful == sub.not_helpful {
        return Err(AideMemoError::InvalidInput(
            "Specify exactly one of --helpful or --not-helpful".to_string(),
        ));
    }

    let fact_id = aidememo_core::FactId(
        aidememo_core::ulid::Ulid::from_string(&sub.fact_id).map_err(|_| {
            AideMemoError::InvalidInput(format!("Invalid fact ID: {}", sub.fact_id))
        })?,
    );

    let feedback = SearchFeedback {
        session_id: sub.session_id.clone(),
        fact_id,
        helpful: sub.helpful,
        timestamp: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| AideMemoError::Internal(format!("system clock error: {}", e)))?
            .as_millis() as u64,
    };

    let wiki = AideMemo::open(store_path, config)?;
    wiki.search_feedback_add(&feedback)?;

    Ok(format!(
        "Recorded {} feedback for session {} fact {}",
        if sub.helpful {
            "helpful"
        } else {
            "not helpful"
        },
        sub.session_id,
        sub.fact_id
    ))
}
