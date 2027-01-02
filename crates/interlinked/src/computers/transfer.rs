use std::collections::HashSet;
use std::thread;

use agent_history_lib::{Harness, HistoryRoots, SessionOperation};
use anyhow::{bail, ensure, Context, Result};
use interlinked_host::protocol::{Event, Request};
use interlinked_host::source::trees::Layout;
use interlinked_host::transfer::code::{self, Request as Code, Response as Reply};
use interlinked_host::transfer::{self, Folders, Operation, Response, Source};
use rune::TextEdit;
use uuid::Uuid;

use super::{project_folder, split, ssh, Host};
use crate::catalog::SessionKey;
use crate::state::App;
use crate::workers::{Message, Selection};
use crate::workspace::Panel;

#[derive(Clone, Default)]
pub struct Computer(Option<Host>);

impl Computer {
    pub fn name(&self) -> &str {
        self.0.as_ref().map_or("This Mac", |h| &h.destination)
    }

    fn id(&self) -> Uuid {
        self.0.as_ref().map_or(Uuid::nil(), |h| h.id)
    }

    fn scoped(&self, mut key: SessionKey) -> SessionKey {
        if let Some(host) = &self.0 {
            key.id = host.scope(&key.id);
        }
        key
    }

    fn check(&self, s: &App) -> Result<()> {
        if let Some(host) = &self.0 {
            let c = s
                .computers
                .hosts
                .get(&host.destination)
                .filter(|c| c.host.id == host.id && c.online())
                .with_context(|| format!("Reconnect {} first", host.destination))?;
            ensure!(
                c.transfers,
                "Update interlinked-host on {} first",
                host.destination
            );
        }
        Ok(())
    }

    fn request(&self, roots: &HistoryRoots, op: Operation) -> Result<Response> {
        if let Some(host) = &self.0 {
            let Event::Transfer(response) = ssh::fetch(&host.destination, Request::Transfer(op))?
            else {
                bail!("Unexpected reply from {}", host.destination)
            };
            Ok(response)
        } else {
            transfer::execute(roots, op)
        }
    }

    fn code(&self, roots: &HistoryRoots, request: Code) -> Result<Reply> {
        let Response::Code(reply) = self.request(roots, Operation::Code(request))? else {
            bail!("Update interlinked-host for code transfer")
        };
        Ok(reply)
    }

    fn refresh(&self, s: &mut App) {
        if let Some(host) = &self.0 {
            if s.computers
                .hosts
                .get(self.name())
                .is_some_and(|c| c.host.id == host.id && c.host.enabled)
            {
                s.refresh_computer(self.name());
            }
        } else {
            s.workers.refresh_catalog(s.scope);
        }
    }
}

pub struct Editor {
    pub key: SessionKey,
    pub moving: bool,
    pub code: bool,
    pub targets: Vec<Computer>,
    pub index: usize,
    pub path: TextEdit,
    pub recent: Vec<String>,
    pub folders: Option<Folders>,
    pub page: usize,
    pub loading: Option<Uuid>,
    pub error: Option<String>,
}

impl Editor {
    pub fn heading(&self) -> &'static str {
        if self.moving {
            "Move to computer"
        } else {
            "Copy to computer"
        }
    }

    pub fn target(&self) -> &Computer {
        &self.targets[self.index]
    }

    pub fn set_path(&mut self, path: &str) {
        self.path = TextEdit::new(path);
        self.error = None;
        self.folders = None;
        self.loading = None;
    }
}

fn origin(s: &App, key: &SessionKey) -> Result<(Computer, Source)> {
    let entry = s.catalog.get(key).context("Missing session")?;
    ensure!(
        s.pairs.pair(key).is_none_or(|p| p.additional.is_empty()),
        "Only Codex and Claude Code sessions can be transferred"
    );
    let peer = s.pairs.pair(key).map(|p| p.peer.clone());
    for k in std::iter::once(key).chain(peer.iter()) {
        let m = &s.catalog.get(k).context("Missing linked session")?.meta;
        ensure!(
            !s.work.local(k)
                && !m.archived
                && s.history().supports(m, SessionOperation::Duplicate)
                && m.path == entry.meta.path,
            "Select a live Codex or Claude Code session"
        );
    }
    if let Some(route) = s.session_route(key)? {
        let peer = peer.map(|k| route.native_key(&k)).transpose()?;
        Ok((
            Computer(Some(route.host)),
            Source {
                key: route.native.context("Unsent draft")?,
                peer,
                cwd: route.cwd,
            },
        ))
    } else {
        Ok((
            Computer::default(),
            Source {
                key: key.clone(),
                peer,
                cwd: entry
                    .meta
                    .path
                    .clone()
                    .context("Missing working directory")?,
            },
        ))
    }
}

fn choices(s: &App, key: &SessionKey) -> Result<Vec<Computer>> {
    let (from, source) = origin(s, key)?;
    let mut targets = vec![];
    if from.0.is_some() {
        targets.push(Computer::default());
    }
    targets.extend(
        s.computers
            .hosts
            .values()
            .filter(|c| {
                c.host.id != from.id()
                    && c.online()
                    && source.keys().all(|k| c.providers.contains(&k.harness))
            })
            .map(|c| Computer(Some(c.host.clone()))),
    );
    Ok(targets)
}

pub fn available(s: &App, key: &SessionKey) -> bool {
    !s.computers.hosts.is_empty() && choices(s, key).is_ok_and(|v| !v.is_empty())
}

impl App {
    pub fn open_transfer(&mut self, key: &SessionKey, moving: bool) {
        let Ok(targets) = choices(self, key) else {
            return;
        };
        if targets.is_empty()
            || self.blocker(key).is_some()
            || self.computers.transferring.is_some()
        {
            return;
        }
        self.panel = Some(Panel::Transfer(Box::new(Editor {
            key: key.clone(),
            moving,
            code: false,
            targets,
            index: 0,
            path: TextEdit::default(),
            recent: vec![],
            folders: None,
            page: 0,
            loading: None,
            error: None,
        })));
        self.choose_destination(0);
    }

    pub fn choose_destination(&mut self, index: usize) {
        let Some(Panel::Transfer(edit)) = &mut self.panel else {
            return;
        };
        let Some(target) = edit.targets.get(index) else {
            return;
        };
        let Some(source) = self
            .catalog
            .get(&edit.key)
            .and_then(|e| e.meta.path.as_deref())
        else {
            return;
        };
        let source_folder = project_folder(source);
        let mut seen = HashSet::new();
        let mut paths: Vec<_> = self
            .catalog
            .entries()
            .filter_map(|entry| {
                let path = entry.meta.path.as_deref()?;
                let cwd = match (split(path), &target.0) {
                    (Some((name, cwd)), Some(host)) if name == host.destination => cwd,
                    (None, None) => path,
                    _ => return None,
                };
                (!cwd.is_empty() && seen.insert(cwd)).then_some((cwd, entry.activity_ms))
            })
            .collect();
        paths.sort_by_key(|(cwd, time)| {
            (
                !project_folder(cwd).eq_ignore_ascii_case(source_folder),
                std::cmp::Reverse(*time),
            )
        });
        let mut matches = paths
            .iter()
            .filter(|(p, _)| project_folder(p).eq_ignore_ascii_case(source_folder));
        let path = matches
            .next()
            .filter(|_| matches.next().is_none())
            .map_or("", |(p, _)| *p);
        edit.index = index;
        edit.set_path(path);
        edit.recent = paths
            .into_iter()
            .take(5)
            .map(|(p, _)| p.to_owned())
            .collect();
    }

    pub fn browse_destination(&mut self, path: Option<String>) {
        if self.demo.is_some() {
            return;
        }
        let Some(Panel::Transfer(edit)) = &self.panel else {
            return;
        };
        let target = edit.target().clone();
        let check = target.check(self);
        let Some(Panel::Transfer(edit)) = &mut self.panel else {
            return;
        };
        if let Err(e) = check {
            edit.error = Some(e.to_string());
            return;
        }
        let id = Uuid::new_v4();
        edit.loading = Some(id);
        edit.error = None;
        let roots = self.roots.clone();
        let out = self.workers.outbox();
        thread::spawn(move || {
            let result = target
                .request(&roots, Operation::Browse { path })
                .and_then(|r| match r {
                    Response::Folders(f) => Ok(f),
                    _ => bail!("Expected a list of folders"),
                });
            out.send(Message::Folders(id, result.map_err(|e| format!("{e:#}"))));
        });
    }

    pub fn folders_loaded(&mut self, id: Uuid, result: Result<Folders, String>) -> bool {
        let Some(Panel::Transfer(edit)) = &mut self.panel else {
            return false;
        };
        if edit.loading != Some(id) {
            return false;
        }
        edit.loading = None;
        match result {
            Ok(folders) => {
                edit.set_path(&folders.path);
                edit.page = 0;
                edit.folders = Some(folders);
            }
            Err(error) => edit.error = Some(error),
        }
        true
    }
}

pub struct Plan {
    key: SessionKey,
    active: Harness,
    from: Computer,
    source: Source,
    to: Computer,
    cwd: String,
    moving: bool,
    code: bool,
    layout: Layout,
}

pub struct Receipt {
    keys: Vec<SessionKey>,
    revision: String,
    workspace: Option<String>,
    cwd: String,
}

impl Plan {
    fn new(s: &App, edit: &Editor) -> Result<Self> {
        ensure!(s.demo.is_none(), "Unavailable in the demo");
        let (from, source) = origin(s, &edit.key)?;
        let to = edit.target().clone();
        ensure!(from.id() != to.id(), "Choose another computer");
        from.check(s)?;
        to.check(s)?;
        if let Some(b) = s.blocker(&edit.key) {
            bail!("{}", b.reason("copy this session"))
        }
        let cwd = edit.path.text.trim().to_owned();
        ensure!(!cwd.is_empty(), "Choose a working directory");
        Ok(Self {
            key: edit.key.clone(),
            active: s.pairs.active(&edit.key),
            from,
            source,
            to,
            cwd,
            moving: edit.moving,
            code: edit.code,
            layout: s.worktree_layout,
        })
    }

    fn copy_code(
        &self,
        roots: &HistoryRoots,
        sessions: Vec<transfer::Snapshot>,
    ) -> Result<(Vec<SessionKey>, String, Option<String>)> {
        let Reply::Base(base) = self.to.code(roots, Code::Base(self.cwd.clone()))? else {
            bail!("Choose a Git checkout")
        };
        let Reply::Prepared {
            ticket,
            total,
            digest,
            workspace,
        } = self.from.code(
            roots,
            Code::Prepare {
                source: self.source.clone(),
                base,
            },
        )?
        else {
            bail!("Could not prepare code")
        };
        let incoming = Uuid::new_v4();
        let result = (|| {
            ensure!(
                total > 0 && total <= 256 * 1024 * 1024,
                "Invalid transfer size"
            );
            for offset in (0..total).step_by(code::BLOCK) {
                let Reply::Data(data) = self.from.code(roots, Code::Read { ticket, offset })?
                else {
                    bail!("Missing transfer data")
                };
                ensure!(
                    matches!(
                        self.to.code(
                            roots,
                            Code::Write {
                                ticket: incoming,
                                offset,
                                data
                            }
                        )?,
                        Reply::Ok
                    ),
                    "Could not write transfer data"
                );
            }
            let Reply::Imported { keys, cwd } = self.to.code(
                roots,
                Code::Import {
                    ticket: incoming,
                    digest,
                    cwd: self.cwd.clone(),
                    sessions,
                    layout: self.layout,
                },
            )?
            else {
                bail!("Check the destination before retrying")
            };
            Ok((keys, cwd, Some(workspace)))
        })();
        let _ = self.from.code(roots, Code::Discard(ticket));
        let _ = self.to.code(roots, Code::Discard(incoming));
        result
    }

    fn copy(&self, roots: &HistoryRoots) -> Result<Receipt> {
        let Response::Exported(sessions) = self
            .from
            .request(roots, Operation::Export(self.source.clone()))?
        else {
            bail!("Expected session history")
        };
        ensure!(
            sessions.iter().map(|s| &s.key).eq(self.source.keys()),
            "Wrong source session"
        );
        let revision = transfer::revision(&sessions);
        let (keys, cwd, workspace) = if self.code {
            self.copy_code(roots, sessions)?
        } else {
            let Response::Imported(keys) = self.to.request(
                roots,
                Operation::Import {
                    cwd: self.cwd.clone(),
                    sessions,
                },
            )?
            else {
                bail!("Copy was not confirmed. Check the destination before retrying.")
            };
            (keys, self.cwd.clone(), None)
        };
        ensure!(
            keys.iter()
                .map(|k| k.harness)
                .eq(self.source.keys().map(|k| k.harness))
                && keys.iter().all(|k| Uuid::parse_str(&k.id).is_ok()
                    && self.source.keys().all(|old| old.id != k.id)),
            "Could not verify the new session IDs"
        );
        Ok(Receipt {
            cwd,
            workspace,
            keys: keys.into_iter().map(|k| self.to.scoped(k)).collect(),
            revision,
        })
    }

    fn archive(
        &self,
        roots: &HistoryRoots,
        revision: String,
        workspace: Option<String>,
    ) -> Result<()> {
        if let Some(workspace) = workspace {
            ensure!(
                matches!(
                    self.from.code(
                        roots,
                        Code::Archive {
                            source: self.source.clone(),
                            history: revision,
                            workspace
                        }
                    )?,
                    Reply::Ok
                ),
                "Archive not confirmed"
            );
            return Ok(());
        }
        let response = self.from.request(
            roots,
            Operation::FinishMove {
                source: self.source.clone(),
                revision,
            },
        )?;
        ensure!(
            matches!(response, Response::Archived),
            "Archive not confirmed"
        );
        Ok(())
    }
}

impl App {
    pub fn submit_transfer(&mut self) {
        let Some(Panel::Transfer(edit)) = &self.panel else {
            return;
        };
        if self.computers.transferring.is_some() || edit.loading.is_some() {
            return;
        }
        let plan = match Plan::new(self, edit) {
            Ok(plan) => plan,
            Err(error) => {
                if let Some(Panel::Transfer(edit)) = &mut self.panel {
                    edit.error = Some(error.to_string())
                }
                return;
            }
        };
        self.computers.transferring = Some(plan.key.clone());
        let roots = self.roots.clone();
        let out = self.workers.outbox();
        thread::spawn(move || {
            let result = plan.copy(&roots).map_err(|e| format!("{e:#}"));
            out.send(Message::Copied(Box::new(plan), result));
        });
    }

    pub fn copy_received(&mut self, mut plan: Box<Plan>, result: Result<Receipt, String>) {
        let receipt = match result {
            Ok(receipt) => receipt,
            Err(error) => {
                self.computers.transferring = None;
                plan.to.refresh(self);
                if let Some(Panel::Transfer(edit)) = &mut self.panel {
                    edit.error = Some(error);
                } else {
                    self.toast("Couldn’t confirm the copy", Some(error), true);
                }
                return;
            }
        };
        let attached = matches!(self.panel, Some(Panel::Transfer(_)));
        if attached {
            self.panel = None;
        }
        plan.cwd = receipt.cwd;
        let key = &receipt.keys[0];
        let linked = if let Some(peer) = receipt.keys.get(1) {
            self.pairs
                .link(&self.settings, key, peer.clone(), plan.active)
        } else {
            Ok(())
        };
        if attached {
            if !self.computers.matches_filter(key) {
                self.computers.filter = Some(plan.to.id());
                self.rebuild_items();
            }
            self.pending_select = Some(Selection::Session(key.clone()));
        }
        plan.to.refresh(self);
        if let Err(e) = linked {
            self.computers.transferring = None;
            self.toast(
                "Copied both sessions but couldn’t link them",
                Some(e.to_string()),
                true,
            );
            return;
        }
        if !plan.moving {
            self.computers.transferring = None;
            self.toast(
                &format!("Copied to {}", plan.to.name()),
                Some(plan.cwd),
                false,
            );
            return;
        }
        if self.blocker(&plan.key).is_some()
            || plan.from.check(self).is_err()
            || plan.to.check(self).is_err()
            || self.pairs.pair(&plan.key).map(|p| &p.peer)
                != plan
                    .source
                    .peer
                    .clone()
                    .map(|k| plan.from.scoped(k))
                    .as_ref()
        {
            self.computers.transferring = None;
            self.toast(
                "Copied, but kept the original session",
                Some("Session or connection changed during the copy.".into()),
                true,
            );
            return;
        }
        let roots = self.roots.clone();
        let out = self.workers.outbox();
        thread::spawn(move || {
            let result = plan
                .archive(&roots, receipt.revision, receipt.workspace)
                .map_err(|e| format!("{e:#}"));
            out.send(Message::TransferFinished(plan, result));
        });
    }

    pub fn transfer_finished(&mut self, plan: &Plan, result: Result<(), String>) {
        self.computers.transferring = None;
        plan.from.refresh(self);
        match result {
            Ok(()) => {
                self.set_snooze(&plan.key, None);
                self.toast(
                    &format!("Moved to {}", plan.to.name()),
                    Some("Original session archived".into()),
                    false,
                );
            }
            Err(error) => self.toast(
                "Copied, but couldn’t confirm the archive",
                Some(error),
                true,
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::session_menu_for_tests;

    #[test]
    fn transfer_excludes_the_source_and_suggests_only_matching_destination_folders() {
        let mut s = crate::demo_app(false);
        let local = s
            .catalog
            .entries()
            .find(|e| e.meta.harness == Harness::Codex)
            .unwrap()
            .key();
        assert!(session_menu_for_tests(&s, &local)
            .find("copy-computer")
            .is_none());
        crate::computers::demo(&mut s);
        let windows = s.computers.hosts["office-pc"].entries[0].key();
        for key in [&local, &windows] {
            let menu = session_menu_for_tests(&s, key);
            assert!(menu.find("copy-computer").is_some());
            assert!(menu.find("move-computer").is_some());
        }
        s.open_transfer(&windows, true);
        let Some(Panel::Transfer(edit)) = &s.panel else {
            panic!()
        };
        assert!(edit.moving);
        assert_eq!(
            edit.targets.iter().map(Computer::name).collect::<Vec<_>>(),
            ["This Mac", "dev-linux"]
        );
        s.choose_destination(1);
        let Some(Panel::Transfer(edit)) = &mut s.panel else {
            panic!()
        };
        assert_eq!(edit.path.text, "/home/sam/code/billing");
        let loading = Uuid::new_v4();
        edit.loading = Some(loading);
        s.choose_destination(0);
        assert!(!s.folders_loaded(loading, Err("stale".into())));
        s.open_transfer(&local, false);
        let Some(Panel::Transfer(edit)) = &s.panel else {
            panic!()
        };
        assert!(edit.path.text.is_empty());
        assert_eq!(
            edit.targets.iter().map(Computer::name).collect::<Vec<_>>(),
            ["dev-linux", "office-pc"]
        );
        s.submit_transfer();
        assert!(s.computers.transferring.is_none());
    }

    #[test]
    fn matching_folder_names_are_ambiguous_and_new_hosts_are_checked_by_id() {
        let mut s = crate::demo_app(false);
        crate::computers::demo(&mut s);
        let linux = s.computers.hosts["dev-linux"].entries[0].key();
        let host = &s.computers.hosts["office-pc"].host;
        let mut other = s.computers.hosts["office-pc"].entries[0].clone();
        other.meta.id = host.scope("second");
        other.meta.path = Some(host.location(r"D:\work\billing"));
        s.catalog.insert_local(other);
        s.open_transfer(&linux, false);
        s.choose_destination(1);
        let Some(Panel::Transfer(edit)) = &s.panel else {
            panic!()
        };
        assert_eq!(edit.recent.len(), 2);
        assert!(edit.path.text.is_empty());
        let target = edit.target().clone();
        target.check(&s).unwrap();
        s.computers.hosts.get_mut("office-pc").unwrap().host.id = Uuid::new_v4();
        assert!(target.check(&s).is_err());
    }
}
