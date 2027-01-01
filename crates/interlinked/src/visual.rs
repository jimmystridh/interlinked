//! Native charts and images, with opt-in WebKit previews for interactive replies.
mod interactive;
pub mod resource;
pub mod widget;
pub use interactive::tool_preview;

pub fn preview_file(s: &mut App, html: String) {
    interactive::Preview { html, app: None }.show(s, false);
}
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag};
use rune::{col, el, row, text, El, Pixels};
use rune_kit::{InputEdit, InputTransform, Kit, Markdown};
use serde::Deserialize;

use crate::state::{App, OpenSession};
use crate::workers::Message;

pub fn request(prompt: &str) -> String {
    format!(
        r#"Give a visual reply. For an interactive chart, mockup or other rich illustration, return one complete fenced html block with inline CSS and JavaScript. It runs offline in a sandbox without external URLs, files, storage or network access. For simpler visuals, use fenced visual JSON like {{"title":"Build time (seconds)","bars":[["Before",32],["After",18]]}} or a fenced mermaid flowchart with simple A --> B edges. Use real values only. Markdown can also embed local project images.

{prompt}"#
    )
}

pub struct Bitmap {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}
pub(crate) type Picture = (Pixels, f32);
#[derive(Default)]
pub struct Pictures {
    pub revision: u64,
    pub widgets: RefCell<widget::Cache>,
    cache: RefCell<HashMap<PathBuf, Option<Picture>>>,
}

impl Bitmap {
    pub(crate) fn picture(self) -> Picture {
        (
            Pixels::from_rgba(self.width, self.height, self.rgba),
            self.width as f32 / self.height as f32,
        )
    }
}

fn read(root: &Path, path: &Path) -> Option<Bitmap> {
    const MAX: u64 = 12 * 1024 * 1024;
    read_scaled(root, path, MAX, (1200, 720))
}

/// Decodes an image inside `root`, scaled down to fit `bounds`.
pub(crate) fn read_scaled(
    root: &Path,
    path: &Path,
    max_bytes: u64,
    bounds: (u32, u32),
) -> Option<Bitmap> {
    let root = root.canonicalize().ok()?;
    let path = path.canonicalize().ok()?;
    if !path.starts_with(&root) || !path.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > max_bytes {
        return None;
    }
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let loaded = reader.decode().ok()?;
    let pixels = if loaded.width() > bounds.0 || loaded.height() > bounds.1 {
        loaded.thumbnail(bounds.0, bounds.1)
    } else {
        loaded
    }
    .into_rgba8();
    Some(Bitmap {
        width: pixels.width(),
        height: pixels.height(),
        rgba: pixels.into_raw(),
    })
}

impl Pictures {
    pub fn clear(&mut self) {
        self.widgets.get_mut().clear();
        self.cache.get_mut().clear();
        self.revision += 1;
    }
    pub fn finish(&mut self, path: PathBuf, image: Option<Bitmap>) {
        if let Some(slot) = self.cache.get_mut().get_mut(&path) {
            *slot = image.map(Bitmap::picture);
            self.revision += 1;
        }
    }

    fn image(&self, s: &App, open: &OpenSession, url: &str, k: &Kit) -> Option<El> {
        if url.contains("://") || url.starts_with("data:") {
            return None;
        }
        let root = PathBuf::from(open.meta.path.as_deref()?);
        if !root.is_absolute() || s.demo.as_ref().is_some_and(|d| !root.starts_with(d.path())) {
            return None;
        }
        let path = root.join(url.replace("%20", " "));
        if !path.starts_with(&root)
            || path
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return None;
        }
        if !matches!(
            path.extension()?.to_str()?.to_ascii_lowercase().as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "webp"
        ) {
            return None;
        }
        let mut cache = self.cache.borrow_mut();
        if let Some(entry) = cache.get(&path) {
            let (pixels, ratio) = entry.as_ref()?;
            return Some(
                col()
                    .w_full()
                    .max_w((ratio * 310.).min(690.))
                    .gap(4.)
                    .child(
                        el().w_full()
                            .key("reply-picture")
                            .aspect_ratio(*ratio)
                            .pixels(pixels)
                            .clip_rounded(6.),
                    )
                    .child(
                        text(path.file_name()?.to_string_lossy().to_string())
                            .font(k.ty.small)
                            .color(k.c.text_muted),
                    ),
            );
        }
        if cache.len() < 12 {
            cache.insert(path.clone(), None);
            let out = s.workers.outbox();
            let demo = s.demo.as_ref().map(|d| d.path().to_owned());
            std::thread::spawn(move || {
                let allowed = demo.is_none_or(|d| {
                    root.canonicalize()
                        .ok()
                        .zip(d.canonicalize().ok())
                        .is_some_and(|(p, r)| p.starts_with(r))
                });
                let result = if allowed { read(&root, &path) } else { None };
                out.send(Message::Picture(path, result));
            });
        }
        None
    }
}

#[derive(Deserialize)]
struct Chart {
    title: String,
    bars: Vec<(String, f64)>,
}

pub(crate) fn chart(source: &str, k: &Kit) -> Option<El> {
    let chart: Chart = serde_json::from_str(source).ok()?;
    if chart.title.len() > 180
        || chart.bars.is_empty()
        || chart.bars.len() > 20
        || chart
            .bars
            .iter()
            .any(|(label, v)| label.len() > 90 || !v.is_finite() || *v < 0.)
    {
        return None;
    }
    let max = chart
        .bars
        .iter()
        .map(|(_, v)| *v)
        .fold(0., f64::max)
        .max(f64::MIN_POSITIVE);
    let mut card = col()
        .w_full()
        .padding(15.)
        .radius(k.radius.lg)
        .border(1., k.c.border_weak)
        .gap(10.)
        .child(
            text(chart.title)
                .font(k.ty.ui_medium)
                .color(k.c.text_base)
                .wrap_anywhere(),
        );
    for (name, value) in chart.bars {
        card = card.child(
            row()
                .w_full()
                .gap(10.)
                .center_y()
                .child(
                    text(name)
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .w_frac(0.25)
                        .truncate(),
                )
                .child(
                    row()
                        .grow(1.)
                        .h(12.)
                        .fill(k.c.surface_raised_base)
                        .radius(4.)
                        .child(
                            el().h_full()
                                .w_frac((value / max) as f32)
                                .fill(k.c.border_focus)
                                .radius(4.),
                        ),
                )
                .child(
                    text(value.to_string())
                        .font(k.ty.small_medium)
                        .color(k.c.text_base),
                ),
        );
    }
    Some(card.key("reply-chart"))
}

fn diagram(source: &str, k: &Kit) -> Option<El> {
    let mut lines = source
        .split(['\n', ';'])
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let header = lines.next()?;
    if !matches!(
        header,
        "flowchart LR" | "graph LR" | "flowchart TD" | "graph TD" | "flowchart TB" | "graph TB"
    ) {
        return None;
    }
    let mut group = col().w_full().gap(6.);
    let mut count = 0;
    for line in lines {
        let nodes: Vec<_> = line.split("-->").map(str::trim).collect();
        if nodes.len() < 2
            || nodes.len() > 8
            || count > 15
            || nodes
                .iter()
                .any(|n| n.is_empty() || n.len() > 120 || n.contains(['{', '|', '<', '>']))
        {
            return None;
        }
        let mut chain = row().w_full().center_y().gap(6.);
        for (i, node) in nodes.iter().enumerate() {
            if i > 0 {
                chain = chain.child(text("→").font(k.ty.ui_medium).color(k.c.text_muted));
            }
            let label = node
                .split_once('[')
                .and_then(|(_, s)| s.strip_suffix(']'))
                .unwrap_or(node)
                .trim_matches('"');
            chain = chain.child(
                col()
                    .grow(1.)
                    .min_w(0.)
                    .padding(10.)
                    .center()
                    .radius(k.radius.md)
                    .border(1., k.c.border_focus)
                    .child(
                        text(label.to_owned())
                            .wrap_anywhere()
                            .color(k.c.text_base)
                            .font(k.ty.ui_medium),
                    ),
            );
        }
        group = group.child(chain);
        count += 1;
    }
    (count > 0).then(|| group.key("reply-diagram"))
}

fn markdown(open: &OpenSession, source: &str, k: &'static Kit) -> El {
    let key = open.key.clone();
    let menu_key = key.clone();
    Markdown::new(source.to_owned())
        .input_transform(InputTransform::new(|source| {
            agent_history_lib::file_citation_links(source)
                .into_iter()
                .map(|(range, link)| InputEdit::new(range, link))
                .collect()
        }))
        .wrap_anywhere(true)
        .selectable(true)
        .link_help(|link| {
            crate::browser::loopback_url(link)
                .then(|| format!("{link}\n⌘-click to open in your default browser"))
        })
        .link_help_key(())
        .on_link_secondary(move |_: &mut App, link, press, tx| {
            crate::links::open_link_menu(&menu_key, link, press, tx)
        })
        .on_link_tx(move |s: &mut App, link: &str, tx: &mut rune::Tx| {
            s.select(key.clone());
            s.follow_link(link, tx)
        })
        .build(k)
        .w_full()
}

pub fn show_visual(s: &mut App, result: Result<String, String>, dark: bool) {
    match result {
        Ok(html) => interactive::Preview { html, app: None }.show(s, dark),
        Err(error) => s.toast("Couldn’t open visualization", Some(error), true),
    }
}

fn reference(line: &str) -> Option<String> {
    let line = line.trim();
    if let Some(name) = line
        .strip_prefix("::codex-inline-vis{")
        .and_then(|s| s.strip_suffix('}'))
    {
        let name = name.trim().strip_prefix("file=\"")?.strip_suffix('"')?;
        return (!name.is_empty() && !name.contains('"')).then(|| name.to_owned());
    }
    let raw = line
        .strip_prefix("\u{e200}visualize\u{e202}")?
        .strip_suffix('\u{e201}')?;
    let payload: serde_json::Value = serde_json::from_str(raw).ok()?;
    let path = payload["path"].as_str()?;
    (Path::new(path).is_absolute()
        || path.as_bytes().get(1..3) == Some(b":\\")
        || path.as_bytes().get(1..3) == Some(b":/"))
    .then(|| path.to_owned())
}

fn visual_card(open: &OpenSession, file: String, k: &'static Kit) -> El {
    let key = open.key.clone();
    let cwd = open.meta.path.clone().unwrap_or_default();
    let label = file
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("Visualization")
        .to_owned();
    row()
        .w_full()
        .center_y()
        .gap(10.)
        .padding(12.)
        .radius(k.radius.md)
        .border(1., k.c.border_weak)
        .child(
            col()
                .grow(1.)
                .min_w(0.)
                .child(
                    text(label)
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base)
                        .truncate(),
                )
                .child(
                    text("Interactive visualization · Offline")
                        .font(k.ty.small)
                        .color(k.c.text_muted),
                ),
        )
        .child(
            rune_kit::Button::new("Open preview")
                .variant(rune_kit::ButtonVariant::Submit)
                .on_press(move |s: &mut App| {
                    if s.demo.is_some() {
                        s.toast("Interactive previews are disabled in the demo", None, false);
                        return;
                    }
                    let route = s.session_route(&key);
                    let out = s.workers.outbox();
                    let home = s.roots.codex_home.clone();
                    let (file, key, cwd) = (file.clone(), key.clone(), cwd.clone());
                    std::thread::spawn(move || {
                        let result = route.and_then(|route| {
                            if let Some(route) = route {
                                use interlinked_host::protocol::{Event, Request};
                                let native = route.native_key(&key)?;
                                return match crate::computers::ssh::fetch(
                                    &route.host.destination,
                                    Request::Visualization {
                                        cwd: route.cwd,
                                        key: native,
                                        file,
                                        archived: route.archived,
                                    },
                                )? {
                                    Event::Visualization(html) => Ok(html),
                                    _ => anyhow::bail!("Unexpected response from remote computer"),
                                };
                            }
                            interlinked_host::workspace::visualization(&cwd, &home, &key.id, &file)
                        });
                        out.send(crate::workers::Message::OpenVisual(
                            result.map_err(|e| e.to_string()),
                            k.dark,
                        ));
                    });
                })
                .build(k)
                .key("reply-visualization"),
        )
}

pub fn reply(s: &App, open: &OpenSession, source: &str, k: &'static Kit) -> El {
    if source.len() <= 512 * 1024
        && (source.contains("\u{e200}visualize\u{e202}") || source.contains("::codex-inline-vis{"))
    {
        let mut code = Parser::new(source)
            .into_offset_iter()
            .filter_map(|(event, span)| {
                matches!(event, Event::Start(Tag::CodeBlock(_)) | Event::Code(_)).then_some(span)
            })
            .peekable();
        let (mut start, mut from, mut count) = (0, 0, 0);
        let mut body = col().w_full().gap(12.);
        for line in source.split_inclusive('\n') {
            let end = start + line.len();
            while code.peek().is_some_and(|r| r.end <= start) {
                code.next();
            }
            if count < 24 && !code.peek().is_some_and(|r| r.start < end) {
                if let Some(file) = reference(line) {
                    let before = source[from..start].trim();
                    if !before.is_empty() {
                        body = body.child(reply_body(s, open, before, k));
                    }
                    body = body
                        .child(visual_card(open, file, k).key(format!("visualization/{start}")));
                    from = end;
                    count += 1;
                }
            }
            start = end;
        }
        if count > 0 {
            let tail = source[from..].trim();
            if !tail.is_empty() {
                body = body.child(reply_body(s, open, tail, k));
            }
            return body;
        }
    }
    reply_body(s, open, source, k)
}

fn reply_body(s: &App, open: &OpenSession, source: &str, k: &'static Kit) -> El {
    if source.len() > 512 * 1024
        || !(source.contains("![")
            || source.contains("visual")
            || source.contains("mermaid")
            || source.contains("html"))
    {
        return markdown(open, source, k);
    }
    let mut parts = col().w_full().gap(12.);
    let mut from = 0;
    let mut count = 0;
    for (event, span) in Parser::new(source).into_offset_iter() {
        if span.start < from || count >= 24 {
            continue;
        }
        let visual = match event {
            Event::Start(Tag::Image { dest_url, .. }) => s.pictures.image(s, open, &dest_url, k),
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(lang)))
                if matches!(lang.as_ref(), "visual" | "mermaid" | "html" | "visual-html") =>
            {
                let Some((header, body)) = source[span.clone()].split_once('\n') else {
                    continue;
                };
                let fence = header.trim().trim_end_matches(lang.as_ref()).trim();
                let Some(body) = body.trim_end().strip_suffix(fence) else {
                    continue;
                };
                if lang.as_ref() == "visual" {
                    chart(body.trim(), k)
                } else if lang.as_ref() == "mermaid" {
                    diagram(body.trim(), k)
                } else {
                    interactive::html_preview(open, body, &source[span.clone()], span.start, k)
                }
            }
            _ => None,
        };
        if let Some(view) = visual {
            let before = source[from..span.start].trim();
            if !before.is_empty() {
                parts = parts.child(markdown(open, before, k));
            }
            parts = parts.child(view);
            from = span.end;
            count += 1;
        }
    }
    if count == 0 {
        return markdown(open, source, k);
    }
    let after = source[from..].trim();
    if !after.is_empty() {
        parts = parts.child(markdown(open, after, k));
    }
    parts
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{demo_app, spec};

    #[test]
    fn recorded_and_live_file_citations_open_their_links_and_copy_as_written() {
        use agent_history_lib::{transcript::TranscriptBuilder, Part, Role};

        const SAVED: &str = "https://docs.google.com/document/d/fixture_A123/edit?usp=drivesdk";
        const LIVE: &str = "https://docs.google.com/document/d/fixture_B456/edit?usp=drivesdk";
        let citation =
            |url: &str| format!(r#":codex-file-citation{{path="{url}" purpose="output"}}"#);
        let saved = format!("Styrelsen\n\n{}", citation(SAVED));
        let live = citation(LIVE);
        let board = rune::clipboard::memory();
        let mut rt = rune::App::new(spec(|| demo_app(false)))
            .headless_runtime((1280., 820.), rune::Env::new(true, 1.));
        rt.use_clipboard(&board);
        rt.update(|s, _| {
            crate::scenes::open(s, "Fix flaky webhook");
            let open = s.open.as_mut().unwrap();
            open.generation = 0;
            let mut transcript = TranscriptBuilder::new();
            transcript.push(
                "reply",
                Role::Assistant,
                Default::default(),
                Part::Text {
                    key: "saved".into(),
                    text: saved.clone(),
                },
            );
            let transcript = transcript.finish();
            let mut preview = crate::conversation::Preview::new(&transcript, String::new());
            preview.message_id = "live".into();
            preview.reply = live.clone();
            s.composers.get_mut(&open.key).unwrap().preview = Some(preview);
            open.set_transcript(transcript.into());
        });
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        let elements = rt.elements();
        let mut text = elements.iter().filter_map(|e| e.text.as_deref());
        assert!(text.clone().any(|t| t == "Styrelsen"));
        assert!(!text.any(|t| t.contains(":codex-file-citation")));
        for (url, copy, original) in [
            (SAVED, "copy-message/part/saved", saved),
            (LIVE, "copy-message/preview/live/reply", live),
        ] {
            assert!(elements.iter().any(|e| {
                e.role == "link"
                    && e.key.as_deref() == Some(url)
                    && e.text
                        .as_deref()
                        .is_some_and(|t| t.starts_with("Google Docs"))
            }));
            rt.click(url);
            assert_eq!(rt.take_url_requests(), [url]);
            rt.click(copy);
            assert_eq!(board.text().as_deref(), Some(&original));
        }
    }

    #[test]
    fn codex_visualizations_are_actionable_outside_code_only() {
        let marker =
            "\u{e200}visualize\u{e202}{\"path\":\"/project/work/running-apps.html\"}\u{e201}";
        assert_eq!(
            reference(marker).as_deref(),
            Some("/project/work/running-apps.html")
        );
        assert_eq!(
            reference("::codex-inline-vis{file=\"chart.html\"}").as_deref(),
            Some("chart.html")
        );
        assert!(reference("\u{e200}visualize\u{e202}{\"path\":\"a.html\"}\u{e201}").is_none());
        for (body, visible) in [
            (format!("Preview\n\n{marker}\n\nMore"), true),
            (format!("before {marker}"), false),
            (format!("```text\n{marker}\n```"), false),
        ] {
            let mut rt = rune::App::new(spec(|| demo_app(false)))
                .headless_runtime((1280., 820.), rune::Env::new(true, 1.));
            rt.update(|s, _| {
                crate::scenes::SCENES
                    .iter()
                    .find(|(name, _)| *name == "visual-reply")
                    .unwrap()
                    .1(s);
                let open = s.open.as_mut().unwrap();
                let mut t = open.transcript.take().unwrap();
                let agent_history_lib::Part::Text { text, .. } =
                    &mut std::sync::Arc::make_mut(&mut t).turns[1].parts[0]
                else {
                    unreachable!()
                };
                *text = body;
                open.set_transcript(t);
            });
            for _ in 0..8 {
                rt.frame(1. / 60.);
            }
            assert_eq!(rt.presented("reply-visualization").is_some(), visible);
        }
    }

    #[test]
    fn both_live_and_recorded_replies_render_charts_and_diagrams() {
        let mut rt = rune::App::new(spec(|| demo_app(false)))
            .headless_runtime((1280., 820.), rune::Env::new(true, 1.));
        let scene = crate::scenes::SCENES
            .iter()
            .find(|(name, _)| *name == "visual-reply")
            .unwrap()
            .1;
        rt.update(move |s, _| scene(s));
        for _ in 0..8 {
            rt.frame(1. / 60.);
        }
        for key in ["reply-chart", "reply-diagram"] {
            assert!(rt.presented(key).is_some(), "{key}");
        }
        rt.update(|s, _| {
            let open = s.open.as_mut().unwrap();
            let t = open.transcript.take().unwrap();
            let agent_history_lib::Part::Text { text, .. } = &t.turns[1].parts[0] else {
                unreachable!()
            };
            let mut preview = crate::conversation::Preview::new(&Default::default(), String::new());
            preview.reply = text.clone();
            open.transcript = Some(Default::default());
            open.blocks.clear();
            s.composers.get_mut(&open.key).unwrap().preview = Some(preview);
        });
        for _ in 0..8 {
            rt.frame(1. / 60.);
        }
        for key in ["reply-chart", "reply-diagram"] {
            assert!(rt.presented(key).is_some(), "{key}");
        }
    }
    #[test]
    fn a_markdown_image_arrives_from_the_worker_and_is_painted() {
        let mut rt = rune::App::new(spec(|| demo_app(false)))
            .headless_runtime((1180., 820.), rune::Env::new(true, 1.));
        rt.update(|s, _| {
            crate::scenes::open(s, "Fix flaky webhook");
            let dir = s.demo.as_ref().unwrap().path();
            std::fs::write(
                dir.join("sample.png"),
                include_bytes!("../tests/golden/codex-dark.png"),
            )
            .unwrap();
            let open = s.open.as_mut().unwrap();
            open.meta.path = Some(dir.display().to_string());
            open.generation = 0;
            let mut preview =
                crate::conversation::Preview::new(open.transcript.as_ref().unwrap(), String::new());
            preview.reply = "![Sample](sample.png)".into();
            s.composers.get_mut(&open.key).unwrap().preview = Some(preview);
        });
        // The first frame starts the image worker and can include cold font loading.
        rt.frame(1. / 60.);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(8);
        while rt.presented("reply-picture").is_none() {
            rt.update(|s, _| {
                s.drain();
            });
            rt.frame(1. / 60.);
            if rt.presented("reply-picture").is_some() {
                break;
            }
            assert!(std::time::Instant::now() < until, "image did not render");
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
    }

    #[test]
    fn local_images_are_decoded_within_the_working_directory() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let path = root.join("sample.png");
        std::fs::write(&path, include_bytes!("../tests/golden/codex-dark.png")).unwrap();
        let pic = read(&root, &path).unwrap();
        assert!(pic.width <= 1200 && pic.height <= 720);
        std::fs::rename(&path, d.path().join("outside.png")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(d.path().join("outside.png"), &path).unwrap();
        assert!(read(&root, &path).is_none());
        let k = rune_theme_opencode::kit(false);
        assert!(chart(r#"{"title":"bad","bars":[["x",-1]]}"#, k).is_none());
        assert!(diagram("flowchart LR\nA-->B", k).is_some());
        assert!(diagram("graph TD\n<script>", k).is_none());
    }
}
