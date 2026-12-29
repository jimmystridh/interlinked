use agent_history_lib::{AgentHistory, Harness};
use anyhow::{ensure, Result};
use clap::Args;

use crate::models::ClaudeArchiveMigrationOutput;

#[derive(Debug, Args)]
pub struct MigrateClaudeArchivesArgs {
    /// Migrate the listed sessions. Without this flag, no files change.
    #[arg(long)]
    pub apply: bool,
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
    let ids = history.migrate_claude_archives(args.apply)?;
    Ok(ClaudeArchiveMigrationOutput {
        dry_run: !args.apply,
        total: ids.len(),
        ids,
    })
}
