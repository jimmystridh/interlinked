use super::{secret, server::Host};
use anyhow::{ensure, Context, Result};
use axum::{
    body::Bytes,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use chrono::Utc;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs,
    path::{Path as FsPath, PathBuf},
    sync::Arc,
};
use tokio::sync::Mutex;
use uuid::Uuid;

pub(super) const LIMIT: usize = 32 * 1024 * 1024;
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Upload {
    pub message: String,
    pub attachments: Vec<Value>,
    job: Option<Uuid>,
}
impl Upload {
    pub(crate) fn sent(
        phone: &interlinked_host::workspace::PhoneMessage,
        job: Option<Uuid>,
    ) -> Self {
        Self {
            message: phone.id.clone(),
            attachments: phone.attachments.clone(),
            job,
        }
    }

    pub(super) fn prompt<'a>(&self, text: &'a str) -> Option<&'a str> {
        let mut prompt = text.trim_end();
        for (i, file) in self.attachments.iter().enumerate().rev() {
            let (before, path) = prompt.rsplit_once("Attached local path: ")?;
            let name = file["name"].as_str()?;
            let local = format!("/phone-files/{}/{name}", file["id"].as_str()?);
            if !path.ends_with(&local)
                && !self.job.is_some_and(|job| {
                    path.replace('\\', "/")
                        .ends_with(&format!("/turns/{job}/attachment-{i}/{name}"))
                })
            {
                return None;
            }
            prompt = before.trim_end();
        }
        Some(prompt)
    }
}

struct Ticket {
    until: i64,
    metadata: Value,
    write: bool,
}

pub(super) struct Files {
    dir: PathBuf,
    tickets: Mutex<HashMap<String, Ticket>>,
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.starts_with('.')
        && !name.ends_with(['.', ' '])
        && !name.contains(['/', '\\', ':'])
        && !name.chars().any(char::is_control)
}
fn id(value: &Value) -> Result<&str> {
    let id = value.as_str().context("Missing attachment ID")?;
    ensure!(
        Uuid::parse_str(id).is_ok_and(|v| v.to_string() == id),
        "Invalid attachment ID"
    );
    Ok(id)
}

pub(super) fn paths(root: &FsPath, attachments: &[Value]) -> Result<Vec<PathBuf>> {
    ensure!(attachments.len() <= 16, "Attach up to 16 files");
    let mut budget = LIMIT as u64;
    attachments
        .iter()
        .map(|a| {
            let name = a["name"]
                .as_str()
                .filter(|s| valid_name(s))
                .context("Invalid file name")?;
            budget = budget
                .checked_sub(a["sizeBytes"].as_u64().context("Missing attachment size")?)
                .context("Attachments exceed 32 MiB")?;
            Ok(root.join("phone-files").join(id(&a["id"])?).join(name))
        })
        .collect()
}

impl Files {
    pub fn new(root: PathBuf) -> Self {
        Self {
            dir: root.join("phone-files"),
            tickets: Mutex::default(),
        }
    }

    async fn mint(&self, metadata: Value, write: bool) -> Result<Value> {
        let now = Utc::now().timestamp_millis();
        let until = now + 600_000;
        let token = secret();
        let mut tickets = self.tickets.lock().await;
        tickets.retain(|_, t| t.until > now);
        ensure!(tickets.len() < 256, "Too many attachment requests");
        let value = if write {
            json!({"attachmentId":metadata["id"],"relativeUrl":format!("/api/attachments/upload/{token}"),"expiresAt":until})
        } else {
            json!({"relativeUrl":format!("/api/assets/{token}/attachment"),"expiresAt":until})
        };
        tickets.insert(
            token,
            Ticket {
                until,
                metadata,
                write,
            },
        );
        Ok(value)
    }

    pub async fn upload_url(&self, p: &Value) -> Result<Value> {
        let name = p["name"]
            .as_str()
            .filter(|s| valid_name(s))
            .context("Invalid file name")?;
        let size = p["sizeBytes"]
            .as_u64()
            .filter(|n| (1..=LIMIT as u64).contains(n))
            .context("Attach a file up to 32 MiB")?;
        let mime = p["mimeType"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 100 && !s.chars().any(char::is_control))
            .context("Invalid file type")?;
        let kind = p["type"].as_str().unwrap_or("image");
        ensure!(
            kind == "file"
                || (kind == "image"
                    && matches!(
                        mime,
                        "image/png" | "image/jpeg" | "image/gif" | "image/webp"
                    )),
            "Unsupported attachment"
        );
        self.mint(
            json!({"type":kind,"id":Uuid::new_v4(),"name":name,"mimeType":mime,"sizeBytes":size}),
            true,
        )
        .await
    }

    async fn stored(&self, key: &Value) -> Result<Value> {
        let path = self.dir.join(id(key)?).join(".metadata");
        let metadata: Value = tokio::task::spawn_blocking(move || -> Result<_> {
            Ok(serde_json::from_slice(&fs::read(path)?)?)
        })
        .await??;
        ensure!(
            metadata["id"] == *key && metadata["name"].as_str().is_some_and(valid_name),
            "Unknown attachment"
        );
        Ok(metadata)
    }

    pub async fn asset(&self, p: &Value) -> Result<Value> {
        ensure!(
            p["resource"]["_tag"] == "attachment",
            "Only uploaded attachments are available"
        );
        self.mint(self.stored(&p["resource"]["attachmentId"]).await?, false)
            .await
    }

    pub async fn remove(&self, attachment_id: &Value) -> Result<Value> {
        let key = id(attachment_id)?;
        let mut tickets = self.tickets.lock().await;
        tickets.retain(|_, t| t.metadata["id"] != key);
        let path = self.dir.join(key);
        tokio::task::spawn_blocking(move || -> Result<()> {
            if path.join(".retained").exists() {
                return Ok(());
            }
            if path.is_dir() {
                fs::remove_dir_all(path)?;
            }
            Ok(())
        })
        .await??;
        Ok(Value::Null)
    }

    pub async fn retain(&self, message: &Value) -> Result<()> {
        if let Some(attachments) = message["attachments"].as_array().filter(|a| !a.is_empty()) {
            let _guard = self.tickets.lock().await;
            ensure!(attachments.len() <= 16, "Attach up to 16 files");
            for a in attachments {
                let saved = self.stored(&a["id"]).await?;
                ensure!(
                    ["name", "type", "mimeType", "sizeBytes"]
                        .iter()
                        .all(|k| saved[*k] == a[*k]),
                    "Attachment does not match the upload"
                );
            }
            let paths = attachments
                .iter()
                .map(|a| Ok(self.dir.join(id(&a["id"])?).join(".retained")))
                .collect::<Result<Vec<_>>>()?;
            tokio::task::spawn_blocking(move || -> Result<()> {
                for p in paths {
                    fs::write(p, [])?;
                }
                Ok(())
            })
            .await??;
        }
        Ok(())
    }
}

pub(super) async fn upload(
    State(host): State<Arc<Host>>,
    Path(token): Path<String>,
    body: Bytes,
) -> StatusCode {
    let Some(ticket) = host
        .files
        .tickets
        .lock()
        .await
        .remove(&token)
        .filter(|t| t.write && t.until > Utc::now().timestamp_millis())
    else {
        return StatusCode::FORBIDDEN;
    };
    let a = ticket.metadata;
    if a["sizeBytes"] != body.len() {
        return StatusCode::BAD_REQUEST;
    }
    let dir = host.files.dir.clone();
    let result = tokio::task::spawn_blocking(move || -> Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&dir)?;
        }
        #[cfg(not(unix))]
        fs::create_dir_all(&dir)?;
        let tmp = tempfile::tempdir_in(&dir)?;
        fs::write(tmp.path().join(a["name"].as_str().unwrap()), body)?;
        fs::write(tmp.path().join(".metadata"), serde_json::to_vec(&a)?)?;
        fs::rename(tmp.path(), dir.join(id(&a["id"])?))?;
        Ok(())
    })
    .await;
    if matches!(result, Ok(Ok(()))) {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::INTERNAL_SERVER_ERROR
    }
}

pub(super) async fn download(State(host): State<Arc<Host>>, Path(token): Path<String>) -> Response {
    let Some(a) = host
        .files
        .tickets
        .lock()
        .await
        .get(&token)
        .filter(|t| !t.write && t.until > Utc::now().timestamp_millis())
        .map(|t| t.metadata.clone())
    else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let path = host
        .files
        .dir
        .join(a["id"].as_str().unwrap())
        .join(a["name"].as_str().unwrap());
    let Ok(Ok(bytes)) = tokio::task::spawn_blocking(move || fs::read(path)).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mime = if a["type"] == "image" {
        a["mimeType"].as_str().unwrap()
    } else {
        "application/octet-stream"
    };
    (
        [
            ("content-type", mime),
            ("x-content-type-options", "nosniff"),
            ("content-security-policy", "default-src 'none'; sandbox"),
        ],
        bytes,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sent_files_only_match_their_own_upload_or_job() {
        let job = Uuid::new_v4();
        let receipt = Upload {
            job: Some(job),
            message: "m".into(),
            attachments: vec![json!({"id":"a","name":"input.txt"})],
        };
        assert_eq!(
            receipt.prompt("Read this\nAttached local path: /tmp/phone-files/a/input.txt"),
            Some("Read this")
        );
        assert_eq!(
            receipt.prompt(&format!(
                r"Attached local path: C:\data\turns\{job}\attachment-0\input.txt"
            )),
            Some("")
        );
        assert_eq!(
            receipt.prompt("Attached local path: /tmp/phone-files/b/input.txt"),
            None
        );
        assert!(paths(
            FsPath::new("/test"),
            &[json!({"id":job,"name":"../input.txt","sizeBytes":5})]
        )
        .is_err());
    }
}
