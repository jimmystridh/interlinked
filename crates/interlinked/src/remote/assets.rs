//! The web app's files, built into the binary. Its colours, fonts and icons come from the same
//! OpenCode theme as the Mac app.
use crate::view::glyphs;
use axum::{
    extract::{Path, Query},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use rune::Icon;
use rune_theme_opencode::{icons, provider_icons, FONTS, THEME};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{borrow::Cow, fmt::Write, sync::LazyLock};

const HTML: &str = "text/html; charset=utf-8";
const JS: &str = "text/javascript; charset=utf-8";
const CSS: &str = "text/css; charset=utf-8";
const SVG: &str = "image/svg+xml";
const FONT: &str = "font/ttf";

macro_rules! files {
    ($($path:literal => $file:literal, $kind:expr;)*) => {
        const FILES: &[(&str, &str, &str, &str)] =
            &[$(($path, $file, $kind, include_str!(concat!("mobile/", $file)))),*];
    };
}
files! {
    "/" => "index.html", HTML;
    "/app.css" => "app.css", CSS;
    "/app.js" => "app.js", JS;
    "/dom.js" => "dom.js", JS;
    "/markdown.js" => "markdown.js", JS;
    "/sync.js" => "sync.js", JS;
    "/terminal.js" => "terminal.js", JS;
    "/transcript.js" => "transcript.js", JS;
    "/work.js" => "work.js", JS;
    "/icon.svg" => "icon.svg", SVG;
    "/vendor/addon-fit.js" => "vendor/addon-fit.js", JS;
    "/vendor/marked.js" => "vendor/marked.js", JS;
    "/vendor/xterm.css" => "vendor/xterm.css", CSS;
    "/vendor/xterm.js" => "vendor/xterm.js", JS;
    "/vendor/LICENSES.txt" => "vendor/LICENSES.txt", "text/plain; charset=utf-8";
}

const WORKER: &str = include_str!("mobile/worker.js");
/// iOS ignores SVG icons on the Home Screen.
const HOME_ICON: &[u8] = include_bytes!("mobile/icon.png");
const FONT_FILES: [&str; 3] = ["inter.ttf", "mono.ttf", "mono-medium.ttf"];

const ICONS: &[(&str, &Icon)] = &[
    ("archive", &icons::ARCHIVE),
    ("attach", &icons::PLUS),
    ("back", &icons::CHEVRON_LEFT),
    ("branch", &icons::BRANCH),
    ("brain", &icons::BRAIN),
    ("check", &icons::CHECK),
    ("chevron", &icons::CHEVRON_RIGHT),
    ("close", &icons::CLOSE),
    ("copy", &icons::COPY),
    ("down", &icons::ARROW_DOWN_TO_LINE),
    ("edit", &icons::EDIT),
    ("file", &icons::OPEN_FILE),
    ("files", &icons::FILE_TREE),
    ("folder", &icons::FOLDER),
    ("fork", &icons::FORK),
    ("globe", &icons::GLOBE),
    ("info", &icons::INFO),
    ("more", &icons::OUTLINE_DOTS),
    ("new", &icons::NEW_SESSION),
    ("notifications", &icons::NOTIFICATIONS),
    ("plan", &icons::CHECKLIST),
    ("plus", &icons::PLUS),
    ("refresh", &icons::REFRESH),
    ("reset", &icons::RESET),
    ("review", &icons::REVIEW),
    ("search", &icons::MAGNIFYING_GLASS),
    ("select", &icons::CHEVRON_DOWN),
    ("settings", &icons::SETTINGS_GEAR),
    ("share", &icons::SHARE),
    ("shield", &icons::SHIELD),
    ("sliders", &icons::SLIDERS),
    ("steer", &icons::OUTLINE_STEER),
    ("stop", &icons::STOP),
    ("task", &icons::TASK),
    ("terminal", &icons::TERMINAL),
    ("trash", &icons::TRASH),
    ("undo", &icons::OUTLINE_UNDO),
    ("unread", &icons::STATUS),
    ("voice", &icons::WAVEFORM),
    ("warning", &icons::WARNING),
    ("keyboard", &glyphs::KEYBOARD),
    ("restore", &glyphs::RESTORE),
    ("send", &glyphs::SEND),
    ("snooze", &glyphs::SNOOZE),
    ("star", &glyphs::STAR),
    ("starred", &glyphs::STAR_FILLED),
];

/// Harness marks by the provider ID that Sessions carry.
const PROVIDERS: [(&str, &str); 3] = [
    ("claudeAgent", "anthropic"),
    ("codex", "openai"),
    ("antigravity", "google"),
];

fn stylesheet() -> String {
    let theme: Value = serde_json::from_str(THEME).unwrap();
    let mut css = String::new();
    for (family, weight, file) in [
        ("Inter", "100 900", FONT_FILES[0]),
        ("IBM Plex Mono", "400", FONT_FILES[1]),
        ("IBM Plex Mono", "500", FONT_FILES[2]),
    ] {
        writeln!(css, "@font-face{{font-family:\"{family}\";font-weight:{weight};font-display:swap;src:url(/fonts/{file}) format(\"truetype\")}}").unwrap();
    }
    for mode in ["light", "dark"] {
        let vars = |css: &mut String, values: &Value, used: &dyn Fn(&str) -> bool| {
            for (name, value) in values.as_object().unwrap() {
                if let (true, Some(value)) = (used(name), value.as_str()) {
                    write!(css, "--{name}:{value};").unwrap();
                }
            }
        };
        if mode == "dark" {
            css.push_str("@media (prefers-color-scheme:dark){");
        }
        css.push_str(":root{");
        vars(&mut css, &theme[mode], &|name| {
            name.starts_with("v2-") || name.starts_with("syntax-")
        });
        vars(&mut css, &theme["shadows"][mode], &|name| {
            name.starts_with("v2-elevation")
        });
        css.push('}');
        if mode == "dark" {
            css.push('}');
        }
        css.push('\n');
    }
    css
}

fn sprite() -> String {
    let mut svg = String::from("<svg xmlns=\"http://www.w3.org/2000/svg\">");
    let marks = PROVIDERS
        .iter()
        .filter_map(|(id, mark)| Some((*id, provider_icons::named(mark)?)));
    for (id, icon) in ICONS.iter().copied().chain(marks) {
        let (view, body) = (icon.view, icon.body);
        write!(
            svg,
            "<symbol id=\"{id}\" viewBox=\"0 0 {view} {view}\" fill=\"none\">{body}</symbol>"
        )
        .unwrap();
    }
    svg.push_str("</svg>");
    svg
}

static STYLES: LazyLock<String> = LazyLock::new(stylesheet);
static SPRITE: LazyLock<String> = LazyLock::new(sprite);
/// Names the browser's cache, so an updated Interlinked never runs beside older files.
static VERSION: LazyLock<String> = LazyLock::new(|| {
    let mut all = format!("{WORKER}{}{}", *STYLES, *SPRITE);
    all.extend(FILES.iter().map(|file| file.3));
    super::digest(&all)[..8]
        .iter()
        .fold(String::new(), |mut hex, byte| {
            write!(hex, "{byte:02x}").unwrap();
            hex
        })
});

fn reply(kind: &'static str, body: impl IntoResponse) -> Response {
    ([(header::CONTENT_TYPE, kind)], body).into_response()
}

/// Debug builds read the file from the checkout, so a refresh shows an edit.
fn text(file: &str, built_in: &'static str) -> Cow<'static, str> {
    if cfg!(debug_assertions) {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/remote/mobile")
            .join(file);
        if let Ok(text) = std::fs::read_to_string(path) {
            return text.into();
        }
    }
    built_in.into()
}

#[derive(Deserialize)]
struct Install {
    pair: Option<String>,
}

/// A Home Screen app has its own storage on iOS, so the code travels in its first address.
fn manifest(pair: Option<&str>) -> Value {
    let code = pair.filter(|c| c.len() == 12 && c.bytes().all(|b| b.is_ascii_digit()));
    json!({"name":"Interlinked","short_name":"Interlinked","id":"/","scope":"/","display":"standalone",
        "start_url":code.map_or("/".into(), |code| format!("/#pair={code}")),
        "background_color":"#161616","theme_color":"#161616",
        "icons":[{"src":"/icon.png","sizes":"512x512","type":"image/png"},
            {"src":"/icon.svg","sizes":"any","type":"image/svg+xml"}]})
}

pub(super) fn routes(api: Router) -> Router {
    let mut router = api;
    for &(path, file, kind, built_in) in FILES {
        router = router.route(
            path,
            get(move || async move { reply(kind, text(file, built_in)) }),
        );
    }
    router
        .route(
            "/worker.js",
            get(|| async {
                let worker = text("worker.js", WORKER).replace("__VERSION__", &VERSION);
                reply(JS, worker)
            }),
        )
        .route("/theme.css", get(|| async { reply(CSS, STYLES.as_str()) }))
        .route("/icons.svg", get(|| async { reply(SVG, SPRITE.as_str()) }))
        .route("/icon.png", get(|| async { reply("image/png", HOME_ICON) }))
        .route(
            "/fonts/{file}",
            get(|Path(file): Path<String>| async move {
                match FONT_FILES.iter().position(|name| *name == file) {
                    Some(i) => reply(FONT, FONTS[i]),
                    None => StatusCode::NOT_FOUND.into_response(),
                }
            }),
        )
        .route(
            "/app.webmanifest",
            get(|Query(install): Query<Install>| async move {
                let manifest = manifest(install.pair.as_deref());
                reply("application/manifest+json", manifest.to_string())
            }),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_and_colour_the_web_app_uses_is_served() {
        let has = |name: &str| SPRITE.contains(&format!("id=\"{name}\""));
        for (id, _) in PROVIDERS {
            assert!(has(id), "{id}");
        }
        let source: String = FILES
            .iter()
            .filter(|f| !f.1.starts_with("vendor/"))
            .map(|f| f.3)
            .collect();
        for (marker, end) in [("icon(\"", '"'), ("/icons.svg#", '"')] {
            for used in source.split(marker).skip(1) {
                let name = used.split(end).next().unwrap();
                assert!(name.is_empty() || has(name), "{name}");
            }
        }
        for used in source.split("var(--").skip(1) {
            let name = used.split([')', ',']).next().unwrap();
            let declared = format!("--{name}:");
            assert!(
                STYLES.contains(&declared) || source.contains(&declared),
                "{name}"
            );
        }
    }

    #[test]
    fn only_a_pairing_code_enters_the_installed_address() {
        assert_eq!(manifest(None)["start_url"], "/");
        assert_eq!(manifest(Some("//evil.test"))["start_url"], "/");
        let code = Some("012345678901");
        assert_eq!(manifest(code)["start_url"], "/#pair=012345678901");
    }
}
