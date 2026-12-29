use super::*;
use crate::rewind::checked_path;

/// The working tree as one patch, including new files, optionally for a single path.
pub(super) fn run(repo: &Repo, p: &Value) -> Result<Value> {
    let only = p["path"].as_str();
    if let Some(path) = only {
        checked_path(&repo.root, path)?;
    }
    let mut args = vec![
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
    ];
    if git::head(repo).is_ok() {
        args.push("HEAD");
    }
    args.push("--");
    args.extend(only);
    let mut patch = repo.git(&args)?;
    for path in repo
        .git(&["ls-files", "--others", "--exclude-standard", "-z"])?
        .split_terminator('\0')
        .filter(|path| only.is_none_or(|only| only == *path))
    {
        if let Ok(doc) = review::document(repo, path) {
            let count = doc.text.lines().count();
            patch.push_str(&format!(
                "diff --git a/{path} b/{path}\nnew file mode 100644\n--- /dev/null\n+++ b/{path}\n@@ -0,0 +1,{count} @@\n"
            ));
            for line in doc.text.lines() {
                patch.push_str(&format!("+{line}\n"));
            }
        }
    }
    ensure!(patch.len() <= 1024 * 1024, "Too many changes to show here");
    Ok(json!({"diff":patch}))
}
