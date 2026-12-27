use super::*;
use crate::rewind::Editor;

pub fn view(edit: &Editor, k: &'static Kit) -> El {
    let mut body=col().w_full().gap(12.)
        .child(title(k,edit.prompt.lines().next().unwrap_or_default()))
        .child(note(k,"Open this prompt in a new draft with earlier context. Later messages stay in the original session. Review any attachments before sending."));
    let mut files = card(k)
        .child(title(k, "Worktree files"))
        .child(note(k, &edit.cwd));
    let mut available = false;
    match &edit.preview {
        None => files = files.child(note(k, "Checking for a checkpoint…")),
        Some(Err(e)) => files = files.child(note(k, e)),
        Some(Ok(p)) if p.files.is_empty() => {
            files = files.child(note(k, "Files already match the checkpoint."))
        }
        Some(Ok(p)) => {
            available = true;
            let mut list = col()
                .w_full()
                .gap(4.)
                .max_h(180.)
                .scroll(ScrollSpec::default())
                .key("rewind-files");
            for path in &p.files {
                list = list.child(note(k, path));
            }
            files = files
                .child(title(
                    k,
                    format!("{} files differ from the checkpoint", p.files.len()),
                ))
                .child(list);
        }
    }
    body = body.child(files);
    if edit.restoring {
        return body.child(note(k, "Restoring files and verifying changes…"));
    }
    if edit.confirm {
        return body.child(note(k,"Restore every listed file to its state before this prompt, including any manual edits made during those turns. A backup will be saved first."))
            .child(line().justify_between()
                .child(action(k,"Back",|s|if let Some(Panel::Rewind(e))=&mut s.panel {e.confirm=false;}))
                .child(submit(k,"Restore files and edit",App::restore_checkpoint).key("restore-files")));
    }
    let mut buttons = line()
        .child(action(k, "Cancel", |s| s.panel = None))
        .child(row().grow(1.));
    if available {
        buttons = buttons.child(
            action(k, "Restore files too…", |s| {
                if let Some(Panel::Rewind(e)) = &mut s.panel {
                    e.confirm = true;
                }
            })
            .key("review-restore"),
        );
    }
    body.child(
        buttons
            .child(submit(k, "Edit and keep files", App::open_rewind_draft).key("edit-keep-files")),
    )
}
