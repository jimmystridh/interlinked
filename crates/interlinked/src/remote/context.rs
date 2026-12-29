//! Forking a Session from the phone, at its latest reply or an earlier prompt.
use super::bridge::{self, Row};
use crate::{
    catalog::SessionKey,
    handoff,
    state::App,
    workspace::{Kind, Record, Relation, Start},
};
use agent_history_lib::{Role, Transcript};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};

pub(super) fn seed(info: &Row, t: &Transcript, point: &Value) -> Result<Value> {
    ensure!(!t.turns.is_empty(), "Send a message before branching");
    let index = match point["type"].as_str() {
        Some("latest_stable") => t.turns.len() - 1,
        Some("prompt") => {
            let back = point["back"]
                .as_u64()
                .filter(|n| (1..=100).contains(n))
                .context("Fork at one of the last 100 prompts")?;
            let mut end = t.turns.len() - 1;
            let mut prompts = t
                .turns
                .iter()
                .enumerate()
                .rev()
                .filter(|(_, t)| t.role == Role::User);
            for _ in 1..back {
                end = prompts
                    .next()
                    .context("No such prompt")?
                    .0
                    .saturating_sub(1);
            }
            prompts.next().context("No such prompt")?;
            end
        }
        _ => bail!("Unsupported fork point"),
    };
    Ok(
        json!({"seed":handoff::excerpt(&info.entry.key(),t,Some(index)),"source":info.entry.key(),"cwd":info.entry.meta.path}),
    )
}

pub(super) fn fork(app: &mut App, cmd: &Value) -> Result<String> {
    let source = cmd["sourceThreadId"]
        .as_str()
        .context("Missing source session")?;
    let key = bridge::lookup(app, source)?;
    let id = cmd["targetThreadId"].as_str().context("Missing fork ID")?;
    bridge::validate_id(app, id)?;
    let e = app.catalog.live().get(&key).context("Missing session")?;
    let cwd = e.meta.path.clone().context("Missing folder")?;
    let prepared = &cmd["_fork"];
    ensure!(
        !app.work.local(&key)
            && !app.running(&key)
            && app.owner(&key).is_none()
            && prepared["source"] == json!(key)
            && prepared["cwd"] == cwd,
        "Wait for the session to finish before forking"
    );
    let seed = prepared["seed"]
        .as_str()
        .filter(|v| !v.is_empty())
        .context("Missing fork history")?
        .to_owned();
    ensure!(
        app.remote.rewinds.question(source).is_none(),
        "Finish the pending rewind first"
    );
    let choice = app.choice(&key);
    let next = SessionKey {
        harness: choice.id.harness,
        id: app.computers.draft_id(&cwd),
    };
    let title = cmd["title"].as_str().unwrap_or(&e.title);
    let kind = if cmd["sideChat"] == true {
        Kind::Side
    } else {
        Kind::Fork
    };
    let parent = app.work.records.get(&key.row_key());
    let ceiling = parent.map(|r| r.mode).unwrap_or_default();
    let record = Record {
        start: Some(Start {
            key: next.clone(),
            cwd,
            created: app.now_ms(),
            seed: Some(seed),
            fork: None,
            bound: None,
        }),
        choice: Some(choice),
        remote_id: Some(id.to_owned()),
        mode: kind.initial_mode(app.default_mode, ceiling),
        relation: Some(Relation {
            parent: key,
            kind,
            name: crate::catalog::single_line(title, 100),
            ceiling,
        }),
        ..Default::default()
    };
    app.catalog.live_mut().insert_local(record.entry().unwrap());
    app.work.set(&next, Some(record));
    app.rebuild_items();
    Ok(id.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn phone_forks_use_the_profile_default_but_side_chats_stay_read_only() {
        use crate::workspace::Mode;
        let mut app = crate::demo_app(false);
        crate::scenes::open(&mut app, "Fix flaky webhook");
        let key = app.selected.clone().unwrap();
        app.default_mode = Mode::Auto;
        app.composers.get_mut(&key).unwrap().record.mode = Mode::ReadOnly;
        app.save_draft(&key);
        let source = bridge::thread_id(&app, &key);
        let cwd = app.catalog.get(&key).unwrap().meta.path.clone().unwrap();
        for (target, side, expected) in
            [("fork", false, Mode::Auto), ("side", true, Mode::ReadOnly)]
        {
            let cmd = json!({"sourceThreadId":source,"targetThreadId":target,"sideChat":side,
                "_fork":{"source":key,"cwd":cwd,"seed":"Earlier messages"}});
            fork(&mut app, &cmd).unwrap();
            let child = bridge::lookup(&app, target).unwrap();
            assert_eq!(app.work.records[&child.row_key()].mode, expected);
        }
    }

    use agent_history_lib::Part;
    #[test]
    fn branching_at_an_earlier_prompt_excludes_later_messages() {
        let app = crate::demo_app(false);
        let row = bridge::row(&app, app.selected_entry().unwrap());
        let t = Transcript {
            turns: ["first", "reply", "later", "last"]
                .into_iter()
                .enumerate()
                .map(|(n, text)| agent_history_lib::Turn {
                    key: n.to_string(),
                    role: if n % 2 == 0 {
                        Role::User
                    } else {
                        Role::Assistant
                    },
                    model: None,
                    timestamp_ms: None,
                    parts: vec![Part::Text {
                        key: n.to_string(),
                        text: text.into(),
                    }],
                })
                .collect(),
            ..Default::default()
        };
        let point = seed(&row, &t, &json!({"type":"prompt","back":2})).unwrap();
        let text = point["seed"].as_str().unwrap();
        assert!(text.contains("reply") && !text.contains("later"));
    }
}
