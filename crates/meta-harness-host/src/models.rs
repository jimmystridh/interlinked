use agent_history_lib::Harness;
use serde::{Deserialize, Serialize};
pub const PROVIDERS: [Harness; 3] = [Harness::Codex, Harness::Claude, Harness::Antigravity];

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ModelId {
    pub harness: Harness,
    pub slug: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub id: ModelId,
    pub effort: Option<String>,
    #[serde(default)]
    pub tier: Option<String>,
}

impl Choice {
    pub fn default_for(harness: Harness) -> Self {
        Self {
            id: ModelId {
                harness,
                slug: String::new(),
            },
            effort: None,
            tier: None,
        }
    }

    pub fn model(&self) -> Option<String> {
        (!self.id.slug.is_empty()).then(|| self.id.slug.clone())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Model {
    pub id: ModelId,
    pub title: String,
    pub detail: String,
    pub efforts: Vec<String>,
    pub tiers: Vec<String>,
    pub legacy: bool,
}

impl Model {
    pub fn fallback(id: ModelId) -> Self {
        let (title, detail) = if id.slug.is_empty() {
            (
                format!("{} default", id.harness.label()),
                "Use the CLI’s configured model",
            )
        } else {
            (id.slug.clone(), "Custom model ID")
        };
        Self {
            id,
            title,
            detail: detail.into(),
            efforts: vec![],
            tiers: vec![],
            legacy: false,
        }
    }
}
