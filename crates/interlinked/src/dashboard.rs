use std::collections::{HashMap, HashSet};
use std::thread;

use agent_history_lib::{AgentHistory, Harness, ProjectResolver, SessionScope, TokenUsage};

use crate::catalog::{self, PreviewCache};
use crate::state::App;
use crate::workers::{Message, Outbox};
use crate::workspace::Panel;

pub struct Sample {
    pub when: i64,
    pub harness: Harness,
    pub project: String,
    pub tokens: Option<TokenUsage>,
}

#[derive(Default)]
pub struct Dashboard {
    pub loading: bool,
    pub days: u32,
    pub by_project: bool,
    pub samples: Vec<Sample>,
}

#[derive(Default)]
pub struct Report {
    pub total: TokenUsage,
    pub measured: usize,
    pub skipped: usize,
    pub groups: Vec<(String, TokenUsage)>,
}

pub fn count(usage: TokenUsage) -> u64 {
    usage
        .input
        .saturating_add(usage.output)
        .saturating_add(usage.cached)
}

impl Dashboard {
    pub fn report(&self, now: i64) -> Report {
        let mut report = Report::default();
        let mut groups = HashMap::<String, TokenUsage>::new();
        let cutoff = now.saturating_sub(i64::from(self.days) * 86_400_000);
        for sample in &self.samples {
            if self.days != 0 && sample.when < cutoff {
                continue;
            }
            let Some(u) = sample.tokens.filter(|t| !t.is_empty()) else {
                report.skipped += 1;
                continue;
            };
            let name = if self.by_project {
                &sample.project
            } else {
                sample.harness.label()
            };
            groups.entry(name.to_owned()).or_default().add(u);
            report.total.add(u);
            report.measured += 1;
        }
        report.groups = groups.into_iter().collect();
        report
            .groups
            .sort_by_key(|(name, u)| (std::cmp::Reverse(count(*u)), name.clone()));
        report
    }
}

fn scan(history: &AgentHistory, out: &Outbox) {
    let resolver = ProjectResolver::new();
    let mut previews = PreviewCache::default();
    let mut seen = HashSet::new();
    let mut batch = Vec::new();
    for scope in [SessionScope::Live, SessionScope::Archive] {
        let mut entries = catalog::load(history, &resolver, &mut previews, scope);
        entries.sort_by_key(|e| std::cmp::Reverse(e.activity_ms));
        for e in entries {
            if !seen.insert(e.key()) {
                continue;
            }
            let tokens = history
                .get_transcript_for(&e.meta.locator())
                .ok()
                .and_then(|t| t.usage);
            batch.push(Sample {
                when: e.activity_ms,
                harness: e.meta.harness,
                project: e
                    .project
                    .path()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| e.project.name()),
                tokens,
            });
            if batch.len() == 32 && !out.send(Message::Usage(std::mem::take(&mut batch), false)) {
                return;
            }
        }
    }
    out.send(Message::Usage(batch, true));
}

impl App {
    pub fn show_dashboard(&mut self) {
        self.panel = Some(Panel::Usage);
        if self.dashboard.loading {
            return;
        }
        self.dashboard.loading = true;
        self.dashboard.samples.clear();
        let out = self.workers.outbox();
        let history = self.workers.history.clone();
        thread::spawn(move || scan(&history, &out));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn totals_separate_cached_input_and_skip_missing_measurements() {
        let mut dashboard = Dashboard::default();
        for (when, harness, input) in [
            (0, Harness::Codex, 50),
            (700_000_000, Harness::Claude, 100),
            (800_000_000, Harness::Codex, 0),
        ] {
            dashboard.samples.push(Sample {
                when,
                harness,
                project: "demo".into(),
                tokens: (input > 0).then_some(TokenUsage {
                    input,
                    output: 20,
                    cached: 40,
                }),
            });
        }
        let all = dashboard.report(900_000_000);
        assert_eq!(
            (
                all.measured,
                all.skipped,
                all.groups.len(),
                count(all.total)
            ),
            (2, 1, 2, 270)
        );
        dashboard.by_project = true;
        assert_eq!(dashboard.report(900_000_000).groups.len(), 1);
        dashboard.days = 7;
        assert_eq!(count(dashboard.report(900_000_000).total), 160);
    }

    #[test]
    fn the_dashboard_reads_fixture_sessions_through_the_worker() {
        let mut s = crate::demo_app(false);
        s.show_dashboard();
        let start = std::time::Instant::now();
        while s.dashboard.loading {
            s.drain();
            assert!(start.elapsed().as_secs() < 5);
            thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!s.dashboard.samples.is_empty());
    }
}
