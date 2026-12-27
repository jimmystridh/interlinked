//! Compact usage records for the desktop and SSH. Keep conversation text on its host.
use std::collections::HashSet;

use agent_history_lib::{
    AgentHistory, CodexReader, Harness, HistoryRoots, ProjectResolver, Role, TokenUsage,
};
use serde::{Deserialize, Serialize};

use crate::catalog::SessionKey;
use crate::models::PROVIDERS;
use crate::providers::{home, Limit};

#[derive(Debug, Serialize, Deserialize)]
pub struct Sample {
    pub when: i64,
    pub harness: Harness,
    pub project: String,
    pub model: Option<String>,
    pub tokens: Option<TokenUsage>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Quota {
    pub harness: Harness,
    pub account: String,
    pub limits: Vec<Limit>,
}

pub fn quotas(roots: &HistoryRoots) -> Vec<Quota> {
    std::thread::scope(|scope| {
        PROVIDERS
            .into_iter()
            .map(|h| {
                scope.spawn(move || {
                    let health = crate::runner::health(h, home(roots, h)).ok()?;
                    (health.ready && !health.limits.is_empty()).then_some(Quota {
                        harness: h,
                        account: health.account,
                        limits: health.limits,
                    })
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .filter_map(|task| task.join().ok().flatten())
            .collect()
    })
}

pub fn samples(history: &AgentHistory, mut emit: impl FnMut(Sample) -> bool) {
    let resolver = ProjectResolver::new();
    let mut seen = HashSet::new();
    for archived in [false, true] {
        let sessions = if archived {
            history.list_archived_sessions(None)
        } else {
            history.list_sessions(None)
        };
        for meta in sessions {
            if !seen.insert(SessionKey::of(&meta)) {
                continue;
            }
            let project = resolver.resolve(meta.path.as_deref());
            let transcript = if meta.harness == Harness::Codex {
                // The listing already resolved the rollout. Looking it up by ID again
                // would scan the entire thread database twice per Session.
                CodexReader::parse_file(&meta.file)
                    .ok()
                    .filter(|(source, _)| source.id == meta.id)
                    .map(|(_, transcript)| transcript)
            } else {
                history.get_transcript_for(&meta.locator()).ok()
            };
            let turns = transcript
                .as_ref()
                .map(|t| t.turns.as_slice())
                .unwrap_or_default();
            let when = turns
                .iter()
                .filter_map(|t| t.timestamp_ms)
                .max()
                .or(meta.updated_at)
                .or(meta.created_at)
                .unwrap_or_default();
            let mut ids = turns
                .iter()
                .filter(|t| t.role == Role::Assistant)
                .filter_map(|t| t.model.as_deref())
                .filter(|m| !m.is_empty() && *m != "<synthetic>");
            let model = match ids.next() {
                Some(first) if ids.all(|m| m == first) => Some(first.to_owned()),
                Some(_) => None,
                None => meta.model,
            };
            let sample = Sample {
                when,
                harness: meta.harness,
                model,
                project: project
                    .path()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| project.name()),
                tokens: transcript.and_then(|t| t.usage),
            };
            if !emit(sample) {
                return;
            }
        }
    }
}

pub fn collect(history: &AgentHistory) -> Vec<Sample> {
    let mut result = Vec::new();
    samples(history, |sample| {
        result.push(sample);
        true
    });
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn host_usage_roundtrips_without_message_content() {
        let dir = tempfile::tempdir().unwrap();
        let roots =
            agent_history_lib::fixtures::build_fixture_home(dir.path(), 1_773_327_600_000).unwrap();
        let history = AgentHistory::with_roots(roots);
        let samples = collect(&history);
        assert!(!samples.is_empty());
        let json = serde_json::to_string(&samples).unwrap();
        assert!(!json.contains("Fix flaky webhook"));
        assert_eq!(
            samples.len(),
            serde_json::from_str::<Vec<Sample>>(&json).unwrap().len()
        );
    }
}
