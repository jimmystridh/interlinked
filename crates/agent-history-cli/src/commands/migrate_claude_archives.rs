use agent_history_lib::{AgentHistory, Harness};
use anyhow::{ensure, Result};
use clap::Args;

use crate::models::ClaudeArchiveMigrationOutput;

#[derive(Debug, Args)]
pub struct MigrateClaudeArchivesArgs {
    /// Back up and migrate the listed sessions. Omit to preview without changes.
    /// Claude Code's retention rules apply to migrated transcripts.
    #[arg(long)]
    pub apply: bool,

    /// Allow a verified continuation or metadata-only file in the same project
    /// to be joined to the archived session with the same ID.
    #[arg(long)]
    pub join_continuations: bool,
}

pub fn execute(
    history: &AgentHistory,
    filter: Option<Harness>,
    args: &MigrateClaudeArchivesArgs,
) -> Result<ClaudeArchiveMigrationOutput> {
    ensure!(
        matches!(filter, None | Some(Harness::Claude)),
        "migrate-claude-archives only supports -H claude"
    );
    let ids = history.migrate_claude_archives_with_options(args.apply, args.join_continuations)?;
    Ok(ClaudeArchiveMigrationOutput {
        dry_run: !args.apply,
        total: ids.len(),
        ids,
    })
}
