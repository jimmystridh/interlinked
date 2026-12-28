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
    pub fn configured_codex(home: &std::path::Path) -> Option<Self> {
        let path = home.join("config.toml");
        let meta = path.metadata().ok()?;
        if !meta.is_file() || meta.len() > 2 * 1024 * 1024 {
            return None;
        }
        let doc = std::fs::read_to_string(path)
            .ok()?
            .parse::<toml_edit::DocumentMut>()
            .ok()?;
        let profile = doc
            .get("profile")
            .and_then(|v| v.as_str())
            .and_then(|id| doc.get("profiles")?.get(id));
        let value = |key: &str| {
            profile
                .and_then(|table| table.get(key))
                .or_else(|| doc.get(key))
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
        };
        let mut choice = Self::default_for(Harness::Codex);
        choice.id.slug = value("model").unwrap_or_default();
        choice.effort = value("model_reasoning_effort");
        Some(choice)
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_codex_uses_active_profile_and_inherits_unset_fields() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.toml"),
            r#"
model = "gpt-6.3-astra"
model_reasoning_effort = "medium"
profile = "coding"
[profiles.coding]
model_reasoning_effort = "xhigh"
"#,
        )
        .unwrap();
        let choice = Choice::configured_codex(home.path()).unwrap();
        assert_eq!(choice.id.slug, "gpt-6.3-astra");
        assert_eq!(choice.effort.as_deref(), Some("xhigh"));
    }
}
