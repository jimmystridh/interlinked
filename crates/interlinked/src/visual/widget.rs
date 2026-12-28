//! Claude Code's visualizer stores the reply in the tool input. Its result
//! is just a receipt. Only the static SVG renderer runs while reading.
use std::collections::VecDeque;
use std::fmt::Write;
use std::sync::{mpsc, Arc, LazyLock};

use agent_history_lib::{ToolCall, ToolStatus};
use resvg::{tiny_skia, usvg};
use rune::{el, row, text, El, Pixels};
use rune_kit::Kit;
use sha2::{Digest, Sha256};

use super::interactive::{Preview, MAX_HTML};
use super::{App, OpenSession};
use crate::workers::{Message, Outbox};

const MAX_CACHED: usize = 12;

pub fn source(call: &ToolCall) -> Option<&str> {
    if call.name != "mcp__visualize__show_widget" || call.status == ToolStatus::Failed {
        return None;
    }
    let code = call.input.get("widget_code")?.as_str()?;
    if code.len() > MAX_HTML {
        return None;
    }
    let code = code.trim();
    (!code.is_empty()).then_some(code)
}

pub fn title(call: &ToolCall) -> String {
    call.input
        .get("title")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 512)
        .unwrap_or("Visualization")
        .replace('_', " ")
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Key {
    hash: [u8; 32],
    dark: bool,
}

pub struct Rendered {
    title: Option<String>,
    description: Option<String>,
    pixels: Pixels,
    ratio: f32,
}

enum State {
    Loading,
    Ready(Rendered),
    Unavailable,
}

#[derive(Default)]
pub struct Cache {
    entries: VecDeque<(Key, State)>,
    renderer: Option<mpsc::SyncSender<(Key, String)>>,
}

impl Cache {
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn finish(&mut self, key: Key, image: Option<Rendered>) -> bool {
        let Some((_, state)) = self.entries.iter_mut().find(|(k, _)| *k == key) else {
            return false;
        };
        *state = image.map_or(State::Unavailable, State::Ready);
        true
    }

    fn image(&mut self, source: &str, dark: bool, out: Outbox) -> &State {
        let key = Key {
            hash: Sha256::digest(source).into(),
            dark,
        };
        let state = if let Some(i) = self.entries.iter().position(|(k, _)| *k == key) {
            self.entries.remove(i).unwrap().1
        } else if crate::is_headless_tooling() {
            // A one-shot snapshot has no event loop to deliver the worker reply.
            render(source, dark).map_or(State::Unavailable, State::Ready)
        } else {
            let renderer = self.renderer.get_or_insert_with(|| {
                let (tx, rx) = mpsc::sync_channel::<(Key, String)>(MAX_CACHED);
                std::thread::spawn(move || {
                    for (key, source) in rx {
                        if !out.send(Message::Widget(key, render(&source, key.dark))) {
                            break;
                        }
                    }
                });
                tx
            });
            match renderer.try_send((key, source.into())) {
                Ok(()) => State::Loading,
                Err(_) => State::Unavailable,
            }
        };
        self.entries.push_front((key, state));
        self.entries.truncate(MAX_CACHED);
        &self.entries[0].1
    }
}

pub fn view(
    s: &App,
    open: &OpenSession,
    call: &ToolCall,
    key: String,
    k: &'static Kit,
) -> Option<El> {
    let code = source(call)?;
    let mut heading = title(call);
    let graphic = if code.starts_with("<svg") || code.starts_with("<?xml") {
        let mut cache = s.pictures.widgets.borrow_mut();
        match cache.image(code, k.dark, s.workers.outbox()) {
            State::Loading => Some(
                text("Preparing graphic…")
                    .font(k.ty.small)
                    .color(k.c.text_muted),
            ),
            State::Ready(image) => {
                if let Some(title) = &image.title {
                    heading.clone_from(title);
                }
                let mut figure = el()
                    .key("reply-widget-svg")
                    .role("img")
                    .label(heading.clone())
                    .w_full()
                    .max_w((image.ratio * 620.).min(690.))
                    .aspect_ratio(image.ratio)
                    .pixels(&image.pixels);
                if let Some(desc) = &image.description {
                    figure = figure.description(desc.clone());
                }
                Some(row().w_full().justify_center().child(figure))
            }
            State::Unavailable => None,
        }
    } else {
        None
    };
    let css = stylesheet(k.dark);
    let html = format!(
        "<style>body{{font:14px system-ui;margin:16px}}svg{{max-width:100%}}{css}</style>{code}"
    );
    Some(Preview { html, app: None }.card(open, code, key, k, Some((heading, graphic))))
}

fn fonts() -> Arc<usvg::fontdb::Database> {
    static FONTS: LazyLock<Arc<usvg::fontdb::Database>> = LazyLock::new(|| {
        let mut db = usvg::fontdb::Database::new();
        #[cfg(target_os = "macos")]
        let (family, paths) = (
            "Helvetica Neue",
            [
                "/System/Library/Fonts/HelveticaNeue.ttc",
                "/System/Library/Fonts/Menlo.ttc",
            ],
        );
        #[cfg(not(target_os = "macos"))]
        let (family, paths) = (
            "DejaVu Sans",
            [
                "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
                "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
            ],
        );
        for path in paths {
            if let Ok(data) = std::fs::read(path) {
                db.load_font_data(data);
            }
        }
        db.set_sans_serif_family(family);
        db.set_monospace_family("Menlo");
        Arc::new(db)
    });
    FONTS.clone()
}

fn render(source: &str, dark: bool) -> Option<Rendered> {
    let doc = roxmltree::Document::parse_with_options(
        source,
        roxmltree::ParsingOptions {
            nodes_limit: 8192,
            allow_dtd: false,
            ..Default::default()
        },
    )
    .ok()?;
    let svg = doc.root_element();
    if svg.tag_name().name() != "svg"
        || svg.descendants().any(|n| {
            matches!(
                n.tag_name().name(),
                "script" | "foreignObject" | "image" | "use" | "filter" | "pattern"
            )
        })
    {
        return None;
    }
    let metadata = |name| {
        svg.children()
            .find(|n| n.has_tag_name(name))
            .and_then(|n| n.text())
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 2048)
            .map(String::from)
    };
    let options = usvg::Options {
        fontdb: fonts(),
        font_family: "sans-serif".into(),
        style_sheet: Some(stylesheet(dark)),
        max_depth: 64,
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    };
    let tree = usvg::Tree::from_xmltree(&doc, &options).ok()?;
    let size = tree.size();
    let ratio = size.width() / size.height();
    if !(0.05..=30.).contains(&ratio) || tree.root().children().is_empty() {
        return None;
    }
    let scale = (1380. / size.width()).min(1240. / size.height());
    let width = (size.width() * scale).round() as u32;
    let height = (size.height() * scale).round() as u32;
    let mut pixmap = tiny_skia::Pixmap::new(width, height)?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    Some(Rendered {
        title: metadata("title"),
        description: metadata("desc"),
        pixels: Pixels::from_rgba(width, height, pixmap.take_demultiplied()),
        ratio,
    })
}

fn stylesheet(dark: bool) -> String {
    let (ink, muted, line, surface) = if dark {
        ("#f0efed", "#c1bfba", "#9b9994", "#292927")
    } else {
        ("#262624", "#555550", "#777771", "#f5f5f2")
    };
    let mut css = format!(
        "
        svg {{ color:{ink} }}
        text {{ font-family:sans-serif }}
        .t,.th {{ font-size:14px; fill:{ink} }}
        .th {{ font-weight:500 }}
        .ts {{ font-size:12px; fill:{muted} }}
        .arr,.leader {{ fill:none; stroke:{line}; stroke-width:1.5 }}
        .leader {{ stroke-dasharray:4 3; stroke-width:1 }}
        .box {{ fill:{surface}; stroke:{line} }}
    "
    );
    for (name, light, mid, deep) in [
        ("blue", "#e6f1fb", "#378add", "#0c447c"),
        ("purple", "#eeedfe", "#7f77dd", "#3c3489"),
        ("teal", "#e1f5ee", "#1d9e75", "#085041"),
        ("coral", "#faece7", "#d85a30", "#712b13"),
        ("pink", "#fbeaf0", "#d4537e", "#72243e"),
        ("gray", "#efefef", "#878787", "#444444"),
        ("green", "#eaf3de", "#639922", "#27500a"),
        ("amber", "#faeeda", "#ba7517", "#633806"),
        ("red", "#fcebeb", "#e24b4a", "#791f1f"),
    ] {
        let (fill, label) = if dark { (deep, light) } else { (light, deep) };
        let class = format!(".c-{name}");
        for shape in ["rect", "circle", "ellipse"] {
            write!(
                css,
                "{shape}{class},{class}>{shape}{{fill:{fill};stroke:{mid}}}"
            )
            .unwrap();
        }
        write!(css, "{class}>text{{fill:{label}}}").unwrap();
    }
    css
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::{blocks, BlockKind};
    use agent_history_lib::{ChatReader, Part};
    use serde_json::json;

    const SVG: &str = r#"<svg width="100%" viewBox="0 0 680 168" xmlns="http://www.w3.org/2000/svg">
        <title>Request count</title><desc>Completed 12</desc>
        <g class="c-blue"><rect x="180" y="12" width="300" height="32" rx="4"/></g>
        <text class="th" x="160" y="28" text-anchor="end" dominant-baseline="central">Completed</text>
        <text class="ts" x="500" y="28" dominant-baseline="central">12</text>
    </svg>"#;

    #[test]
    fn claude_graphic_breaks_up_steps_and_revises_in_place() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("graphic.jsonl");
        let call = json!({"type":"tool_use","id":"chart","name":"mcp__visualize__show_widget",
            "input":{"title":"request_count","widget_code":SVG}});
        let assistant = json!({"type":"assistant","uuid":"a","message":{"role":"assistant","content":[
            {"type":"tool_use","id":"help","name":"mcp__visualize__read_me","input":{}},
            call, {"type":"tool_use","id":"shell","name":"Bash","input":{"command":"ls"}}
        ]}});
        let receipt = json!({"type":"user","uuid":"b","message":{"role":"user","content":[
            {"type":"tool_result","tool_use_id":"chart","content":[{"type":"text","text":"Added to the conversation."}]}
        ]}});
        std::fs::write(&file, format!("{assistant}\n{receipt}\n")).unwrap();
        let (_, mut t) = ChatReader::parse_conversation_file(&file).unwrap();
        let before = blocks(&t);
        assert!(matches!(
            before
                .iter()
                .map(|b| &b.kind)
                .collect::<Vec<_>>()
                .as_slice(),
            [
                BlockKind::Steps(_),
                BlockKind::Widget(1),
                BlockKind::Steps(_)
            ]
        ));
        let Part::ToolCall(chart) = &mut t.turns[0].parts[1] else {
            panic!()
        };
        assert_eq!(source(chart), Some(SVG));
        chart.input["widget_code"] = json!(SVG.replace("12", "15"));
        let after = blocks(&t);
        assert_eq!(before[1].key, after[1].key);
        assert_ne!(before[1].revision, after[1].revision);
        assert_eq!(before[0], after[0]);
        assert_eq!(before[2], after[2]);
    }

    #[test]
    fn labels_values_and_themed_bars_are_painted() {
        for dark in [false, true] {
            let image = render(SVG, dark).unwrap();
            assert_eq!(image.title.as_deref(), Some("Request count"));
            assert_eq!(image.description.as_deref(), Some("Completed 12"));
            let (w, h, bytes) = image.pixels.to_rgba().unwrap();
            assert!(w <= 1380 && h <= 1240);
            let ink = |left: f32, right: f32| {
                bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .enumerate()
                    .filter(|(i, px)| {
                        px[3] > 160
                            && (left..right).contains(&((*i as u32 % w) as f32 * 680. / w as f32))
                    })
                    .count()
            };
            assert!(ink(0., 170.) > 100, "missing label");
            assert!(ink(490., 600.) > 10, "missing value");
            let offset = (w as usize * (h as usize / 6) + w as usize / 2) * 4;
            let fill = &bytes[offset..offset + 4];
            assert_eq!(fill[3], 255);
            assert!(fill[2] > fill[0]);
            assert_eq!(fill[0] < 128, dark);
        }
    }

    #[test]
    fn untrusted_or_unsupported_widgets_never_run_in_the_static_renderer() {
        for source in [
            "<svg><script>alert(1)</script></svg>",
            "<svg><rect width='100' height='20'/><image href='file:///tmp/other.svg'/></svg>",
            "<svg><foreignObject><p>HTML</p></foreignObject></svg>",
            "<!DOCTYPE svg [<!ENTITY x 'test'>]><svg><text>&x;</text></svg>",
            "<svg><g>",
        ] {
            assert!(render(source, false).is_none());
        }
        let mut call = ToolCall::new("x", "other_tool", json!({"widget_code":SVG}));
        assert!(source(&call).is_none());
        call.name = "mcp__visualize__show_widget".into();
        call.status = ToolStatus::Failed;
        assert!(source(&call).is_none());
        call.status = ToolStatus::Succeeded;
        call.input["widget_code"] = json!("x".repeat(MAX_HTML + 1));
        assert!(source(&call).is_none());
    }

    #[test]
    fn worker_paints_the_widget_in_a_folded_transcript() {
        let mut rt = rune::App::new(crate::spec(|| crate::demo_app(false)))
            .headless_runtime((1280., 820.), rune::Env::new(true, 1.));
        let scene = crate::scenes::SCENES
            .iter()
            .find(|(name, _)| *name == "claude-widget")
            .unwrap()
            .1;
        rt.update(move |s, _| scene(s));
        let until = std::time::Instant::now() + std::time::Duration::from_secs(8);
        loop {
            rt.frame(1. / 60.);
            rt.update(|s, _| {
                s.drain();
            });
            if rt.presented("reply-widget-svg").is_some() {
                break;
            }
            assert!(std::time::Instant::now() < until, "missing inline graphic");
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        assert!(rt.state.open.as_ref().unwrap().toggled.is_empty());
        assert!(rt.presented("reply-html").is_some());
    }
}
