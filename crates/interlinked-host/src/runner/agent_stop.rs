use serde::{Deserialize, Serialize};
use std::future::Future;
use std::time::Duration;
use tokio::time::{sleep_until, timeout_at, Instant};
use uuid::Uuid;

/// One single-use control per live run. A follower can only echo a control
/// published by its worker, even when a Harness reuses native agent IDs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgentStop {
    Ready(Uuid),
    Stopping(Uuid),
    Unconfirmed(Uuid),
}

impl AgentStop {
    pub(super) fn ready() -> Self {
        Self::Ready(Uuid::new_v4())
    }

    pub fn token(self) -> Option<Uuid> {
        match self {
            Self::Ready(token) | Self::Unconfirmed(token) => Some(token),
            Self::Stopping(_) => None,
        }
    }

    pub(super) fn unconfirmed(&mut self, token: Uuid) {
        if *self == Self::Stopping(token) {
            *self = Self::Unconfirmed(Uuid::new_v4());
        }
    }
}

/// Only a native terminal event ends a run. Even a successful request can
/// lack that event. Offer a manual retry if the same run is still pending.
pub(super) async fn watch<T, E>(token: Uuid, request: impl Future<Output = Result<T, E>>) -> Uuid {
    let deadline = Instant::now() + Duration::from_secs(8);
    if matches!(timeout_at(deadline, request).await, Ok(Ok(_))) {
        sleep_until(deadline).await;
    }
    token
}
