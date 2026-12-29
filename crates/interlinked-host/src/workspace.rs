use crate::catalog::SessionKey;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub fn visualization(
    cwd: &str,
    home: &std::path::Path,
    session: &str,
    file: &str,
) -> anyhow::Result<String> {
    use anyhow::ensure;
    use std::{io::Read, path::Path};
    const MAX: u64 = 2 * 1024 * 1024;
    let thread = uuid::Uuid::parse_str(session)
        .ok()
        .filter(|id| id.get_version_num() == 7)
        .and_then(|id| {
            let ms = u64::from_be_bytes(id.as_bytes()[..8].try_into().ok()?) >> 16;
            let when = chrono::DateTime::from_timestamp_millis(ms as i64)?;
            Some(
                home.join("visualizations")
                    .join(when.format("%Y/%m/%d").to_string())
                    .join(id.to_string()),
            )
        });
    let requested = Path::new(file);
    ensure!(
        requested.extension().is_some_and(|s| s == "html"),
        "Expected an HTML visualization"
    );
    let path = if requested.is_absolute() {
        requested.to_owned()
    } else {
        ensure!(
            requested.file_name() == Some(requested.as_os_str()),
            "Invalid visualization name"
        );
        thread
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("No visualization folder for this session"))?
            .join(requested)
    };
    let project = Path::new(cwd);
    let allowed = if project.is_absolute()
        && project.parent().is_some()
        && path.starts_with(project)
    {
        project
    } else {
        thread
            .as_deref()
            .filter(|dir| path.parent() == Some(*dir))
            .ok_or_else(|| anyhow::anyhow!("Visualization is outside this project and session"))?
    };
    let root = allowed.canonicalize()?;
    if allowed != project {
        ensure!(
            root.starts_with(home.canonicalize()?.join("visualizations"))
                && root.file_name() == allowed.file_name(),
            "Invalid visualization directory"
        );
    }
    let path = path.canonicalize()?;
    ensure!(
        path.starts_with(root) && path.extension().is_some_and(|s| s == "html"),
        "Visualization is outside the allowed folder"
    );
    let meta = path.metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= MAX,
        "Expected an HTML file up to 2 MiB"
    );
    let mut html = String::new();
    std::fs::File::open(path)?
        .take(MAX + 1)
        .read_to_string(&mut html)?;
    ensure!(
        !html.trim().is_empty() && html.len() <= MAX as usize,
        "Empty or oversized visualization"
    );
    Ok(html)
}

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
pub struct Guidance {
    pub instructions: String,
    pub without_managed_tools: bool,
}

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Draft {
    pub guidance: Guidance,
    pub plan: bool,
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
    #[test]
    fn visualizations_are_limited_to_the_session_and_its_project() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let project = home.join("project");
        let cwd = project.to_str().unwrap();
        let id = "018cc251-f400-7000-8000-000000000000";
        let folder = home.join("visualizations/2024/01/01").join(id);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::create_dir_all(project.join("work")).unwrap();
        let path = project.join("work/dashboard.html");
        std::fs::write(&path, "<div>Local</div>").unwrap();
        std::fs::write(folder.join("map.html"), "Session").unwrap();
        let outside = home.join("elsewhere.html");
        std::fs::write(&outside, "Private").unwrap();
        let read = |s: &str| visualization(cwd, home, id, s);
        assert_eq!(read(path.to_str().unwrap()).unwrap(), "<div>Local</div>");
        assert_eq!(read("map.html").unwrap(), "Session");
        assert!(read("../elsewhere.html").is_err());
        assert!(read(project.join("../elsewhere.html").to_str().unwrap()).is_err());
        assert!(read(outside.to_str().unwrap()).is_err());
        #[cfg(unix)]
        {
            let link = project.join("link.html");
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            assert!(read(link.to_str().unwrap()).is_err());
        }
        std::fs::File::create(&path)
            .unwrap()
            .set_len(2 * 1024 * 1024 + 1)
            .unwrap();
        assert!(read(path.to_str().unwrap()).is_err());
    }
}
