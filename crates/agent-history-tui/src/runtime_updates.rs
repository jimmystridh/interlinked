use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use crate::app::{spawn_full_refresh, spawn_list_search, App};

pub(crate) fn process_background_updates(app: &mut App) -> bool {
    let mut needs_redraw = false;

    needs_redraw |= apply_sort_result(app);
    needs_redraw |= apply_list_search_result(app);
    needs_redraw |= apply_full_refresh_result(app);
    needs_redraw |= apply_first_message_results(app);
    needs_redraw |= handle_fs_refresh(app);
    needs_redraw |= app.semantic.apply_events() && app.modals.show_settings;

    needs_redraw
}

enum WorkerPoll<T> {
    Idle,
    Pending,
    Ready(T),
    Disconnected,
}

fn poll_worker_result<T>(
    receiver: &mut Option<Receiver<T>>,
    in_progress: &mut bool,
) -> WorkerPoll<T> {
    let Some(rx) = receiver.as_ref() else {
        return WorkerPoll::Idle;
    };

    let poll_result = rx.try_recv();
    match poll_result {
        Ok(value) => {
            *receiver = None;
            *in_progress = false;
            WorkerPoll::Ready(value)
        }
        Err(TryRecvError::Empty) => WorkerPoll::Pending,
        Err(TryRecvError::Disconnected) => {
            *receiver = None;
            *in_progress = false;
            WorkerPoll::Disconnected
        }
    }
}

fn apply_sort_result(app: &mut App) -> bool {
    match poll_worker_result(
        &mut app.workers.sort_rx,
        &mut app.workers.sorting_in_progress,
    ) {
        WorkerPoll::Ready(result) if result.generation == app.workers.sort_generation => {
            app.apply_sorted_rows(result.value);
            true
        }
        WorkerPoll::Ready(_) => false,
        WorkerPoll::Disconnected => true,
        WorkerPoll::Idle | WorkerPoll::Pending => false,
    }
}

fn apply_list_search_result(app: &mut App) -> bool {
    match poll_worker_result(
        &mut app.workers.list_search_rx,
        &mut app.workers.list_search_in_progress,
    ) {
        WorkerPoll::Ready(result) if result.generation == app.workers.list_search_generation => {
            app.apply_list_search_rows(result.value);
            true
        }
        WorkerPoll::Ready(_) => false,
        WorkerPoll::Disconnected => true,
        WorkerPoll::Idle | WorkerPoll::Pending => false,
    }
}

fn apply_full_refresh_result(app: &mut App) -> bool {
    match poll_worker_result(
        &mut app.workers.update_rx,
        &mut app.workers.updating_in_progress,
    ) {
        WorkerPoll::Ready(result) if result.generation == app.workers.update_generation => {
            if app.apply_full_refresh_rows(result.value) {
                spawn_list_search(app);
            }
            true
        }
        WorkerPoll::Ready(_) => false,
        WorkerPoll::Disconnected => true,
        WorkerPoll::Idle | WorkerPoll::Pending => false,
    }
}

fn apply_first_message_results(app: &mut App) -> bool {
    let results = app.drain_first_message_results();
    let needs_redraw = !results.is_empty();
    for result in results {
        app.apply_first_message_result(result);
    }
    needs_redraw
}

fn handle_fs_refresh(app: &mut App) -> bool {
    if let Some(prx) = &app.workers.fs_ping_rx {
        let renamed = app
            .workers
            .last_renamed
            .as_ref()
            .filter(|(_, when)| when.elapsed() < Duration::from_secs(2))
            .map(|(path, _)| path);
        for paths in prx.try_iter() {
            if paths.iter().any(|path| Some(path) != renamed) {
                app.workers.fs_debounce_until = Some(Instant::now() + Duration::from_millis(500));
            }
        }
    }

    if let Some(debounce_until) = app.workers.fs_debounce_until {
        if Instant::now() >= debounce_until && !app.workers.updating_in_progress {
            app.workers.fs_debounce_until = None;
            spawn_full_refresh(app);
            return true;
        }
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_history_lib::{ClaudeDesktop, HistoryRoots};
    use std::{fs, sync::mpsc};

    #[test]
    fn a_code_record_change_refreshes_the_archive_even_during_a_rename() {
        let home = tempfile::tempdir().unwrap();
        let roots = HistoryRoots::under_home(home.path());
        let project = roots.claude_projects.join("-repo");
        fs::create_dir_all(&project).unwrap();
        let transcript = project.join("session.jsonl");
        fs::write(
            &transcript,
            r#"{"type":"user","cwd":"/repo","message":{"role":"user","content":"Hello"}}"#,
        )
        .unwrap();
        let directory = ClaudeDesktop::at(roots.claude_desktop.clone())
            .code_dir()
            .join("account/org");
        fs::create_dir_all(&directory).unwrap();
        let record = directory.join("local_one.json");
        fs::write(&record, r#"{"cliSessionId":"session","isArchived":true}"#).unwrap();
        let mut app = App::new_with_roots(roots).unwrap();
        let (tx, rx) = mpsc::channel();
        app.workers.fs_ping_rx = Some(rx);
        app.toggle_archive_view();
        assert_eq!(app.list.all_rows.len(), 1);

        fs::write(&record, r#"{"cliSessionId":"session","isArchived":false}"#).unwrap();
        app.workers.last_renamed = Some((transcript.clone(), Instant::now()));
        tx.send(vec![transcript, record]).unwrap();
        handle_fs_refresh(&mut app);
        assert!(app.workers.fs_debounce_until.is_some());
        app.workers.fs_debounce_until = Some(Instant::now());
        assert!(handle_fs_refresh(&mut app));
        let refresh = app
            .workers
            .update_rx
            .take()
            .unwrap()
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert_eq!(refresh.generation, app.workers.update_generation);
        assert!(refresh.value.is_empty());
    }
}
