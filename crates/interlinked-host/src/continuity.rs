//! The SSH helper and direct host run as the same user. Exchange only the
//! latest snapshot, never accumulating a log of unsent drafts or decisions.
use anyhow::{ensure, Result};
use serde_json::Value;
use std::{fs, io::Write, path::Path, time::Duration};

const MAX: u64 = 2 * 1024 * 1024;

fn read(path: &Path, age: u64) -> Option<Vec<u8>> {
    let file = fs::symlink_metadata(path).ok()?;
    if !file.is_file()
        || file.len() > MAX
        || file.modified().ok()?.elapsed().ok()? > Duration::from_secs(age)
    {
        return None;
    }
    fs::read(path).ok()
}

pub fn clear(dir: &Path) {
    for name in ["sync-direct.json", "sync-relay.json"] {
        let _ = fs::remove_file(dir.join(name));
    }
}

pub fn exchange(dir: &Path, direct: bool, data: &Value) -> Result<Option<Value>> {
    let (own, other) = if direct {
        ("direct", "relay")
    } else {
        ("relay", "direct")
    };
    let own = dir.join(format!("sync-{own}.json"));
    let other = dir.join(format!("sync-{other}.json"));
    let incoming = read(&other, 40).and_then(|b| serde_json::from_slice(&b).ok());
    if !direct && incoming.is_none() {
        return Ok(None);
    }
    let bytes = serde_json::to_vec(data)?;
    ensure!(bytes.len() as u64 <= MAX, "Snapshot too large");
    if read(&own, 12).as_ref() != Some(&bytes) {
        let mut f = tempfile::NamedTempFile::new_in(dir)?;
        f.write_all(&bytes)?;
        f.persist(own)?;
    }
    Ok(incoming)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mailbox_replaces_and_expires_both_directions() {
        let dir = tempfile::tempdir().unwrap();
        let relay = serde_json::json!({"host":"relay"});
        let direct = serde_json::json!({"host":"direct"});
        assert_eq!(exchange(dir.path(), false, &relay).unwrap(), None);
        assert!(!dir.path().join("sync-relay.json").exists());
        assert_eq!(exchange(dir.path(), true, &direct).unwrap(), None);
        assert_eq!(
            exchange(dir.path(), false, &relay).unwrap(),
            Some(direct.clone())
        );
        assert_eq!(exchange(dir.path(), true, &direct).unwrap(), Some(relay));
        let f = fs::File::options()
            .write(true)
            .open(dir.path().join("sync-relay.json"))
            .unwrap();
        f.set_modified(std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(86400))
            .unwrap();
        assert_eq!(exchange(dir.path(), true, &direct).unwrap(), None);
    }
}
