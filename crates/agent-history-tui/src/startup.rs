use agent_history_lib::fixtures::build_fixture_home;
use agent_history_lib::{
    export_html, sort_conversations_by_earliest, AgentHistory, ConversationMeta, Harness,
    HistoryRoots, SessionKind,
};
use anyhow::Result;
use std::path::PathBuf;
use tempfile::TempDir;

use crate::shell_integration::print_shell_init;

pub(crate) struct StartupContext {
    pub(crate) demo_temp_dir: Option<TempDir>,
    pub(crate) roots: HistoryRoots,
}

pub(crate) fn prepare_startup(args: &[String]) -> Result<Option<StartupContext>> {
    let startup_args = StartupArgs::parse(args);

    if startup_args.init_requested {
        if let Some(shell) = startup_args.init_shell.as_deref() {
            print_shell_init(shell);
            return Ok(None);
        }

        eprintln!("Usage: agent-history init <shell>");
        eprintln!("Supported shells: zsh, bash, fish");
        std::process::exit(1);
    }

    let (demo_temp_dir, base_roots) = if startup_args.demo {
        let temp_dir = tempfile::Builder::new()
            .prefix("agent-history-demo-")
            .tempdir()?;
        let roots = build_fixture_home(temp_dir.path(), chrono::Utc::now().timestamp_millis())?;
        (Some(temp_dir), roots)
    } else {
        (None, HistoryRoots::discover())
    };

    let claude_projects = startup_args
        .projects_override(None)
        .unwrap_or_else(|| base_roots.claude_projects.clone());
    let roots = base_roots.with_projects_dir(claude_projects);

    if let Some(command) = startup_args.command {
        run_command(&AgentHistory::with_roots(roots), command)?;
        return Ok(None);
    }

    Ok(Some(StartupContext {
        demo_temp_dir,
        roots,
    }))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StartupArgs {
    init_requested: bool,
    init_shell: Option<String>,
    demo: bool,
    projects_dir: Option<PathBuf>,
    command: Option<StartupCommand>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum StartupCommand {
    OldestPath,
    Oldest,
    ExportOldest,
    ExportId(String),
}

impl StartupArgs {
    fn parse(args: &[String]) -> Self {
        let init_index = args.iter().position(|arg| arg == "init");
        let projects_dir = parse_projects_dir(args);

        Self {
            init_requested: init_index.is_some(),
            init_shell: init_index.and_then(|idx| args.get(idx + 1).cloned()),
            demo: args.iter().any(|arg| arg == "--demo"),
            projects_dir,
            command: parse_startup_command(args),
        }
    }

    fn projects_override(&self, default_override: Option<PathBuf>) -> Option<PathBuf> {
        self.projects_dir.clone().or(default_override)
    }
}

fn parse_projects_dir(args: &[String]) -> Option<PathBuf> {
    let mut projects_dir = None;
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--projects-dir" && i + 1 < args.len() {
            projects_dir = Some(PathBuf::from(args[i + 1].clone()));
            i += 1;
        }
        i += 1;
    }
    projects_dir
}

fn parse_startup_command(args: &[String]) -> Option<StartupCommand> {
    if args.iter().any(|arg| arg == "--oldest-path") {
        return Some(StartupCommand::OldestPath);
    }

    if args.iter().any(|arg| arg == "--oldest") {
        return Some(StartupCommand::Oldest);
    }

    if args.iter().any(|arg| arg == "--export-oldest") {
        return Some(StartupCommand::ExportOldest);
    }

    args.iter()
        .position(|arg| arg == "--export-id")
        .and_then(|idx| args.get(idx + 1))
        .cloned()
        .map(StartupCommand::ExportId)
}

fn oldest_session(history: &AgentHistory) -> Option<ConversationMeta> {
    let mut list = history.list_sessions(Some(Harness::Claude));
    list.retain(|meta| meta.kind != SessionKind::Cowork);
    sort_conversations_by_earliest(&mut list);
    list.into_iter().next()
}

fn run_command(history: &AgentHistory, command: StartupCommand) -> Result<()> {
    let (meta, transcript) = match &command {
        StartupCommand::ExportId(id) => history.claude_reader().get_transcript_by_id(id)?,
        _ => {
            let Some(pick) = oldest_session(history) else {
                println!("No conversations found.");
                return Ok(());
            };
            if command == StartupCommand::OldestPath {
                println!("{}", pick.file.display());
                return Ok(());
            }
            history.get_meta_and_transcript(&pick.locator())?
        }
    };
    if command == StartupCommand::Oldest {
        let (_, lines) = crate::message_format::render_message_lines(&transcript, true, true);
        for line in lines {
            println!("{line}");
        }
    } else {
        let path = export_html(
            &std::env::current_dir()?.join("exports"),
            &meta.id,
            &meta.path.unwrap_or_default(),
            &transcript,
        )?;
        println!("Exported: {}", path.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn oldest_skips_terminal_archives_until_restored() {
        let home = tempfile::tempdir().unwrap();
        let roots = HistoryRoots::under_home(home.path());
        let project = roots.claude_projects.join("-repo");
        std::fs::create_dir_all(project.join("older")).unwrap();
        for (id, day) in [("older", "01"), ("newer", "02")] {
            std::fs::write(
                project.join(format!("{id}.jsonl")),
                format!(r#"{{"type":"user","timestamp":"2026-01-{day}T00:00:00Z","message":{{"role":"user","content":"Hello"}}}}"#),
            )
            .unwrap();
        }
        let marker = project.join("older/archived.json");
        std::fs::write(
            &marker,
            r#"{"archived":true,"at":"2026-12-30T01:00:00.000Z","by":"cli"}"#,
        )
        .unwrap();
        let history = AgentHistory::with_roots(roots);
        assert_eq!(oldest_session(&history).unwrap().id, "newer");
        std::fs::remove_file(marker).unwrap();
        assert_eq!(oldest_session(&history).unwrap().id, "older");
    }

    #[test]
    fn parser_captures_init_shell() {
        let parsed = StartupArgs::parse(&args(&["agent-history", "init", "zsh"]));

        assert!(parsed.init_requested);
        assert_eq!(parsed.init_shell.as_deref(), Some("zsh"));
    }

    #[test]
    fn parser_keeps_init_request_when_shell_is_missing() {
        let parsed = StartupArgs::parse(&args(&["agent-history", "init"]));

        assert!(parsed.init_requested);
        assert_eq!(parsed.init_shell, None);
    }

    #[test]
    fn parser_uses_last_projects_dir_flag() {
        let parsed = StartupArgs::parse(&args(&[
            "agent-history",
            "--projects-dir",
            "/tmp/one",
            "--projects-dir",
            "/tmp/two",
        ]));

        assert_eq!(parsed.projects_dir, Some(PathBuf::from("/tmp/two")));
    }

    #[test]
    fn explicit_projects_dir_overrides_demo_default() {
        let parsed = StartupArgs::parse(&args(&[
            "agent-history",
            "--demo",
            "--projects-dir",
            "/tmp/real",
        ]));

        assert!(parsed.demo);
        assert_eq!(
            parsed.projects_override(Some(PathBuf::from("/tmp/demo"))),
            Some(PathBuf::from("/tmp/real"))
        );
    }

    #[test]
    fn parser_preserves_startup_command_precedence() {
        let parsed = StartupArgs::parse(&args(&[
            "agent-history",
            "--export-id",
            "abc",
            "--oldest",
            "--oldest-path",
        ]));

        assert_eq!(parsed.command, Some(StartupCommand::OldestPath));
    }

    #[test]
    fn parser_ignores_export_id_without_value() {
        let parsed = StartupArgs::parse(&args(&["agent-history", "--export-id"]));

        assert_eq!(parsed.command, None);
    }
}
