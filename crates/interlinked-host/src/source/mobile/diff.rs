use super::*;
use crate::rewind::checked_path;
use sha2::{Digest, Sha256};

fn commit(repo: &Repo, name: &str) -> Result<String> {
    ensure!(
        name == "HEAD"
            || (matches!(name.len(), 40 | 64) && name.bytes().all(|b| b.is_ascii_hexdigit()))
            || git::branch(repo, name).is_ok(),
        "Invalid revision"
    );
    let id = repo.git(&[
        "rev-parse",
        "--verify",
        "--end-of-options",
        &format!("{name}^{{commit}}"),
    ])?;
    Ok(id.trim().to_owned())
}
fn contents(repo: &Repo, p: &Value) -> Result<Value> {
    let read = |revision: &str, path: &str| -> Result<String> {
        checked_path(&repo.root, path)?;
        let oid = commit(repo, revision)?;
        let raw = repo.git(&["show", "--no-textconv", &format!("{oid}:{path}")])?;
        ensure!(
            raw.len() <= 512 * 1024 && !raw.contains('\0'),
            "Only small text files can be reviewed"
        );
        Ok(raw)
    };
    let old = if p["changeType"] == "new" {
        String::new()
    } else {
        read(
            p["baseRef"].as_str().unwrap_or("HEAD"),
            field(p, "oldPath")?,
        )?
    };
    let new = if p["changeType"] == "deleted" {
        String::new()
    } else if p["sourceKind"] == "working-tree" {
        let mut query = p.clone();
        query["relativePath"] = p["newPath"].clone();
        file(repo, "projects.readFile", &query)?["contents"]
            .as_str()
            .context("Missing file")?
            .into()
    } else {
        read(
            p["headRef"].as_str().unwrap_or("HEAD"),
            field(p, "newPath")?,
        )?
    };
    Ok(json!({"oldContents":old,"newContents":new}))
}

pub(super) fn run(repo: &Repo, tag: &str, p: &Value) -> Result<Value> {
    if tag == "review.getDiffFileContents" {
        return contents(repo, p);
    }
    let base = p["baseRef"].as_str().map(|s| commit(repo, s)).transpose()?;
    if tag == "review.getBranchCommits" {
        let range = base
            .map(|s| format!("{s}..HEAD"))
            .unwrap_or_else(|| "HEAD".into());
        let log = repo.git(&["log", "-101", "--format=%H%x00%s%x00%cI", &range, "--"])?;
        let commits: Vec<_> = log
            .lines()
            .take(100)
            .filter_map(|line| {
                let mut cells = line.split('\0');
                let (sha, subject, at) = (cells.next()?, cells.next()?, cells.next()?);
                Some(json!({"sha":sha,"subject":subject,"committedAt":at}))
            })
            .collect();
        return Ok(json!({"commits":commits,"truncated":log.lines().count()>100}));
    }
    let mut sources = vec![];
    let mut filters = Vec::new();
    if let Some(file) = p.get("file") {
        filters.push(file);
    }
    filters.extend(p["files"].as_array().into_iter().flatten());
    ensure!(filters.len() <= 32, "Too many files");
    let kind = p["sourceKind"].as_str();
    let mut build = |source: &str,
                     title: &str,
                     old: Option<&str>,
                     new: Option<&str>|
     -> Result<()> {
        if kind.is_some_and(|s| s != source)
            || !filters.is_empty() && !filters.iter().any(|f| f["sourceKind"] == source)
        {
            return Ok(());
        }
        let mut args = vec![
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
        ];
        if p["ignoreWhitespace"] == true {
            args.push("--ignore-all-space");
        }
        if let Some(old) = old {
            args.push(old)
        }
        if let Some(new) = new {
            args.push(new)
        }
        args.push("--");
        let files: Vec<_> = filters
            .iter()
            .filter(|f| f["sourceKind"] == source)
            .map(|f| field(f, "path"))
            .collect::<Result<_>>()?;
        for path in &files {
            checked_path(&repo.root, path)?;
            args.push(path);
        }
        let mut patch = repo.git(&args)?;
        if source == "working-tree" && p["trackedOnly"] != true {
            for path in repo
                .git(&["ls-files", "--others", "--exclude-standard", "-z"])?
                .split_terminator('\0')
            {
                if !files.is_empty() && !files.contains(&path) {
                    continue;
                }
                if let Ok(doc) = review::document(repo, path) {
                    let lines = doc
                        .text
                        .lines()
                        .map(|s| format!("+{s}\n"))
                        .collect::<String>();
                    patch.push_str(&format!("diff --git a/{path} b/{path}\nnew file mode 100644\n--- /dev/null\n+++ b/{path}\n@@ -0,0 +1,{} @@\n{lines}",doc.text.lines().count()));
                }
                ensure!(patch.len() <= 1024 * 1024, "Select fewer files");
            }
        }
        ensure!(patch.len() <= 1024 * 1024, "Select a smaller diff");
        let hash = format!("{:x}", Sha256::digest(patch.as_bytes()));
        sources.push(json!({"id":source,"kind":source,"title":title,"baseRef":old,"headRef":new,"diff":patch,"diffHash":hash,"truncated":false}));
        Ok(())
    };
    if let Some(id) = p["commitSha"].as_str() {
        let id = commit(repo, id)?;
        let previous = repo.git(&["rev-parse", "--verify", &format!("{id}^")])?;
        build("commit", "Commit", Some(previous.trim()), Some(&id))?;
    } else {
        let head = git::head(repo).ok();
        build("working-tree", "Working tree", head.as_deref(), None)?;
        if let (Some(base), Some(head)) = (base, head) {
            let merge = repo.git(&["merge-base", &base, &head])?;
            build("branch-range", "Branch", Some(merge.trim()), Some(&head))?;
        }
    }
    Ok(json!({"cwd":p["cwd"],"generatedAt":chrono::Utc::now().to_rfc3339(),"sources":sources}))
}
