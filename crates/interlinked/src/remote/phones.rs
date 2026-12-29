//! Paired phones. The app and the server share one [`Phones`], so removing a phone or changing
//! what it may do takes effect at once and never disconnects the others.
use super::{digest, secret};
use anyhow::{ensure, Context, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};
use tokio::sync::watch;
use uuid::Uuid;

pub(crate) const PAIR_SECONDS: i64 = 600;
const UNUSED_SECONDS: i64 = 30 * 86400;
const ATTEMPTS: u8 = 5;
const NAME_LIMIT: usize = 40;
const FILE: &str = "phones.json";
const FORMER_FILE: &str = "t3-remote.json";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Access {
    pub terminal: bool,
    pub source: bool,
    pub manage: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Phone {
    pub id: Uuid,
    pub name: String,
    #[serde(flatten)]
    pub access: Access,
    digest: [u8; 32],
    expires: i64,
    pub seen: Option<i64>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Pairing {
    digest: [u8; 32],
    until: i64,
    access: Access,
}

impl Pairing {
    pub fn new(digest: [u8; 32], access: Access) -> Self {
        Self {
            digest,
            until: now() + PAIR_SECONDS,
            access,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Saved {
    phones: Vec<Phone>,
}

struct State {
    saved: Saved,
    pairing: Option<(Pairing, u8)>,
    online: BTreeMap<Uuid, usize>,
}

pub struct Phones {
    dir: PathBuf,
    state: Mutex<State>,
    pub(super) changed: watch::Sender<()>,
}

/// The single grant written before several phones could pair.
#[derive(Deserialize)]
struct Former {
    grant: Option<FormerGrant>,
}

#[derive(Deserialize)]
struct FormerGrant {
    #[serde(default)]
    mobile: bool,
    #[serde(flatten)]
    access: Access,
    digest: [u8; 32],
    expires: i64,
    session: Uuid,
}

impl From<Former> for Saved {
    fn from(former: Former) -> Self {
        let phones = former
            .grant
            .filter(|g| g.mobile)
            .map(|g| Phone {
                id: g.session,
                name: "Phone".into(),
                access: g.access,
                digest: g.digest,
                expires: g.expires,
                seen: None,
            })
            .into_iter()
            .collect();
        Self { phones }
    }
}

fn now() -> i64 {
    Utc::now().timestamp()
}

fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match std::fs::read(path) {
        Ok(data) => Ok(Some(serde_json::from_slice(&data)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

impl Saved {
    fn load(dir: &Path) -> Result<Self> {
        if let Some(saved) = read(&dir.join(FILE))? {
            return Ok(saved);
        }
        let Some(former) = read::<Former>(&dir.join(FORMER_FILE))? else {
            return Ok(Self { phones: vec![] });
        };
        let saved = Self::from(former);
        saved.store(dir)?;
        std::fs::remove_file(dir.join(FORMER_FILE))?;
        Ok(saved)
    }

    fn store(&self, dir: &Path) -> Result<()> {
        std::fs::create_dir_all(dir)?;
        let tmp = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(tmp.as_file(), self)?;
        tmp.persist(dir.join(FILE))?;
        Ok(())
    }

    fn valid(&self) -> impl Iterator<Item = &Phone> {
        let now = now();
        self.phones.iter().filter(move |p| p.expires > now)
    }

    fn unused_name(&self, wanted: &str) -> String {
        let clean = wanted
            .chars()
            .filter(|c| !c.is_control())
            .take(NAME_LIMIT)
            .collect::<String>();
        let base = Some(clean.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or("Phone");
        let taken = |name: &str| self.phones.iter().any(|p| p.name == name);
        if !taken(base) {
            return base.into();
        }
        (2..)
            .map(|n| format!("{base} {n}"))
            .find(|name| !taken(name))
            .unwrap()
    }
}

impl Phones {
    pub fn load(dir: &Path) -> Result<Arc<Self>> {
        let mut saved = Saved::load(dir)?;
        let now = now();
        saved.phones.retain(|p| p.expires > now);
        Ok(Self::with(dir, saved))
    }

    fn with(dir: &Path, saved: Saved) -> Arc<Self> {
        Arc::new(Self {
            dir: dir.to_owned(),
            state: Mutex::new(State {
                saved,
                pairing: None,
                online: BTreeMap::new(),
            }),
            changed: watch::channel(()).0,
        })
    }

    pub fn scene(names: &[(&str, Access, bool, i64)]) -> Arc<Self> {
        let phones = names
            .iter()
            .map(|(name, access, _, seen)| Phone {
                id: Uuid::from_bytes(digest(name)[..16].try_into().unwrap()),
                name: (*name).into(),
                access: *access,
                digest: [0; 32],
                expires: i64::MAX,
                seen: Some(*seen),
            })
            .collect::<Vec<_>>();
        let scene = Self::with(
            Path::new(""),
            Saved {
                phones: phones.clone(),
            },
        );
        for (phone, (_, _, online, _)) in phones.iter().zip(names) {
            if *online {
                scene.state().online.insert(phone.id, 1);
            }
        }
        scene
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    fn save(&self, state: &mut State, change: impl FnOnce(&mut Saved) -> Result<()>) -> Result<()> {
        let mut next = state.saved.clone();
        change(&mut next)?;
        next.store(&self.dir)?;
        state.saved = next;
        self.changed.send_replace(());
        Ok(())
    }

    pub fn list(&self) -> Vec<(Phone, bool)> {
        let state = self.state();
        state
            .saved
            .valid()
            .map(|p| (p.clone(), state.online.contains_key(&p.id)))
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.state().saved.valid().next().is_none()
    }

    /// Everything that at least one phone may do.
    pub fn access(&self) -> Access {
        self.state()
            .saved
            .valid()
            .fold(Access::default(), |all, p| Access {
                terminal: all.terminal || p.access.terminal,
                source: all.source || p.access.source,
                manage: all.manage || p.access.manage,
            })
    }

    pub(super) fn access_of(&self, id: Uuid) -> Option<Access> {
        self.state()
            .saved
            .valid()
            .find(|p| p.id == id)
            .map(|p| p.access)
    }

    pub fn set_access(&self, id: Uuid, access: Access) -> Result<()> {
        self.save(&mut self.state(), |saved| {
            let phone = saved.phones.iter_mut().find(|p| p.id == id);
            phone.context("This phone is no longer paired")?.access = access;
            Ok(())
        })
    }

    /// Ends access even when the change can't be saved.
    pub fn forget(&self, id: Uuid) -> Result<()> {
        let mut state = self.state();
        state.saved.phones.retain(|p| p.id != id);
        self.save(&mut state, |_| Ok(()))
            .inspect_err(|_| self.changed.send_replace(()))
    }

    pub(super) fn new_code() -> String {
        format!("{:012}", Uuid::new_v4().as_u128() % 1_000_000_000_000)
    }

    pub(super) fn open_pairing(&self) -> String {
        let code = Self::new_code();
        self.offer(Pairing::new(digest(&code), Access::default()));
        code
    }

    pub(super) fn offer(&self, pairing: Pairing) {
        self.state().pairing = Some((pairing, ATTEMPTS));
    }

    pub(super) fn close_pairing(&self) {
        self.state().pairing = None;
    }

    pub(super) fn is_pairing(&self) -> bool {
        self.state()
            .pairing
            .as_ref()
            .is_some_and(|(p, attempts)| p.until > now() && *attempts > 0)
    }

    pub(super) fn redeem(&self, code: &str, name: &str) -> Result<(String, Phone)> {
        let mut state = self.state();
        let (pairing, attempts) = state.pairing.as_mut().context("No pairing in progress")?;
        ensure!(*attempts > 0 && pairing.until > now(), "Pairing expired");
        *attempts -= 1;
        ensure!(pairing.digest == digest(code), "Wrong pairing code");
        let token = secret();
        let phone = Phone {
            id: Uuid::new_v4(),
            name: state.saved.unused_name(name),
            access: state.pairing.as_ref().unwrap().0.access,
            digest: digest(&token),
            expires: now() + UNUSED_SECONDS,
            seen: Some(now() * 1000),
        };
        let added = phone.clone();
        self.save(&mut state, |saved| {
            saved.phones.push(added);
            Ok(())
        })?;
        state.pairing = None;
        Ok((token, phone))
    }

    pub(super) fn authorize(&self, token: &str) -> Option<Phone> {
        let key = digest(token);
        self.state()
            .saved
            .valid()
            .find(|p| p.digest == key)
            .cloned()
    }

    /// Records a connection until the returned guard is dropped. Each use renews the pairing.
    pub(super) fn connect(self: &Arc<Self>, id: Uuid) -> Online {
        let mut state = self.state();
        *state.online.entry(id).or_default() += 1;
        self.touch(&mut state, id);
        Online {
            phones: self.clone(),
            id,
        }
    }

    fn touch(&self, state: &mut State, id: Uuid) {
        if let Some(phone) = state.saved.phones.iter_mut().find(|p| p.id == id) {
            phone.seen = Some(now() * 1000);
            phone.expires = now() + UNUSED_SECONDS;
            let _ = state.saved.store(&self.dir);
        }
    }
}

pub(super) struct Online {
    phones: Arc<Phones>,
    id: Uuid,
}

impl Drop for Online {
    fn drop(&mut self) {
        let mut state = self.phones.state();
        if let Some(count) = state.online.get_mut(&self.id) {
            *count -= 1;
            if *count == 0 {
                state.online.remove(&self.id);
            }
        }
        self.phones.touch(&mut state, self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(phones: &Phones, name: &str) -> (String, Phone) {
        let code = phones.open_pairing();
        phones.redeem(&code, name).unwrap()
    }

    #[test]
    fn phones_pair_independently_and_only_the_forgotten_one_loses_access() {
        let dir = tempfile::tempdir().unwrap();
        let phones = Phones::load(dir.path()).unwrap();
        assert!(phones.is_empty() && !phones.is_pairing());
        let (first, one) = pair(&phones, "iPhone");
        let (second, two) = pair(&phones, "iPhone");
        assert_eq!(two.name, "iPhone 2");
        let access = Access {
            terminal: true,
            ..Default::default()
        };
        phones.set_access(two.id, access).unwrap();
        assert_eq!(phones.access_of(one.id), Some(Access::default()));
        assert_eq!(phones.access(), access);

        let saved = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert!(!saved.contains(&first) && !saved.contains(&second));
        phones.forget(one.id).unwrap();
        let reopened = Phones::load(dir.path()).unwrap();
        for phones in [&phones, &reopened] {
            assert!(phones.authorize(&first).is_none());
            assert_eq!(phones.authorize(&second).unwrap().id, two.id);
            assert_eq!(phones.access_of(two.id), Some(access));
        }
    }

    #[test]
    fn a_pairing_code_works_once_and_stops_after_five_wrong_guesses() {
        let dir = tempfile::tempdir().unwrap();
        let phones = Phones::load(dir.path()).unwrap();
        let code = phones.open_pairing();
        phones.redeem(&code, "iPad").unwrap();
        assert!(phones.redeem(&code, "iPad").is_err());
        let code = phones.open_pairing();
        for _ in 0..ATTEMPTS {
            assert!(phones.redeem("wrong", "iPad").is_err());
        }
        assert!(!phones.is_pairing());
        assert!(phones.redeem(&code, "iPad").is_err());
        assert_eq!(phones.list().len(), 1);
    }

    #[test]
    fn a_connected_phone_counts_as_online_until_its_last_socket_closes() {
        let dir = tempfile::tempdir().unwrap();
        let phones = Phones::load(dir.path()).unwrap();
        let (_, phone) = pair(&phones, "\u{7}");
        assert_eq!(phone.name, "Phone");
        let sockets = [phones.connect(phone.id), phones.connect(phone.id)];
        let [first, second] = sockets;
        drop(first);
        assert!(phones.list()[0].1);
        drop(second);
        assert!(!phones.list()[0].1);
    }

    #[test]
    fn an_already_paired_web_app_survives_the_upgrade_but_a_t3_grant_does_not() {
        for mobile in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let session = Uuid::new_v4();
            let former = serde_json::json!({"environment":Uuid::new_v4(),"grant":{"mobile":mobile,"terminal":true,
                "digest":digest("token"),"expires":now()+60,"session":session}});
            std::fs::write(dir.path().join(FORMER_FILE), former.to_string()).unwrap();
            let phones = Phones::load(dir.path()).unwrap();
            assert!(!dir.path().join(FORMER_FILE).exists());
            let phone = phones.authorize("token");
            assert_eq!(phone.is_some(), mobile);
            if let Some(phone) = phone {
                assert!(phone.id == session && phone.access.terminal && !phone.access.source);
            }
        }
    }
}
