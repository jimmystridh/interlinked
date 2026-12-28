//! One job can span several foreground replies. Observers replace the snapshot.
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{BackgroundAgent, Channel, Update};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Review {
    pub thread: String,
    pub turn: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Activity {
    pub job: Uuid,
    pub runtime: Uuid,
    pub sequence: u64,
    pub foreground: Option<String>,
    pub tasks: Vec<BackgroundAgent>,
    pub requests: BTreeSet<u64>,
    pub awaiting: Vec<String>,
    pub replies: u64,
    pub accepted: u64,
}

impl Channel {
    pub(super) fn tracked(&self, job: Uuid, runtime: Uuid) -> Self {
        let emit = self.emit.clone();
        let state = Mutex::new(Activity {
            job,
            runtime,
            foreground: Some("1".into()),
            ..Default::default()
        });
        Self {
            stop: self.stop.clone(),
            emit: Arc::new(move |update| {
                let mut s = state.lock().unwrap();
                let changed = match &update {
                    Update::Agents(a) => {
                        s.tasks.clone_from(&a.running);
                        true
                    }
                    Update::Approval(a) => s.requests.insert(a.id),
                    Update::Withdraw(id) => s.requests.remove(id),
                    Update::Steered(Ok(())) => {
                        s.accepted += 1;
                        if s.foreground.is_none() {
                            s.foreground = Some((s.replies + 1).to_string())
                        }
                        true
                    }
                    Update::Settled => {
                        s.foreground = None;
                        s.replies += 1;
                        s.awaiting.clear();
                        true
                    }
                    Update::Foreground(id) => {
                        s.foreground = Some(id.clone());
                        true
                    }
                    Update::Awaiting(ids) => {
                        s.awaiting.clone_from(ids);
                        true
                    }
                    Update::Bound(_) => true,
                    _ => false,
                };
                if !matches!(update, Update::Foreground(_) | Update::Awaiting(_)) {
                    emit(update);
                }
                if changed {
                    s.sequence += 1;
                    emit(Update::Activity(s.clone()));
                }
            }),
        }
    }
}
