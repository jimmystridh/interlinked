//! T3 visits are timestamps. The linked reader and desktop use the same stable
//! transcript block keys, independent of wrapping, tool expansion or window size.
use super::{
    bridge::{self, Read, Row},
    digest, secret,
    server::Host,
};
use crate::{
    blocks,
    catalog::SessionKey,
    state::{transcript_text, App},
};
use agent_history_lib::Transcript;
use anyhow::{ensure, Context, Result};
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Response},
    Json,
};
use rune::{El, IntersectionSpec, ScrollSource, Tx};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU8, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

#[derive(Default, Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Progress {
    pub changed: i64,
    pub visited: Option<i64>,
    pub phone: Option<i64>,
    pub desktop: Option<i64>,
    pub anchor: Option<String>,
}

impl Progress {
    pub fn opened(&self) -> Option<i64> {
        self.phone.max(self.desktop)
    }
}

fn progress<'a>(app: &'a App, key: &SessionKey) -> Option<&'a Progress> {
    app.work.records.get(&key.row_key())?.reading.as_ref()
}

fn update(app: &mut App, key: &SessionKey, change: impl FnOnce(&mut Progress)) {
    let mut record = app
        .composers
        .get(key)
        .map(|c| c.record.clone())
        .or_else(|| app.work.records.get(&key.row_key()).cloned())
        .unwrap_or_default();
    let before = record.reading.as_ref().map(|r| (r.visited, r.opened()));
    let p = record.reading.get_or_insert_default();
    change(p);
    p.changed = app.now_ms().max(p.changed + 1);
    if let Some(c) = app.composers.get_mut(key) {
        c.record.reading.clone_from(&record.reading);
    }
    if before != record.reading.as_ref().map(|r| (r.visited, r.opened())) {
        app.remote.notify(false);
    }
    app.work.set(key, Some(record));
}

pub(super) fn visit(app: &mut App, key: &SessionKey, at: i64, opened: bool) {
    let now = app.now_ms();
    let at = at.min(now);
    update(app, key, |p| {
        p.visited = Some(p.visited.unwrap_or(at).max(at));
        if opened || p.phone.is_none() {
            p.phone = Some(now)
        }
    });
}

pub(super) fn unread(app: &mut App, key: &SessionKey) {
    update(app, key, |p| p.visited = None);
}

pub(crate) fn unseen(app: &App, key: &SessionKey, activity: i64) -> bool {
    progress(app, key).is_some_and(|p| p.visited.is_none_or(|t| t < activity))
}

pub(crate) fn from_phone(app: &App) -> Option<SessionKey> {
    app.work
        .records
        .iter()
        .filter_map(|(id, r)| {
            let p = r.reading.as_ref()?;
            let at = p.phone?;
            if p.desktop.is_some_and(|t| t >= at) {
                return None;
            }
            Some((at, id))
        })
        .max_by_key(|(at, _)| *at)
        .and_then(|(_, id)| {
            app.items().iter().find_map(|row| match row {
                crate::catalog::SidebarItem::Session(key) if &key.row_key() == id => {
                    Some(key.clone())
                }
                _ => None,
            })
        })
}

pub(crate) fn resume(app: &mut App, key: &SessionKey, tx: &mut Tx) {
    app.select(key.clone());
    if let Some(anchor) = progress(app, key).and_then(|p| p.anchor.clone()) {
        tx.scroll_center_in_instant(format!("transcript-scroll/{}", key.row_key()), anchor);
    } else {
        tx.scroll_to_bottom_instant(format!("transcript-scroll/{}", key.row_key()));
    }
    let now = app.now_ms();
    update(app, key, |p| {
        p.desktop = Some(now);
        p.visited = Some(now);
    });
}

#[derive(Default)]
pub(crate) struct Viewport {
    height: f32,
    user: Arc<AtomicU8>,
}

impl Viewport {
    pub fn track(&self, element: El, key: &SessionKey) -> El {
        let key = key.clone();
        let k = key.clone();
        let user = self.user.clone();
        element
            .on_scroll_offset(move |p| {
                if matches!(p.source, ScrollSource::Direct | ScrollSource::Momentum) {
                    user.store(
                        if p.max[1] - p.offset[1] < 2. { 2 } else { 1 },
                        Ordering::Relaxed,
                    );
                }
            })
            .on_layout(move |s: &mut App, [_, _, _, height]| {
                if let Some(o) = s
                    .open
                    .iter_mut()
                    .chain(&mut s.split.other)
                    .find(|o| o.key == k)
                {
                    o.reading.height = height;
                }
            })
            .on_visible(move |s: &mut App, visible, tx: &mut Tx| {
                if !visible
                    || s.scope != agent_history_lib::SessionScope::Live
                    || s.selected.as_ref() != Some(&key)
                {
                    return;
                }
                if let Some(anchor) = progress(s, &key).and_then(|p| p.anchor.as_ref()) {
                    tx.scroll_center_in_instant(
                        format!("transcript-scroll/{}", key.row_key()),
                        anchor.clone(),
                    );
                }
                let now = s.now_ms();
                update(s, &key, |p| {
                    p.desktop = Some(now);
                    p.visited = Some(now);
                });
            })
    }

    pub fn observe(&self, element: El, key: &SessionKey, block: &str) -> El {
        if self.height < 2. {
            return element;
        }
        let spec = IntersectionSpec::new()
            .root(format!("transcript-scroll/{}", key.row_key()))
            .root_margin([1. - self.height / 2., 0., -self.height / 2., 0.]);
        let key = key.clone();
        let block = block.to_owned();
        let user = self.user.clone();
        element.on_intersection(spec, move |s: &mut App, hit, tx: &mut Tx| {
            tx.live_only();
            if !hit.is_intersecting
                || s.selected.as_ref() != Some(&key)
                || s.scope != agent_history_lib::SessionScope::Live
            {
                return;
            }
            let mode = user.load(Ordering::Relaxed);
            if mode == 0 {
                return;
            }
            let anchor = (mode == 1).then(|| block.clone());
            if progress(s, &key).and_then(|p| p.anchor.as_ref()) == anchor.as_ref() {
                return;
            }
            let now = s.now_ms();
            update(s, &key, |p| {
                p.anchor = anchor;
                p.desktop = Some(now);
                p.visited = Some(now)
            });
        })
    }
}

struct Access {
    thread: String,
    expires: Instant,
    opened: bool,
    sequence: u64,
}

#[derive(Default)]
pub(super) struct Readers(HashMap<[u8; 32], Access>);

pub(super) fn link(app: &mut App, key: &SessionKey, recent: bool) -> Result<String> {
    let addr = app.remote.address.context("Pair the phone first")?;
    let entry = if recent {
        app.catalog
            .live()
            .entries()
            .filter(|e| bridge::exposed(app, e))
            .filter_map(|e| Some((progress(app, &e.key())?.desktop?, e)))
            .max_by_key(|(at, _)| *at)
            .map(|(_, e)| e)
            .context("Open a shared session on the Mac first.")?
    } else {
        app.catalog.live().get(key).context("Session unavailable")?
    };
    let thread = bridge::thread_id(app, &entry.key());
    let readers = &mut app.remote.readers.0;
    readers.retain(|_, r| r.expires > Instant::now());
    ensure!(
        readers.len() < 32,
        "Too many open reading links. Try again later."
    );
    let token = secret();
    readers.insert(
        digest(&token),
        Access {
            thread,
            expires: Instant::now() + Duration::from_secs(120),
            opened: false,
            sequence: 0,
        },
    );
    Ok(format!("[Continue reading](http://{addr}/read#{token}) · Private link, open once within two minutes. Scroll to save your place."))
}

pub(super) async fn page() -> Response {
    ([("content-security-policy","default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'"),("referrer-policy","no-referrer"),("x-content-type-options","nosniff")],Html(include_str!("reader.html"))).into_response()
}

fn bearer(headers: &HeaderMap) -> Result<[u8; 32], StatusCode> {
    headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(digest)
        .ok_or(StatusCode::UNAUTHORIZED)
}

pub(super) async fn open(
    State(host): State<Arc<Host>>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    let ticket = bearer(&headers)?;
    let (thread, anchor, token) = host
        .desktop
        .run_request(true, move |app| {
            let mut r = app.remote.readers.0.remove(&ticket).context("Expired")?;
            ensure!(!r.opened && r.expires > Instant::now(), "Expired");
            let key = bridge::lookup(app, &r.thread)?;
            let anchor = progress(app, &key).and_then(|p| p.anchor.clone());
            r.opened = true;
            r.expires = Instant::now() + Duration::from_secs(3600);
            let token = secret();
            let thread = r.thread.clone();
            app.remote.readers.0.insert(digest(&token), r);
            visit(app, &key, app.now_ms(), true);
            Ok((thread, anchor, token))
        })
        .await
        .map_err(|_| StatusCode::UNAUTHORIZED)?;
    let mut data = host
        .desktop
        .project(thread, Read::Reader(anchor))
        .await
        .map_err(|_| StatusCode::NOT_FOUND)?;
    data["token"] = json!(token);
    Ok(Json(data))
}

pub(super) fn document(info: &Row, t: &Transcript, anchor: Option<String>) -> Value {
    let blocks = blocks::blocks(t);
    let at = anchor
        .as_ref()
        .and_then(|id| blocks.iter().position(|b| b.key == *id))
        .unwrap_or(blocks.len());
    let start = at.saturating_sub(150);
    let mut rows = vec![];
    for block in blocks.iter().skip(start).take(350) {
        let text = transcript_text(t, block);
        let body = if text.trim().is_empty() {
            "[Attachment]".to_string()
        } else if text.len() > 16384 {
            format!("{}…", text.chars().take(16384).collect::<String>())
        } else {
            text
        };
        rows.push(json!({"key":block.key,"text":body,"user":t.turns[block.turn].role==agent_history_lib::Role::User}));
    }
    json!({"title":info.entry.title,"anchor":anchor,"rows":rows,"earlier":start>0,"later":start+350<blocks.len()})
}

#[derive(Deserialize)]
pub(super) struct Page {
    anchor: Option<String>,
}

pub(super) async fn more(
    State(host): State<Arc<Host>>,
    headers: HeaderMap,
    Json(input): Json<Page>,
) -> Result<Json<Value>, StatusCode> {
    let ticket = bearer(&headers)?;
    let thread = host
        .desktop
        .request(move |app| {
            let r = app.remote.readers.0.get(&ticket).context("Expired")?;
            ensure!(r.opened && r.expires > Instant::now(), "Expired");
            bridge::lookup(app, &r.thread)?;
            Ok(r.thread.clone())
        })
        .await
        .map_err(|_| StatusCode::UNAUTHORIZED)?;
    let data = host
        .desktop
        .project(thread, Read::Reader(input.anchor))
        .await
        .map_err(|_| StatusCode::NOT_FOUND)?;
    Ok(Json(data))
}

#[derive(Deserialize)]
pub(super) struct Position {
    anchor: Option<String>,
    sequence: u64,
}

pub(super) async fn position(
    State(host): State<Arc<Host>>,
    headers: HeaderMap,
    Json(pos): Json<Position>,
) -> StatusCode {
    let Ok(ticket) = bearer(&headers) else {
        return StatusCode::UNAUTHORIZED;
    };
    let result = host
        .desktop
        .run_request(true, move |app| {
            let r = app.remote.readers.0.get_mut(&ticket).context("Expired")?;
            ensure!(
                r.opened
                    && r.expires > Instant::now()
                    && pos.anchor.as_ref().is_none_or(|a| a.len() <= 1024),
                "Expired"
            );
            ensure!(pos.sequence > r.sequence, "Stale position");
            r.sequence = pos.sequence;
            let thread = r.thread.clone();
            let key = bridge::lookup(app, &thread)?;
            let now = app.now_ms();
            update(app, &key, |p| {
                p.anchor = pos.anchor;
                p.phone = Some(now);
                p.visited = Some(now)
            });
            Ok(())
        })
        .await;
    if result.is_ok() {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::UNAUTHORIZED
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn desktop_scroll_records_a_stable_block_and_resumes_it_after_switching() {
        let mut rt = rune::App::new(crate::spec(|| {
            let mut s = crate::demo_app(false);
            crate::scenes::open(&mut s, "Audit every icon");
            crate::tests::lengthen_transcript(&mut s);
            s
        }))
        .headless_runtime((1280., 820.), rune::Env::new(true, 1.));
        let paint = |rt: &mut rune::Runtime<App>| {
            for _ in 0..15 {
                rt.frame(1. / 60.);
            }
        };
        paint(&mut rt);
        let key = rt.state.selected.clone().unwrap();
        let scroll = format!("transcript-scroll/{}", key.row_key());
        assert_eq!(rt.scroll_at_bottom(&scroll), Some(true));
        assert!(progress(&rt.state, &key).unwrap().desktop.is_some());
        rt.wheel(745., 388., 860.);
        paint(&mut rt);
        rt.wheel(745., 388., 510.);
        paint(&mut rt);
        assert_eq!(rt.scroll_at_bottom(&scroll), Some(false));
        let anchor = progress(&rt.state, &key)
            .unwrap()
            .anchor
            .clone()
            .expect("visible reading block");
        assert!(rt
            .state
            .open
            .as_ref()
            .unwrap()
            .blocks
            .iter()
            .any(|b| b.key == anchor));
        rt.update(|s, _| crate::scenes::open(s, "Fix flaky webhook"));
        paint(&mut rt);
        rt.update(|s, _| crate::scenes::open(s, "Audit every icon"));
        paint(&mut rt);
        assert_eq!(rt.scroll_at_bottom(&scroll), Some(false));
        assert_eq!(
            progress(&rt.state, &key).unwrap().anchor.as_ref(),
            Some(&anchor)
        );
    }
}
