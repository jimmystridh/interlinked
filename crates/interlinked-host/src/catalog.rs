use agent_history_lib::{ConversationMeta, Harness};
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct SessionKey {
    pub harness: Harness,
    pub id: String,
}

impl SessionKey {
    pub fn of(meta: &ConversationMeta) -> Self {
        Self {
            harness: meta.harness,
            id: meta.id.clone(),
        }
    }

    pub fn order_key(&self) -> (&'static str, &str) {
        (self.harness.badge(), &self.id)
    }

    pub fn row_key(&self) -> String {
        format!("session/{}/{}", self.harness.badge(), self.id)
    }
}
