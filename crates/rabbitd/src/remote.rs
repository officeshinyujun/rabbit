//! Remote access (PRD FR-15): the on/off setting, the one `tailscale serve`
//! handler it owns, one-time pairing codes and paired devices.
//!
//! Kept in `<data dir>/remote.json` (0600). Device tokens and pairing codes are
//! stored only as SHA-256 hashes (codes only in memory) and compared without an
//! early exit. Turning access off, or revoking a device, takes effect before
//! anything slow happens: requests are refused and open sockets dropped.
//!
//! The serve handler comes down when the daemon stops and goes back up when it
//! starts. A daemon that is killed leaves it until the next start.

use std::collections::{HashMap, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use rabbit_protocol::{
    Device, DeviceKind, ErrorCode, PairingLink, PendingPairing, ProtocolError, RemoteAccess, Reply,
    Request, TailscaleState, Timestamp,
};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::app::{fail, now};
use crate::auth::{self, random_hex};
use crate::tailscale::{Cli, Failure, State};

/// PRD §7: a device not used for this long has to pair again.
const UNUSED_LIMIT: u64 = 30 * 24 * 60 * 60 * 1000;
const PAIRING_TTL: u64 = 10 * 60 * 1000;
/// Wrong pairing codes, from anyone, before more wrong ones are refused for a
/// while.
const MAX_FAILURES: usize = 10;
const FAILURE_WINDOW: u64 = 60 * 1000;
/// Spent codes remembered, to say "used" or "expired" instead of "invalid".
const SPENT: usize = 16;
/// How stale a saved `last_seen` may get.
const SAVE_SEEN_EVERY: u64 = 60 * 1000;
/// What was last seen of Tailscale is good for this long.
const STATE_TTL: Duration = Duration::from_secs(5);
/// Tried in order: something else may be served on the first.
const HTTPS_PORTS: [u16; 3] = [443, 8443, 10000];
/// The longest wait before looking for Tailscale again after a start.
const RESUME_EVERY: Duration = Duration::from_secs(60);

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    enabled: bool,
    /// `host` or `host:port` of the tailnet address, while on.
    authority: Option<String>,
    /// The serve handler this daemon added and has to remove.
    served: Option<Served>,
    devices: Vec<Record>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Served {
    https_port: u16,
    name: String,
    target: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct Record {
    id: String,
    name: String,
    kind: DeviceKind,
    token_hash: String,
    created_at: Timestamp,
    last_seen: Timestamp,
}

impl Record {
    fn expired(&self, at: Timestamp) -> bool {
        at.saturating_sub(self.last_seen) >= UNUSED_LIMIT
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairError {
    Expired,
    Used,
    Invalid,
    RateLimited,
    /// The device could not be saved.
    Internal,
}

struct Code {
    id: String,
    hash: [u8; 32],
    expires_at: Timestamp,
}

#[derive(Default)]
struct Inner {
    saved: Saved,
    pairing: Option<Code>,
    spent: VecDeque<([u8; 32], PairError)>,
    failures: VecDeque<Timestamp>,
    /// Open sockets per device.
    open: HashMap<String, usize>,
    saved_seen: HashMap<String, Timestamp>,
    tailscale: Option<(Instant, State)>,
    problem: Option<Failure>,
    /// The daemon is stopping: nothing is served any more.
    closing: bool,
}

impl Inner {
    fn spend(&mut self, hash: [u8; 32], why: PairError) {
        self.spent.push_back((hash, why));
        if self.spent.len() > SPENT {
            self.spent.pop_front();
        }
    }

    fn drop_expired_code(&mut self, at: Timestamp) {
        if self.pairing.as_ref().is_some_and(|c| at >= c.expires_at)
            && let Some(code) = self.pairing.take()
        {
            self.spend(code.hash, PairError::Expired);
        }
    }

    fn device(&self, id: &str, at: Timestamp) -> Option<&Record> {
        self.saved
            .devices
            .iter()
            .find(|d| d.id == id && !d.expired(at))
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Shown in the device list, so nothing that could disguise another line.
fn device_name(name: &str) -> String {
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    let name: String = name.chars().filter(|&c| !hidden(c)).collect();
    let name: String = name.trim().chars().take(40).collect();
    if name.is_empty() {
        "새 기기".into()
    } else {
        name
    }
}

fn device_kind(name: &str, user_agent: &str) -> DeviceKind {
    let phone = ["iPhone", "iPad", "Android", "Mobile"]
        .iter()
        .any(|word| user_agent.contains(word) || name.contains(word));
    if phone {
        DeviceKind::Phone
    } else {
        DeviceKind::Computer
    }
}

fn port_of(authority: &str) -> u16 {
    authority
        .rsplit_once(':')
        .and_then(|(_, port)| port.parse().ok())
        .unwrap_or(443)
}

fn authority(name: &str, port: u16) -> String {
    if port == 443 {
        name.to_owned()
    } else {
        format!("{name}:{port}")
    }
}

pub struct Remote {
    path: PathBuf,
    cli: Cli,
    /// Where the daemon listens on 127.0.0.1.
    target: String,
    inner: Mutex<Inner>,
    /// Someone may have lost access.
    revocations: watch::Sender<()>,
    /// One `tailscale serve` change at a time.
    serving: tokio::sync::Mutex<()>,
}

/// A device's open socket; drop it when the socket closes.
pub struct Open {
    remote: Arc<Remote>,
    id: String,
}

impl Drop for Open {
    fn drop(&mut self) {
        let mut inner = self.remote.lock();
        if let Some(count) = inner.open.get_mut(&self.id) {
            *count -= 1;
            if *count == 0 {
                inner.open.remove(&self.id);
            }
        }
        self.remote.touch(&mut inner, &self.id, now(), true);
    }
}

impl Remote {
    pub fn load(path: PathBuf, tailscale: PathBuf, port: u16) -> io::Result<Self> {
        let saved = match fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(saved) => saved,
                Err(_) => {
                    // Off is the safe reading. The error may quote the file.
                    let aside = path.with_extension("json.bad");
                    fs::rename(&path, &aside)?;
                    crate::log(format_args!(
                        "remote.json is unreadable: remote access is off, the file is {}",
                        aside.display()
                    ));
                    Saved::default()
                }
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => Saved::default(),
            Err(error) => return Err(error),
        };
        Ok(Self {
            path,
            cli: Cli::new(tailscale),
            target: format!("http://127.0.0.1:{port}"),
            inner: Mutex::new(Inner {
                saved,
                ..Inner::default()
            }),
            revocations: watch::channel(()).0,
            serving: tokio::sync::Mutex::new(()),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Written beside and renamed into place, 0600.
    fn save(&self, saved: &Saved) -> io::Result<()> {
        let temporary = self.path.with_extension("tmp");
        match fs::remove_file(&temporary) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(&serde_json::to_vec(saved).map_err(io::Error::other)?)?;
        file.sync_all()?;
        fs::rename(temporary, &self.path)
    }

    fn save_logged(&self, inner: &Inner) -> bool {
        match self.save(&inner.saved) {
            Ok(()) => true,
            Err(error) => {
                crate::log(format_args!("could not save remote.json: {error}"));
                false
            }
        }
    }

    /// The tailnet `host[:port]` that is let in, only while on.
    pub fn authority(&self) -> Option<String> {
        let inner = self.lock();
        inner
            .saved
            .enabled
            .then(|| inner.saved.authority.clone())
            .flatten()
    }

    /// Changes whenever someone may have lost access.
    pub fn revocations(&self) -> watch::Receiver<()> {
        self.revocations.subscribe()
    }

    /// Neither revoked nor expired.
    pub fn paired(&self, id: &str) -> bool {
        self.lock().device(id, now()).is_some()
    }

    /// Paired, and remote access is on.
    pub fn allowed(&self, id: &str) -> bool {
        let inner = self.lock();
        inner.saved.enabled && inner.device(id, now()).is_some()
    }

    /// Every removal of a device is signalled, whoever finds it expired.
    fn drop_expired_devices(&self, inner: &mut Inner, at: Timestamp) -> bool {
        let before = inner.saved.devices.len();
        inner.saved.devices.retain(|d| !d.expired(at));
        let removed = inner.saved.devices.len() != before;
        if removed {
            self.revocations.send_replace(());
        }
        removed
    }

    /// The device this token belongs to, if it may come in now.
    pub fn authenticate(&self, token: &str) -> Option<String> {
        let hash = hex(&auth::sha256(token.as_bytes()));
        let at = now();
        let mut inner = self.lock();
        if !inner.saved.enabled {
            return None;
        }
        let mut found = None;
        // Every device is compared, whichever matches.
        for device in &inner.saved.devices {
            if auth::same(device.token_hash.as_bytes(), hash.as_bytes()) && !device.expired(at) {
                found = Some(device.id.clone());
            }
        }
        if let Some(id) = &found {
            self.touch(&mut inner, id, at, false);
        }
        found
    }

    fn touch(&self, inner: &mut Inner, id: &str, at: Timestamp, save: bool) {
        let Some(device) = inner.saved.devices.iter_mut().find(|d| d.id == id) else {
            return;
        };
        // Being off or expired is not use.
        if device.expired(at) {
            return;
        }
        device.last_seen = at;
        let last = inner.saved_seen.get(id).copied().unwrap_or(0);
        if save || at.saturating_sub(last) >= SAVE_SEEN_EVERY {
            inner.saved_seen.insert(id.to_owned(), at);
            self.save_logged(inner);
        }
    }

    /// Checked on every request of an open socket.
    pub fn seen(&self, id: &str) -> bool {
        let at = now();
        let mut inner = self.lock();
        if !inner.saved.enabled || inner.device(id, at).is_none() {
            return false;
        }
        self.touch(&mut inner, id, at, false);
        true
    }

    pub fn open(self: &Arc<Self>, id: &str) -> Open {
        let mut inner = self.lock();
        *inner.open.entry(id.to_owned()).or_default() += 1;
        self.touch(&mut inner, id, now(), true);
        Open {
            remote: self.clone(),
            id: id.to_owned(),
        }
    }

    /// Returns once the device may no longer be connected.
    pub async fn revoked(&self, id: &str) {
        // Subscribed before looking, so no change is missed.
        let mut changes = self.revocations.subscribe();
        loop {
            {
                let inner = self.lock();
                if !inner.saved.enabled || inner.device(id, now()).is_none() {
                    return;
                }
            }
            // The sender lives as long as `self`.
            let _ = changes.changed().await;
        }
    }

    /// `POST /pair`: a new device token for a good code.
    pub fn pair(&self, code: &str, name: &str, user_agent: &str) -> Result<String, PairError> {
        self.pair_at(code, name, user_agent, now())
    }

    fn pair_at(
        &self,
        code: &str,
        name: &str,
        user_agent: &str,
        at: Timestamp,
    ) -> Result<String, PairError> {
        let hash = auth::sha256(code.as_bytes());
        let mut inner = self.lock();
        inner.drop_expired_code(at);
        let good = inner.saved.enabled
            && inner
                .pairing
                .as_ref()
                .is_some_and(|c| auth::same(&c.hash, &hash));
        // Only wrong codes are limited: a stranger guessing must not keep out
        // whoever holds the right one.
        if !good {
            inner
                .failures
                .retain(|&t| at.saturating_sub(t) < FAILURE_WINDOW);
            if inner.failures.len() >= MAX_FAILURES {
                return Err(PairError::RateLimited);
            }
            let why = inner
                .spent
                .iter()
                .find(|(spent, _)| auth::same(spent, &hash))
                .map_or(PairError::Invalid, |(_, why)| *why);
            inner.failures.push_back(at);
            return Err(why);
        }
        let token = random_hex(32);
        let name = device_name(name);
        self.drop_expired_devices(&mut inner, at);
        inner.saved.devices.push(Record {
            id: random_hex(8),
            kind: device_kind(&name, user_agent),
            name,
            token_hash: hex(&auth::sha256(token.as_bytes())),
            created_at: at,
            last_seen: at,
        });
        if !self.save_logged(&inner) {
            inner.saved.devices.pop();
            return Err(PairError::Internal);
        }
        inner.pairing = None;
        inner.spend(hash, PairError::Used);
        Ok(token)
    }

    fn create_pairing(&self, at: Timestamp) -> Result<PairingLink, ProtocolError> {
        let mut inner = self.lock();
        let Some(authority) = inner
            .saved
            .authority
            .clone()
            .filter(|_| inner.saved.enabled)
        else {
            return Err(fail(ErrorCode::BadRequest, "원격 접속이 꺼져 있어요"));
        };
        if let Some(old) = inner.pairing.take() {
            inner.spend(old.hash, PairError::Expired);
        }
        let code = random_hex(16);
        let (id, expires_at) = (random_hex(8), at + PAIRING_TTL);
        inner.pairing = Some(Code {
            id: id.clone(),
            hash: auth::sha256(code.as_bytes()),
            expires_at,
        });
        Ok(PairingLink {
            id,
            link: format!("https://{authority}/pair#{code}"),
            expires_at,
        })
    }

    fn cancel_pairing(&self) {
        let mut inner = self.lock();
        if let Some(code) = inner.pairing.take() {
            inner.spend(code.hash, PairError::Expired);
        }
    }

    fn revoke(&self, id: &str) -> Result<(), ProtocolError> {
        let mut inner = self.lock();
        let before = inner.saved.devices.len();
        inner.saved.devices.retain(|d| d.id != id);
        if inner.saved.devices.len() == before {
            return Err(fail(ErrorCode::NotFound, "이미 끊긴 기기예요"));
        }
        let saved = self.save_logged(&inner);
        drop(inner);
        self.revocations.send_replace(());
        if saved {
            Ok(())
        } else {
            Err(fail(
                ErrorCode::Internal,
                "지금은 끊었지만 저장하지 못했어요. 서버를 다시 켜면 되살아날 수 있어요",
            ))
        }
    }

    async fn tailscale_state(&self) -> State {
        let state = self.cli.state().await;
        self.lock().tailscale = Some((Instant::now(), state.clone()));
        state
    }

    /// Remove the handler this daemon added, if it is still the one there.
    async fn unserve(&self) -> Result<(), Failure> {
        let Some(served) = self.lock().saved.served.clone() else {
            return Ok(());
        };
        let ours = |config: crate::tailscale::ServeConfig| {
            config.proxies(&served.name, served.https_port, &served.target)
        };
        if ours(self.cli.serve_config().await?) {
            self.cli.remove(served.https_port).await?;
            if ours(self.cli.serve_config().await?) {
                return Err(Failure::new("Tailscale serve 설정이 그대로 남아 있어요"));
            }
        }
        let mut inner = self.lock();
        inner.saved.served = None;
        self.save_logged(&inner);
        Ok(())
    }

    /// Make the tailnet reach this daemon; returns the `host[:port]`.
    async fn serve(&self, name: &str) -> Result<String, Failure> {
        let mut config = self.cli.serve_config().await?;
        let previous = self.lock().saved.served.clone();
        if let Some(served) = previous {
            let port = served.https_port;
            if served.name == name
                && served.target == self.target
                && config.proxies(name, port, &self.target)
                && !config.funneled(port)
            {
                return Ok(authority(name, port));
            }
            self.unserve().await?;
            config = self.cli.serve_config().await?;
        }
        // The port in use before comes first: a phone's token is kept per
        // address, so another port would mean pairing again.
        let before = self.lock().saved.authority.as_deref().map(port_of);
        // A handler to this daemon that someone else added is used, not owned.
        let port = before
            .into_iter()
            .chain(HTTPS_PORTS)
            .find(|&p| {
                !config.funneled(p) && (config.free(p) || config.proxies(name, p, &self.target))
            })
            .ok_or_else(|| {
                Failure::new("443, 8443, 10000 포트를 다른 serve나 funnel 설정이 쓰고 있어요")
            })?;
        if config.proxies(name, port, &self.target) {
            return Ok(authority(name, port));
        }
        {
            // Recorded first, so a crash cannot leave a handler nobody removes.
            let mut inner = self.lock();
            inner.saved.served = Some(Served {
                https_port: port,
                name: name.to_owned(),
                target: self.target.clone(),
            });
            if !self.save_logged(&inner) {
                inner.saved.served = None;
                return Err(Failure::new("설정을 저장하지 못했어요"));
            }
        }
        let added = self.cli.add(port, &self.target).await;
        let checked = match added {
            Ok(()) => self.cli.serve_config().await.and_then(|config| {
                (config.proxies(name, port, &self.target) && !config.funneled(port))
                    .then_some(())
                    .ok_or_else(|| Failure::new("Tailscale serve 설정이 적용되지 않았어요"))
            }),
            failed => failed,
        };
        if let Err(failure) = checked {
            // The first error is the one worth showing.
            let _ = self.unserve().await;
            return Err(failure);
        }
        Ok(authority(name, port))
    }

    /// Off: refuse and disconnect first, then undo the serve handler.
    async fn disable(&self) {
        {
            let mut inner = self.lock();
            inner.saved.enabled = false;
            inner.saved.authority = None;
            inner.problem = None;
            if let Some(code) = inner.pairing.take() {
                inner.spend(code.hash, PairError::Expired);
            }
            if !self.save_logged(&inner) {
                inner.problem = Some(Failure::new(
                    "지금은 껐지만 저장하지 못했어요. 서버를 다시 켜면 되살아날 수 있어요",
                ));
            }
        }
        self.revocations.send_replace(());
        if let Err(failure) = self.unserve().await {
            self.lock().problem = Some(Failure {
                message: format!(
                    "원격 접속은 껐지만 serve 설정을 못 지웠어요. {}",
                    failure.message
                ),
                ..failure
            });
        }
    }

    async fn set_enabled(&self, enabled: bool) {
        let _serving = self.serving.lock().await;
        if !enabled {
            return self.disable().await;
        }
        if self.lock().closing {
            return;
        }
        self.lock().problem = None;
        // Why not is in the state the screen shows.
        let State::Connected { name } = self.tailscale_state().await else {
            return;
        };
        match self.serve(&name).await {
            Ok(authority) => {
                if !self.turn_on(authority) {
                    let _ = self.unserve().await;
                    self.lock().problem = Some(Failure::new("설정을 저장하지 못했어요"));
                }
            }
            Err(failure) => self.lock().problem = Some(failure),
        }
    }

    /// Stays off when that cannot be saved.
    fn turn_on(&self, authority: String) -> bool {
        let mut inner = self.lock();
        inner.saved.enabled = true;
        inner.saved.authority = Some(authority);
        let saved = self.save_logged(&inner);
        if !saved {
            inner.saved.enabled = false;
            inner.saved.authority = None;
        }
        saved
    }

    /// Look at Tailscale again, and put the serve handler right. `wait` for a
    /// change under way; else leave it to report its own result. `false` when
    /// Tailscale is not there to be asked.
    async fn refresh(&self, wait: bool) -> bool {
        let _serving = if wait {
            self.serving.lock().await
        } else {
            let Ok(serving) = self.serving.try_lock() else {
                return true;
            };
            serving
        };
        if self.lock().closing {
            return true;
        }
        let State::Connected { name } = self.tailscale_state().await else {
            return false;
        };
        let (enabled, served) = {
            let inner = self.lock();
            (inner.saved.enabled, inner.saved.served.clone())
        };
        if !enabled {
            if served.is_some() && self.unserve().await.is_ok() {
                self.lock().problem = None;
            }
            return true;
        }
        let port = self.authority().as_deref().map_or(443, port_of);
        match self.cli.serve_config().await {
            // Ours is public. A funnel someone else put on the port while we
            // served nothing is left to them: `serve` takes another port.
            Ok(config)
                if config.funneled(port)
                    && (served.is_some() || config.proxies(&name, port, &self.target)) =>
            {
                self.disable().await;
                self.lock().problem = Some(Failure::new(format!(
                    "{port} 포트에 Funnel(인터넷 공개)이 켜져 있어서 원격 접속을 껐어요"
                )));
                return true;
            }
            _ => {}
        }
        match self.serve(&name).await {
            Ok(authority) => {
                let mut inner = self.lock();
                inner.problem = None;
                if inner.saved.authority.as_ref() != Some(&authority) {
                    inner.saved.authority = Some(authority);
                    self.save_logged(&inner);
                }
            }
            Err(failure) => self.lock().problem = Some(failure),
        }
        true
    }

    /// On daemon start: nothing runs unless remote access was used. Tailscale
    /// may still be coming up, as at login, and without the handler nothing
    /// arrives, so it is waited for.
    pub async fn resume(&self) {
        let mut wait = Duration::from_secs(2);
        loop {
            let used = {
                let inner = self.lock();
                !inner.closing && (inner.saved.enabled || inner.saved.served.is_some())
            };
            if !used || self.refresh(true).await {
                return;
            }
            tokio::time::sleep(wait).await;
            wait = (wait * 2).min(RESUME_EVERY);
        }
    }

    /// The daemon is stopping: take our handler down, so the tailnet is not left
    /// pointing at a port that anything may bind next. `enabled` stays, and
    /// [`Self::resume`] puts the handler back.
    pub async fn retire(&self) {
        self.lock().closing = true;
        let _serving = self.serving.lock().await;
        if let Err(failure) = self.unserve().await {
            crate::log(format_args!(
                "the serve handler stays until the next start: {}",
                failure.message
            ));
        }
    }

    fn snapshot(&self) -> RemoteAccess {
        let at = now();
        let mut inner = self.lock();
        inner.drop_expired_code(at);
        if self.drop_expired_devices(&mut inner, at) {
            self.save_logged(&inner);
        }
        let tailscale = match &inner.tailscale {
            None => TailscaleState::Unknown,
            Some((_, State::NotInstalled)) => TailscaleState::NotInstalled,
            Some((_, State::NotConnected)) => TailscaleState::NotConnected,
            Some((_, State::HttpsDisabled)) => TailscaleState::HttpsDisabled,
            Some((_, State::Connected { .. })) => TailscaleState::Connected,
        };
        let enabled = inner.saved.enabled;
        RemoteAccess {
            enabled,
            tailscale,
            address: inner
                .saved
                .authority
                .as_ref()
                .filter(|_| enabled)
                .map(|authority| format!("https://{authority}")),
            problem: inner.problem.as_ref().map(|f| f.message.clone()),
            help_url: inner.problem.as_ref().and_then(|f| f.help_url.clone()),
            pairing: inner.pairing.as_ref().map(|code| PendingPairing {
                id: code.id.clone(),
                expires_at: code.expires_at,
            }),
            devices: inner
                .saved
                .devices
                .iter()
                .map(|d| Device {
                    id: d.id.clone(),
                    name: d.name.clone(),
                    kind: d.kind,
                    last_seen: d.last_seen,
                    expires_at: d.last_seen + UNUSED_LIMIT,
                    connected: enabled && inner.open.contains_key(&d.id),
                })
                .collect(),
        }
    }

    async fn status(&self, refresh: bool) -> RemoteAccess {
        let stale = {
            let mut inner = self.lock();
            if refresh {
                inner.problem = None;
            }
            // Until the screen has asked, or access is on, a poll runs nothing.
            let seen = inner.tailscale.as_ref();
            refresh
                || match seen {
                    Some((at, _)) => at.elapsed() >= STATE_TTL,
                    None => inner.saved.enabled,
                }
        };
        if stale {
            // "다시 확인" answers with what it found; a poll does not queue up.
            self.refresh(refresh).await;
        }
        self.snapshot()
    }

    /// The protocol requests of the settings screen. The caller has checked
    /// that they come from the local app.
    pub async fn handle(&self, request: Request) -> Result<Reply, ProtocolError> {
        let access = |access| Ok(Reply::RemoteAccess { access });
        match request {
            Request::GetRemoteAccess { refresh } => access(self.status(refresh).await),
            Request::SetRemoteAccess { enabled } => {
                self.set_enabled(enabled).await;
                access(self.snapshot())
            }
            Request::CreatePairing => self
                .create_pairing(now())
                .map(|pairing| Reply::PairingCreated { pairing }),
            Request::CancelPairing => {
                self.cancel_pairing();
                Ok(Reply::Ok)
            }
            Request::RevokeDevice { device_id } => {
                self.revoke(&device_id)?;
                access(self.snapshot())
            }
            _ => Err(fail(ErrorCode::BadRequest, "not a remote access request")),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn remote(dir: &std::path::Path) -> Remote {
        let remote = Remote::load(dir.join("remote.json"), dir.join("no-tailscale"), 1).unwrap();
        {
            let mut inner = remote.lock();
            inner.saved.enabled = true;
            inner.saved.authority = Some("mac.tail.ts.net".into());
        }
        remote
    }

    fn code(link: &PairingLink) -> String {
        link.link.split_once('#').unwrap().1.to_owned()
    }

    #[test]
    fn codes_work_once_for_ten_minutes() {
        let dir = tempfile::tempdir().unwrap();
        let remote = remote(dir.path());
        let t = 1_000_000;

        let link = remote.create_pairing(t).unwrap();
        assert!(link.link.starts_with("https://mac.tail.ts.net/pair#"));
        assert_eq!(code(&link).len(), 32);
        assert_eq!(
            remote.pair_at(&code(&link), "a", "", t + PAIRING_TTL),
            Err(PairError::Expired)
        );

        let link = remote.create_pairing(t).unwrap();
        let token = remote
            .pair_at(&code(&link), "a", "", t + PAIRING_TTL - 1)
            .unwrap();
        assert_eq!(token.len(), 64);
        assert_eq!(
            remote.pair_at(&code(&link), "b", "", t),
            Err(PairError::Used)
        );
        assert_eq!(remote.pair_at("nope", "b", "", t), Err(PairError::Invalid));

        // A newer link, and closing it, end the older ones.
        let first = remote.create_pairing(t).unwrap();
        let second = remote.create_pairing(t).unwrap();
        assert_eq!(
            remote.pair_at(&code(&first), "", "", t),
            Err(PairError::Expired)
        );
        remote.cancel_pairing();
        assert_eq!(
            remote.pair_at(&code(&second), "", "", t),
            Err(PairError::Expired)
        );

        // Neither token nor code is on disk, and only we can read it.
        let path = dir.path().join("remote.json");
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains(&token) && !text.contains(&code(&link)));
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn guessing_is_stopped_for_a_minute_and_the_right_code_gets_through() {
        let dir = tempfile::tempdir().unwrap();
        let remote = remote(dir.path());
        let link = remote.create_pairing(0).unwrap();
        for _ in 0..MAX_FAILURES {
            assert_eq!(remote.pair_at("x", "", "", 0), Err(PairError::Invalid));
        }
        assert_eq!(remote.pair_at("x", "", "", 1), Err(PairError::RateLimited));
        assert!(remote.pair_at(&code(&link), "", "", 2).is_ok());
        assert_eq!(remote.pair_at("x", "", "", 3), Err(PairError::RateLimited));
        assert_eq!(
            remote.pair_at("x", "", "", FAILURE_WINDOW),
            Err(PairError::Invalid)
        );
    }

    #[test]
    fn whoever_removes_an_expired_device_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let remote = remote(dir.path());
        let then = now() - UNUSED_LIMIT - 1;
        let paired = |at| {
            let link = remote.create_pairing(at).unwrap();
            remote.pair_at(&code(&link), "p", "", at).unwrap();
        };
        let mut changes = remote.revocations();
        let mut told = move || {
            let told = changes.has_changed().unwrap();
            changes.mark_unchanged();
            told
        };

        // The settings screen finds it.
        paired(then);
        assert!(!told());
        assert!(remote.snapshot().devices.is_empty());
        assert!(told());
        assert!(remote.snapshot().devices.is_empty());
        assert!(!told(), "nothing was removed");

        // The next pairing finds it.
        paired(then);
        assert!(!told());
        paired(now());
        assert!(told());
    }

    #[test]
    fn thirty_days_unused_expires() {
        let dir = tempfile::tempdir().unwrap();
        let remote = remote(dir.path());
        // Paired just under 30 days ago, then just over.
        for (age, works) in [(UNUSED_LIMIT - 60_000, true), (UNUSED_LIMIT + 1, false)] {
            let then = now() - age;
            let link = remote.create_pairing(then).unwrap();
            let token = remote.pair_at(&code(&link), "p", "", then).unwrap();
            assert_eq!(remote.authenticate(&token).is_some(), works);
        }
        // Using it starts the 30 days again; the other one is gone.
        assert_eq!(remote.snapshot().devices.len(), 1);
    }

    #[test]
    fn names_and_kinds() {
        assert_eq!(device_name("  iPad\u{202e}\n "), "iPad");
        assert_eq!(device_name("\n"), "새 기기");
        assert_eq!(device_name(&"가".repeat(99)).chars().count(), 40);
        assert_eq!(device_kind("iPad", "Macintosh"), DeviceKind::Phone);
        assert_eq!(
            device_kind("x", "Mozilla/5.0 (iPhone; …)"),
            DeviceKind::Phone
        );
        assert_eq!(
            device_kind("회사 MacBook", "Macintosh"),
            DeviceKind::Computer
        );
    }
}
