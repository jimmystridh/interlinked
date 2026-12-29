use agent_history_lib::{archive_root_dir, ClaudeDesktop, HistoryRoots};
use notify::{RecursiveMode, Watcher};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::thread;

fn watched_directories(roots: &HistoryRoots) -> Vec<PathBuf> {
    [
        roots.claude_projects.clone(),
        archive_root_dir(&roots.claude_projects),
        ClaudeDesktop::at(roots.claude_desktop.clone()).code_dir(),
    ]
    .into_iter()
    .filter(|dir| dir.is_dir())
    .collect()
}

pub(crate) fn spawn_project_watcher(roots: &HistoryRoots) -> Option<Receiver<Vec<PathBuf>>> {
    let directories = watched_directories(roots);
    if directories.is_empty() {
        return None;
    }

    let (ping_tx, ping_rx) = mpsc::channel();
    thread::spawn(move || {
        let (txn, rxn) = mpsc::channel::<Result<notify::Event, notify::Error>>();
        let mut watcher =
            notify::recommended_watcher(move |res: Result<notify::Event, notify::Error>| {
                let _ = txn.send(res);
            })
            .ok();
        if let Some(watcher) = watcher.as_mut() {
            for directory in directories {
                let _ = watcher.watch(&directory, RecursiveMode::Recursive);
            }
            for event in rxn.into_iter().flatten() {
                if !event.kind.is_access() && ping_tx.send(event.paths).is_err() {
                    break;
                }
            }
        }
    });

    Some(ping_rx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_records_are_watched_even_without_a_separate_archive() {
        let home = tempfile::tempdir().unwrap();
        let roots = HistoryRoots::under_home(home.path());
        let records = ClaudeDesktop::at(roots.claude_desktop.clone()).code_dir();
        std::fs::create_dir_all(&records).unwrap();
        assert_eq!(watched_directories(&roots), std::slice::from_ref(&records));
        std::fs::create_dir_all(&roots.claude_projects).unwrap();
        assert_eq!(
            watched_directories(&roots),
            [roots.claude_projects, records]
        );
    }
}
