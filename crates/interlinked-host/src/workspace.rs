use crate::catalog::SessionKey;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub fn project_folder(path: &std::path::Path, create: bool) -> anyhow::Result<bool> {
    anyhow::ensure!(path.is_absolute(), "Enter an absolute project folder");
    match path.metadata() {
        Ok(meta) => anyhow::ensure!(meta.is_dir(), "{} is not a folder", path.display()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if !create {
                return Ok(false);
            }
            std::fs::create_dir_all(path)?;
            anyhow::ensure!(
                path.metadata()?.is_dir(),
                "Could not create the project folder"
            );
        }
        Err(e) => return Err(e.into()),
    }
    Ok(true)
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    ReadOnly,
    #[default]
    Supervised,
    Edits,
    Auto,
    Full,
}
impl Mode {
    pub const ALL: [Self; 5] = [
        Self::ReadOnly,
        Self::Supervised,
        Self::Edits,
        Self::Auto,
        Self::Full,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::ReadOnly => "Read only",
            Self::Supervised => "Supervised",
            Self::Edits => "Accept edits",
            Self::Auto => "Auto",
            Self::Full => "Full access",
        }
    }
    pub fn description(self) -> &'static str {
        match self {
            Self::ReadOnly=>"Inspect and plan. Codex uses a read-only sandbox. Claude uses Plan mode.",
            Self::Supervised=>"Review requests from the CLI. Existing local permissions still apply.",
            Self::Edits=>"Allow file edits automatically. Commands can still ask for approval.",
            Self::Auto=>"Ask the provider’s automatic reviewer to evaluate actions.",
            Self::Full=>"Run commands and write files without approval or a sandbox. Only for trusted projects.",
        }
    }
}

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Draft {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phone: Option<PhoneMessage>,
    pub text: String,
    pub files: Vec<PathBuf>,
    pub skills: Vec<(String, PathBuf)>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PhoneMessage {
    #[serde(default)]
    pub fresh_context: bool,
    pub id: String,
    pub queued_at: i64,
    pub choice: crate::models::Choice,
    pub attachments: Vec<serde_json::Value>,
}

impl Draft {
    pub fn empty(&self) -> bool {
        self.text.trim().is_empty() && self.files.is_empty() && self.skills.is_empty()
    }
    pub fn display(&self) -> String {
        let mut lines = Vec::new();
        if !self.text.trim().is_empty() {
            lines.push(self.text.clone());
        }
        for path in &self.files {
            lines.push(format!("Attached local path: {}", path.display()));
        }
        for (name, path) in &self.skills {
            lines.push(format!("Use the skill {name} at {}", path.display()));
        }
        lines.join("\n")
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Start {
    pub key: SessionKey,
    pub cwd: String,
    pub created: i64,
    pub seed: Option<String>,
    #[serde(default)]
    pub fork: Option<SessionKey>,
    pub bound: Option<SessionKey>,
}

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ContextUsage {
    pub used: u64,
    pub limit: Option<u64>,
}

impl ContextUsage {
    pub fn percent(&self) -> Option<u64> {
        self.used.saturating_mul(100).checked_div(self.limit?)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_missing_project_needs_confirmation_and_must_be_a_directory() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("new/inner");
        assert!(!project_folder(&path, false).unwrap());
        assert!(!path.exists());
        assert!(project_folder(&path, true).unwrap());
        assert!(project_folder(&path, false).unwrap());
        let file = path.join("file");
        std::fs::write(&file, "existing").unwrap();
        assert!(project_folder(&file, true).is_err());
        assert!(project_folder(&file.join("child"), true).is_err());
    }
}
