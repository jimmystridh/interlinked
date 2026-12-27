use super::*;
use review::{Diff, Request as Review};

pub fn diff(source: Diff, path: Option<&str>) -> Request {
    Request::Review(Review::Diff {
        source,
        path: path.map(String::from),
    })
}

pub fn open(k: &'static Kit, label: &str, path: &str) -> El {
    let path = path.to_string();
    action(k, label, move |s| {
        if let Some(w) = s.source_mut() {
            if !w.dirty() {
                w.tab = Tab::Files;
                w.reset_patch();
            }
        }
        let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
        s.source_request(Request::Review(if matches!(ext.as_str(), "pdf" | "zip") {
            Review::Preview {
                path: path.clone(),
                member: None,
            }
        } else {
            Review::Read(path.clone())
        }));
    })
}

pub fn history(w: &Window, k: &'static Kit) -> El {
    let mut list = list(370.);
    for (id, subject) in &w.commits {
        list = list.child(send(
            k,
            format!("{}   {subject}", &id[..7]),
            diff(Diff::Commit(id.clone()), None),
        ));
    }
    let left = col()
        .w_full()
        .gap(6.)
        .child(
            line()
                .child(input(w, k, Field::Base, "Branch or commit"))
                .child(action(k, "Compare", |s| {
                    if let Some(w) = s.source_window() {
                        s.source_request(diff(
                            Diff::Branch(w.value(Field::Base).trim().into()),
                            None,
                        ));
                    }
                })),
        )
        .child(note(
            k,
            "Compare from the common ancestor to HEAD, or select a commit.",
        ))
        .child(list);
    split(left, patch(w, k))
}

fn search(offset: usize) -> impl Fn(&mut App) {
    move |s| {
        if let Some(w) = s.source_window() {
            s.source_request(Request::Review(Review::Files {
                query: w.value(Field::Query).into(),
                offset,
            }));
        }
    }
}

pub fn browser(w: &Window, k: &'static Kit) -> El {
    let mut files = list(358.);
    for file in &w.files {
        files = files.child(open(k, file, file).w_full());
    }
    let mut footer = line().child(note(k, format!("{} files", w.total)));
    if w.offset > 0 {
        footer = footer.child(action(k, "Previous", search(w.offset.saturating_sub(200))));
    }
    if w.offset + w.files.len() < w.total {
        footer = footer.child(action(k, "Next", search(w.offset + w.files.len())));
    }
    let left = col()
        .w_full()
        .gap(6.)
        .child(
            line()
                .child(input(w, k, Field::Query, "Filter by path"))
                .child(action(k, "Search", search(0))),
        )
        .child(files)
        .child(footer);
    if let Some((path, entries, preview)) = &w.archive {
        let mut right = list(382.).child(title(k, format!("{path} · first 2,000 files")));
        if let Some(text) = preview {
            right = right
                .child(action(
                    k,
                    "‹ Archive",
                    update(|w| {
                        if let Some(a) = &mut w.archive {
                            a.2 = None
                        }
                    }),
                ))
                .child(note(k, text).selectable(true));
        } else {
            for entry in entries {
                right = right.child(send(
                    k,
                    entry,
                    Request::Review(Review::Preview {
                        path: path.clone(),
                        member: Some(entry.clone()),
                    }),
                ));
            }
        }
        return split(left, right);
    }
    let Some(doc) = &w.document else {
        return split(left, note(k, "Select a text file to edit or review."));
    };
    let mut head = line().child(title(k, &doc.path).min_w(0.).grow(1.));
    if let Some(disk) = &w.conflict {
        let patch = similar::TextDiff::from_lines(disk.text.as_str(), w.value(Field::File))
            .unified_diff()
            .header("Disk", "Your edits")
            .to_string();
        let compare = col()
            .w_full()
            .gap(6.)
            .child(head)
            .child(note(
                k,
                "Another editor changed this file. Compare before choosing a version.",
            ))
            .child(
                line()
                    .child(action(
                        k,
                        "Load disk version",
                        update(|w| {
                            if let Some(doc) = w.conflict.take() {
                                w.set(Field::File, &doc.text);
                                w.document = Some(doc);
                            }
                        }),
                    ))
                    .child(action(
                        k,
                        "Keep edits unsaved",
                        update(|w| {
                            w.document = w.conflict.take();
                            w.autosave = false;
                        }),
                    )),
            )
            .child(list(315.).child(note(k, patch).selectable(true)));
        return split(left, compare);
    }
    if w.saving {
        head = head.child(note(k, "Saving…"));
    } else if w.dirty() {
        head = head
            .child(action(
                k,
                "Discard edits",
                update(|w| {
                    if let Some(doc) = &w.document {
                        let text = doc.text.clone();
                        w.set(Field::File, &text);
                    }
                    w.error.clear();
                }),
            ))
            .child(
                submit(k, "Save", |s| {
                    if let Some(w) = s.source_window() {
                        if let Some(doc) = &w.document {
                            s.source_request(Request::Review(Review::Save {
                                path: doc.path.clone(),
                                revision: doc.revision.clone(),
                                text: w.value(Field::File).into(),
                            }));
                        }
                    }
                })
                .key("save-file"),
            );
    } else {
        head = head.child(action(
            k,
            if w.reviewing { "Edit" } else { "Review lines" },
            update(|w| {
                w.reviewing = !w.reviewing;
                w.line = None;
            }),
        ));
    }
    let ext = doc
        .path
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut toolbar = line()
        .child(nav(
            k,
            "Preview",
            w.preview,
            update(|w| {
                w.preview = !w.preview;
                w.reviewing = false;
            }),
        ))
        .child(nav(k, "Autosave", w.autosave, |s| {
            let now = s.clock;
            if let Some(w) = s.source_mut() {
                w.autosave = !w.autosave;
                w.save_after = now + 1.25;
            }
        }));
    if matches!(ext.as_str(), "html" | "htm") {
        toolbar = toolbar.child(action(k, "Open sandbox", |s| {
            if let Some(w) = s.source_window() {
                crate::visual::preview_file(s, w.value(Field::File).into());
            }
        }));
    }
    let content = if w.reviewing {
        lines(w, k, &doc.text, Some(&doc.path))
    } else if w.preview {
        let body = w.value(Field::File);
        let markdown = match ext.as_str() {
            "markdown" | "md" => body.to_string(),
            "csv" | "tsv" => table(body, if ext == "csv" { b',' } else { b'\t' }),
            _ => {
                let lang = if ext.bytes().all(|c| c.is_ascii_alphanumeric()) && ext.len() < 20 {
                    &ext
                } else {
                    ""
                };
                let fence = "~".repeat(
                    body.lines()
                        .map(|l| l.trim_start().chars().take_while(|c| *c == '~').count())
                        .max()
                        .unwrap_or(0)
                        .max(2)
                        + 1,
                );
                format!("{fence}{lang}\n{body}\n{fence}")
            }
        };
        list(325.).child(
            rune_kit::Markdown::new(markdown)
                .wrap_anywhere(true)
                .build(k)
                .w_full(),
        )
    } else {
        area(w, k, Field::File, "File contents", 17)
    };
    split(
        left,
        col()
            .w_full()
            .gap(7.)
            .child(head)
            .child(toolbar)
            .child(content),
    )
}

fn table(body: &str, delimiter: u8) -> String {
    let mut csv = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .has_headers(false)
        .flexible(true)
        .from_reader(body.as_bytes());
    let mut out = String::new();
    for (i, record) in csv.records().take(501).enumerate() {
        if i == 500 {
            out.push_str("\nShowing first 500 rows");
            break;
        }
        let Ok(record) = record else {
            return "Could not read table.".to_owned();
        };
        out.push('|');
        for value in record.iter().take(24) {
            let clean = value
                .replace(['\n', '\r'], " ")
                .replace('\\', "\\\\")
                .replace('|', "\\|")
                .replace('<', "&lt;")
                .replace('[', "\\[");
            out.push_str(&format!(" {clean} |"));
        }
        out.push('\n');
        if i == 0 {
            out.push_str(&format!("|{}\n", "---|".repeat(record.len().min(24))));
        }
    }
    out
}

pub fn patch(w: &Window, k: &'static Kit) -> El {
    let mut head = line();
    if w.tab == Tab::Changes {
        let path = w.path.as_deref();
        for (name, kind) in [("Working tree", Diff::Unstaged), ("Staged", Diff::Staged)] {
            let req = diff(kind.clone(), path);
            head = head.child(nav(k, name, w.source.as_ref() == Some(&kind), move |s| {
                s.source_request(req.clone())
            }));
        }
        if let Some(path) = path {
            head = head
                .child(send(
                    k,
                    "All files",
                    diff(w.source.clone().unwrap_or(Diff::Unstaged), None),
                ))
                .child(title(k, path).min_w(0.).grow(1.));
        }
    } else if let Some(d) = &w.source {
        let label = match d {
            Diff::Commit(id) => format!("Commit {}", &id[..7]),
            Diff::Branch(name) => format!("{name} … HEAD"),
            _ => String::new(),
        };
        head = head.child(title(k, label));
    }
    let mut right = col().w_full().gap(7.).child(head);
    if w.patch.is_empty() {
        let hint = if w.source.is_none() {
            "Select a file or revision to review changes."
        } else {
            "No changes in this comparison."
        };
        return right.child(card(k).child(note(k, hint)));
    }
    right = right.child(lines(w, k, &w.patch, None));
    right
}

#[derive(Default)]
struct Location<'a> {
    old: &'a str,
    new: &'a str,
    before: usize,
    after: usize,
    in_hunk: bool,
}
impl<'a> Location<'a> {
    fn next(&mut self, line: &'a str) -> Option<(&'a str, usize)> {
        if line.starts_with("diff --git ") {
            *self = Self::default();
        } else if let Some(header) = line.strip_prefix("@@ -") {
            let (a, b) = header.split_once(" +")?;
            self.before = a.split([',', ' ']).next()?.parse().ok()?;
            self.after = b.split([',', ' ']).next()?.parse().ok()?;
            self.in_hunk = true;
        } else if self.in_hunk {
            let removed = line.starts_with('-');
            let context = line.starts_with(' ');
            if !removed && !context && !line.starts_with('+') {
                return None;
            }
            let point = if removed {
                (self.old, self.before)
            } else {
                (self.new, self.after)
            };
            if removed || context {
                self.before += 1;
            }
            if !removed {
                self.after += 1;
            }
            if !point.0.is_empty() {
                return Some(point);
            }
        } else if let Some(path) = line.strip_prefix("--- a/") {
            self.old = path.trim_end_matches('\t');
        } else if let Some(path) = line.strip_prefix("+++ b/") {
            self.new = path.trim_end_matches('\t');
        }
        None
    }
}

fn lines(w: &Window, k: &'static Kit, body: &str, file: Option<&str>) -> El {
    const LIMIT: usize = 160;
    let query = w.value(Field::Find).to_lowercase();
    let mut loc = Location::default();
    let mut count = 0;
    let mut content = list(if w.line.is_some() { 223. } else { 292. })
        .gap(0.)
        .key(format!("review-{}-{query}", w.page));
    for (index, line) in body.lines().enumerate() {
        let pos = if let Some(path) = file {
            Some((path, index + 1))
        } else {
            loc.next(line)
        };
        if !query.is_empty() && !line.to_lowercase().contains(&query) {
            continue;
        }
        count += 1;
        if count <= w.page || count > w.page + LIMIT {
            continue;
        }
        let color = match line.as_bytes().first() {
            Some(b'+') if file.is_none() => k.c.success.fg,
            Some(b'-') if file.is_none() => k.c.danger.fg,
            _ if pos.is_none() => k.c.text_muted,
            _ => k.c.text_base,
        };
        let snippet = line.chars().take(2000).collect::<String>();
        let num = pos.map(|(_, n)| n.to_string()).unwrap_or_default();
        let mut row = row()
            .w_full()
            .gap(6.)
            .py(2.)
            .radius(k.radius.sm)
            .child(text(num).font(k.ty.small).color(k.c.text_faint).w(42.))
            .child(
                text(snippet.clone())
                    .font(k.ty.mono)
                    .color(color)
                    .wrap_anywhere()
                    .grow(1.)
                    .min_w(0.),
            );
        if let Some((path, n)) = pos {
            let location = format!("{path}:{n}");
            if w.line
                .as_ref()
                .is_some_and(|(key, s)| *key == location && *s == snippet)
            {
                row = row.fill(k.c.surface_hover);
            }
            row = row
                .hover_fill(k.c.surface_hover)
                .role("button")
                .label(format!("Comment on {location}"))
                .cursor(rune::Cursor::Pointer)
                .on_press(update(move |w| {
                    w.line = Some((location.clone(), snippet.clone()))
                }));
        }
        content = content.child(row);
    }
    let mut search = line()
        .child(input(w, k, Field::Find, "Find in review"))
        .child(note(k, format!("{count} lines")));
    if w.page > 0 {
        search = search.child(action(
            k,
            "Previous",
            update(|w| w.page = w.page.saturating_sub(LIMIT)),
        ));
    }
    if w.page + LIMIT < count {
        search = search.child(action(k, "Next", update(|w| w.page += LIMIT)));
    }
    let mut view = col().w_full().gap(7.).child(search).child(content);
    if let Some((location, _)) = &w.line {
        view = view
            .child(line().child(title(k, location)).child(action(
                k,
                "Cancel",
                update(|w| {
                    w.line = None;
                    w.set(Field::Comment, "");
                }),
            )))
            .child(
                line()
                    .child(input(w, k, Field::Comment, "Feedback for the agent"))
                    .child(submit(k, "Add to draft", add_comment).key("draft-review")),
            );
        if w.tab == Tab::Pulls {
            if let (Some(d), Some((path, n)), Some((_, snippet))) =
                (&w.detail, location.rsplit_once(':'), &w.line)
            {
                if d.pull.state == "OPEN" && !w.value(Field::Comment).trim().is_empty() {
                    let feedback = w.value(Field::Comment);
                    view = view.child(ask(
                        k,
                        "Post inline on GitHub",
                        format!(
                            "Post on {} #{} at {location}?\n{feedback}",
                            w.repo, d.pull.number
                        ),
                        Request::Pulls(
                            w.repo.clone(),
                            pulls::Request::Act {
                                number: d.pull.number,
                                head: d.pull.head_ref_oid.clone(),
                                base: d.pull.base_ref_name.clone(),
                                action: pulls::Action::Inline {
                                    path: path.to_owned(),
                                    line: n.parse().unwrap_or_default(),
                                    left: snippet.starts_with('-'),
                                    body: feedback.into(),
                                },
                            },
                        ),
                    ));
                }
            }
        }
    } else {
        view = view.child(note(
            k,
            "Select a line to add a comment to the session draft.",
        ));
    }
    view
}

fn add_comment(s: &mut App) {
    let Some(w) = s.source_window() else { return };
    let (Some(key), Some((location, snippet))) = (&w.key, &w.line) else {
        return;
    };
    let comment = w.value(Field::Comment).trim();
    if comment.is_empty() || s.selected.as_ref() != Some(key) || !s.composers.contains_key(key) {
        s.toast("Select an editable session and enter feedback.", None, true);
        return;
    }
    let key = key.clone();
    let context = if let Some(d) = &w.detail {
        format!("{} #{} · ", w.repo, d.pull.number)
    } else {
        String::new()
    };
    let text = format!("\n{context}{location}\n> {snippet}\n{comment}\n");
    s.insert_text(&key, &text);
    s.panel = None;
}

#[test]
fn locations_handle_context_deletions_additions_and_new_files() {
    let mut loc = Location::default();
    let patch="--- a/old file\t\n+++ b/new file\t\n@@ -8,3 +14,2 @@ fn x\n same\n-removed\n--- removed\n+++ added\ndiff --git a/b b/b\n--- /dev/null\n+++ b/b\n@@ -0,0 +1 @@\n+new";
    let lines = patch
        .lines()
        .filter_map(|s| loc.next(s))
        .collect::<Vec<_>>();
    assert_eq!(
        lines,
        [
            ("new file", 14),
            ("old file", 9),
            ("old file", 10),
            ("new file", 15),
            ("b", 1)
        ]
    );
}
