//! What was read, and where. The desktop's place is a stable transcript block key, independent of
//! wrapping, tool expansion or window size.
use crate::{catalog::SessionKey, state::App};
use rune::{El, IntersectionSpec, ScrollSource, Tx};
use serde::{Deserialize, Serialize};
use std::sync::{
    atomic::{AtomicU8, Ordering},
    Arc,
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
