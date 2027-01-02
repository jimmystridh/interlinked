//! A turn can end with its process instead of a result. Its Harness already
//! holds the prompt, so the Session offers to resume instead of queueing it again.
use crate::catalog::{Entry, SessionKey};
use crate::conversation::Composer;
use crate::state::App;
use crate::workspace::{Draft, Record};

const RESUME: &str = "resume";

impl Record {
    pub fn unfinished(&self) -> bool {
        self.job.is_none() && (self.active.is_some() || self.accepted.is_some())
    }

    /// Only a turn its Harness took on can be resumed. Any other prompt stays
    /// in `active` for the caller to hand back.
    pub fn interrupt(&mut self) {
        let activity = self.activity.take();
        if activity.is_none() && self.accepted.is_none() {
            return;
        }
        let working = !self.parent_replied || activity.is_some_and(|a| !a.tasks.is_empty());
        let active = self.active.take().filter(|_| working);
        if let Some(prompt) = self.accepted.take().or(active) {
            self.interrupted = Some(prompt);
        }
    }
}

/// Plan mode and questions are read-only, so what continues them must be too.
fn continuation(interrupted: &Draft) -> Draft {
    if crate::questions::requested(interrupted) {
        return interrupted.clone();
    }
    Draft {
        text: RESUME.into(),
        plan: interrupted.plan,
        ..Default::default()
    }
}

impl Composer {
    pub fn hand_back(&mut self, prompt: Draft) {
        if self.record.queue.is_empty() && self.record.draft.empty() && self.draft.text.is_empty() {
            self.record.draft = prompt;
            self.reset_edit();
        } else {
            self.record.queue.push_front(prompt);
        }
    }

    pub fn can_resume(&self) -> bool {
        self.record.interrupted.is_some() && !self.running() && self.record.start.is_none()
    }
}

impl App {
    /// Sessions nobody has opened since the restart need the offer as well.
    pub fn recover_interrupted(&mut self) {
        let unfinished: Vec<_> = self
            .catalog
            .live()
            .entries()
            .map(Entry::key)
            .filter(|key| {
                !self.composers.contains_key(key)
                    && self
                        .work
                        .records
                        .get(&key.row_key())
                        .is_some_and(Record::unfinished)
            })
            .collect();
        for key in &unfinished {
            self.ensure_composer(key);
        }
        let interrupted: Vec<_> = unfinished
            .into_iter()
            .filter(|key| self.interrupted(key))
            .collect();
        match interrupted.as_slice() {
            [] => {}
            [key] => {
                let title = self.catalog.any(key).map(|e| e.title.clone());
                self.session_toast(key, "Session interrupted", title, false);
            }
            several => self.toast(
                &format!("{} sessions interrupted", several.len()),
                Some("Open Activity to resume them.".into()),
                false,
            ),
        }
    }

    pub fn interrupted(&self, key: &SessionKey) -> bool {
        self.composers
            .get(key)
            .is_some_and(|c| c.record.interrupted.is_some())
    }

    pub fn needs_input(&self, key: &SessionKey) -> bool {
        self.pending_input(key).is_some()
            || self.interrupted(key)
                && self.computers.reachable(key)
                && self.catalog.live().get(key).is_some()
    }

    /// Continues ahead of the queue, which follows once the turn completes.
    pub fn resume_interrupted(&mut self, key: &SessionKey) -> bool {
        let Some(c) = self.composers.get_mut(key).filter(|c| c.can_resume()) else {
            return false;
        };
        let Some(interrupted) = c.record.interrupted.take() else {
            return false;
        };
        let paused = std::mem::replace(&mut c.paused, false);
        c.record.queue.push_front(continuation(&interrupted));
        self.dispatch(key, true, false);
        let started = self.running(key);
        if let Some(c) = self.composers.get_mut(key).filter(|_| !started) {
            c.record.queue.pop_front();
            c.record.interrupted = Some(interrupted);
            c.paused = paused;
            self.save_draft(key);
        }
        started
    }

    pub fn resume_queue(&mut self, key: &SessionKey) {
        if self.interrupted(key) {
            self.resume_interrupted(key);
            return;
        }
        if let Some(c) = self.composers.get_mut(key) {
            c.paused = false;
        }
        self.drain_queues();
    }

    pub fn dismiss_interrupted(&mut self, key: &SessionKey) {
        if let Some(c) = self.composers.get_mut(key) {
            c.record.interrupted = None;
            self.save_draft(key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{demo_app, runner::Activity, runner::Update, scenes, workspace::Mode};
    use agent_history_lib::Blocker;

    const LOST: &str = "The worker exited unexpectedly. Check the transcript before retrying.";

    fn message(text: &str) -> Draft {
        Draft {
            text: text.into(),
            ..Default::default()
        }
    }

    fn queued(c: &Composer) -> Vec<&str> {
        c.record.queue.iter().map(|d| d.text.as_str()).collect()
    }

    fn prompt(c: &Composer) -> Option<&str> {
        c.record.interrupted.as_ref().map(|d| d.text.as_str())
    }

    /// A Session with a running turn and one queued message.
    fn working(text: &str) -> (App, SessionKey) {
        let mut s = demo_app(false);
        scenes::open(&mut s, "Fix flaky webhook");
        let key = s.selected.clone().unwrap();
        for text in [text, "second"] {
            s.insert_text(&key, text);
            s.send_prompt(&key);
        }
        s.composers.get_mut(&key).unwrap().record.activity = Some(Activity::default());
        s.save_draft(&key);
        (s, key)
    }

    fn restart(s: &mut App, key: &SessionKey) {
        s.composers.remove(key);
        s.recover_interrupted();
    }

    #[test]
    fn a_crash_offers_to_resume_and_leaves_the_running_prompt_out_of_the_queue() {
        let (mut s, key) = working("first");
        restart(&mut s, &key);
        let c = &s.composers[&key];
        assert_eq!(prompt(c), Some("first"));
        assert_eq!(queued(c), ["second"]);
        assert!(c.paused && c.error.is_none() && c.record.active.is_none());
        assert_eq!(s.toasts.last().unwrap().session.as_ref(), Some(&key));
        assert!(s.needs_input(&key));
        let saved = &s.work.records[&key.row_key()];
        assert!(saved.active.is_none() && saved.interrupted.is_some());

        restart(&mut s, &key);
        s.ensure_composer(&key);
        assert_eq!(prompt(&s.composers[&key]), Some("first"));
        assert_eq!(s.toasts.len(), 1);
    }

    #[test]
    fn resuming_runs_ahead_of_the_queue_which_then_continues() {
        for from_queue in [false, true] {
            let (mut s, key) = working("first");
            restart(&mut s, &key);
            if from_queue {
                s.resume_queue(&key);
            } else {
                assert!(s.resume_interrupted(&key));
            }
            let c = &s.composers[&key];
            assert_eq!(c.record.active.as_ref().unwrap().text, RESUME);
            assert_eq!(queued(c), ["second"]);
            assert!(c.record.interrupted.is_none() && !c.paused);
            let generation = c.generation;
            s.turn_update(key.clone(), generation, Update::Finished(Ok(())));
            let c = &s.composers[&key];
            assert_eq!(c.record.active.as_ref().unwrap().text, "second");
            assert!(c.record.queue.is_empty());
        }
    }

    #[test]
    fn a_blocked_resume_keeps_the_offer_and_the_queue() {
        let (mut s, key) = working("first");
        restart(&mut s, &key);
        s.blockers
            .insert(key.clone(), Some(Blocker::OpenIn("Claude Code")));
        assert!(!s.resume_interrupted(&key));
        let c = &s.composers[&key];
        assert_eq!(prompt(c), Some("first"));
        assert_eq!(queued(c), ["second"]);
        assert!(c.paused && !c.running());
    }

    #[test]
    fn dismissing_leaves_the_queue_paused() {
        let (mut s, key) = working("first");
        restart(&mut s, &key);
        s.dismiss_interrupted(&key);
        let c = &s.composers[&key];
        assert!(c.record.interrupted.is_none() && c.paused && !c.running());
        assert_eq!(queued(c), ["second"]);
        assert!(!s.needs_input(&key));
    }

    #[test]
    fn a_prompt_the_harness_never_took_on_is_handed_back() {
        let (mut s, key) = working("first");
        s.composers.get_mut(&key).unwrap().record.activity = None;
        s.save_draft(&key);
        restart(&mut s, &key);
        let c = &s.composers[&key];
        assert_eq!(queued(c), ["first", "second"]);
        assert!(c.paused && c.error.is_some() && c.record.interrupted.is_none());

        let c = Composer::restore(
            Record {
                active: Some(message("first")),
                ..Default::default()
            },
            None,
        );
        assert_eq!(c.draft.text, "first");
        assert!(c.record.queue.is_empty() && !c.paused);
    }

    #[test]
    fn an_accepted_follow_up_or_background_work_also_counts_as_interrupted() {
        let replied = |activity, accepted| {
            let mut record = Record {
                parent_replied: true,
                active: Some(message("first")),
                activity: Some(activity),
                accepted,
                ..Default::default()
            };
            record.interrupt();
            assert!(record.active.is_none() && record.accepted.is_none());
            record.interrupted.map(|d| d.text)
        };
        let busy = Activity {
            tasks: vec![Default::default()],
            ..Default::default()
        };
        assert_eq!(replied(Default::default(), None), None);
        assert_eq!(replied(busy, None).as_deref(), Some("first"));
        assert_eq!(
            replied(Default::default(), Some(message("and then"))).as_deref(),
            Some("and then")
        );
    }

    #[test]
    fn a_lost_worker_interrupts_while_a_reported_failure_hands_the_prompt_back() {
        for (error, offered, waiting) in [
            (LOST, Some("first"), vec!["second"]),
            ("offline", None, vec!["first", "second"]),
        ] {
            let (mut s, key) = working("first");
            let generation = s.composers[&key].generation;
            s.turn_update(key.clone(), generation, Update::Finished(Err(error.into())));
            let c = &s.composers[&key];
            assert_eq!(prompt(c), offered);
            assert_eq!(queued(c), waiting);
            assert!(c.paused && c.error.is_some() == offered.is_none());
        }
    }

    #[test]
    fn read_only_turns_resume_read_only() {
        let (mut s, key) = working("first");
        let question = message(&crate::questions::request("Which cache?"));
        let plan = Draft {
            plan: true,
            ..message("plan it")
        };
        for (interrupted, sent) in [(plan, RESUME), (question.clone(), &question.text)] {
            let c = s.composers.get_mut(&key).unwrap();
            c.cancel = None;
            c.record.mode = Mode::Full;
            c.record.interrupted = Some(interrupted);
            assert!(s.resume_interrupted(&key));
            let record = &s.composers[&key].record;
            assert_eq!(record.active.as_ref().unwrap().text, sent);
            assert_eq!(record.turn_mode, Some(Mode::ReadOnly));
        }
    }

    #[test]
    fn sending_something_else_withdraws_the_offer() {
        let (mut s, key) = working("first");
        s.composers.get_mut(&key).unwrap().record.queue.clear();
        s.save_draft(&key);
        restart(&mut s, &key);
        s.insert_text(&key, "start over");
        s.send_prompt(&key);
        let c = &s.composers[&key];
        assert!(c.running() && c.record.interrupted.is_none());
    }

    #[test]
    fn allowing_a_retry_of_a_handoff_hands_the_prompt_back() {
        let (mut s, key) = working("first");
        s.composers.get_mut(&key).unwrap().record.queue.clear();
        s.save_draft(&key);
        restart(&mut s, &key);
        let c = s.composers.get_mut(&key).unwrap();
        c.record.linking = Some(SessionKey {
            harness: agent_history_lib::Harness::Codex,
            id: "never-appeared".into(),
        });
        s.recover_delivery(&key);
        let c = &s.composers[&key];
        assert!(c.record.interrupted.is_none());
        assert_eq!(c.draft.text, "first");
    }

    #[test]
    fn the_offer_is_a_row_above_the_composer() {
        let mut rt = rune::App::new(crate::spec(|| {
            let (mut s, key) = working("first");
            restart(&mut s, &key);
            s
        }))
        .headless_runtime((1280., 820.), rune::Env::new(true, 1.));
        let key = rt.state.selected.clone().unwrap();
        for _ in 0..28 {
            rt.frame(1. / 60.);
        }
        rune::motion_gate::Run::tap(&mut rt, "resume-interrupted");
        rt.frame(1. / 60.);
        assert!(!rt.state.interrupted(&key));
        assert!(rt.state.composers[&key].generation > 0);
    }
}
