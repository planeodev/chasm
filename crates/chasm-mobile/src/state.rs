//! What the handle, the service and its connections share, under one lock.
//!
//! Nothing waits or calls out while holding the lock, except to write the
//! files: a change and its save are one step for everyone else.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::num::NonZeroU16;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use chasm_core::clock::system_ms;
use chasm_mobile_protocol::link::hex;
use chasm_mobile_protocol::message::VERSION;
use chasm_mobile_protocol::opening::{Hello, Reason, Welcome};
use chasm_mobile_protocol::wire::{Key, Keypair};
use tokio::sync::Notify;
use tokio::task::AbortHandle;

use crate::network::{Interface, Judge, Judged, Source};
use crate::status::{self, Access, Address, Problem, Status, Why};
use crate::store::{self, Device, Saved, State};
use crate::{Error, Event, service};

/// How many connections may be unproven at once, from one address and in
/// all. Phones on one VPN can share an address, and a phone dials each of the
/// computer's addresses twice.
pub(crate) const UNPROVEN_EACH: usize = 16;
pub(crate) const UNPROVEN: usize = 64;
/// The longest name kept from a phone, in characters.
const MAX_NAME: usize = 64;
/// How long a command waits for an ending service.
const ENDING: Duration = Duration::from_secs(5);

pub(crate) struct Code {
    pub value: String,
    until_ms: i64,
}

impl Code {
    pub fn until_ms(&self) -> i64 {
        self.until_ms
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Service {
    None,
    Running,
    /// Told to end. Its listeners may still be open.
    Ending,
}

struct Connection {
    peer: IpAddr,
    local: Ipv4Addr,
    /// Once admitted.
    device: Option<Key>,
    task: Option<AbortHandle>,
}

pub(crate) struct Inner {
    supported: bool,
    /// `None` until the files have been read.
    saved: Option<Result<Saved, Problem>>,
    key: Option<Result<Option<Keypair>, Problem>>,
    /// Why the files lack a change that is in effect.
    unsaved: Option<String>,
    pub code: Option<Code>,
    pub service: Service,
    /// No service may start any more.
    closed: bool,
    failure: Option<String>,
    /// The last look at the network, with why each address is used or not.
    addresses: Vec<Judged>,
    /// Looks asked for and done. Someone who asks waits for theirs.
    pub asked: u64,
    pub looked: u64,
    /// Whether this service has looked at the network.
    seen: bool,
    connections: HashMap<u64, Connection>,
    next: u64,
    host: String,
    shown: Status,
}

pub(crate) struct Shared {
    inner: Mutex<Inner>,
    /// Follows every change of `inner`, for threads.
    changed: Condvar,
    /// Tells the service to check whether it should end.
    pub wake: Notify,
    /// Asks for a look at the network.
    pub look: Notify,
    pub source: Arc<dyn Source>,
    dir: PathBuf,
    pub scheme: String,
    pub app_version: String,
    /// How long setup and a pairing code last.
    pub lasts: Duration,
    events: Box<dyn Fn(Event) + Send + Sync>,
}

fn after(lasts: Duration) -> i64 {
    system_ms().saturating_add(i64::try_from(lasts.as_millis()).unwrap_or(i64::MAX))
}

/// Text from a phone, for a terminal or the app: one short line without
/// characters that hide or reorder others.
fn clean(text: &str, otherwise: &str) -> String {
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}' | '\u{200e}' | '\u{200f}'
                | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
                | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}')
    };
    let spaced: String = text
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|&c| !hidden(c))
        .collect();
    let line = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = line.chars().take(MAX_NAME).collect();
    // Joiners are part of some emoji, but show nothing by themselves.
    if short
        .chars()
        .all(|c| matches!(c, ' ' | '\u{200c}' | '\u{200d}'))
    {
        otherwise.into()
    } else {
        short.trim_end().into()
    }
}

impl Shared {
    pub fn new(
        source: Arc<dyn Source>,
        config: crate::Config,
        lasts: Duration,
        events: Box<dyn Fn(Event) + Send + Sync>,
    ) -> Self {
        let mut inner = Inner {
            supported: source.supported(),
            saved: None,
            key: None,
            unsaved: None,
            code: None,
            service: Service::None,
            closed: false,
            failure: None,
            addresses: Vec::new(),
            asked: 0,
            looked: 0,
            seen: false,
            connections: HashMap::new(),
            next: 0,
            host: String::new(),
            shown: Status {
                access: Access::Off,
                pairing_until_ms: None,
                port: None,
                addresses: Vec::new(),
                devices: Vec::new(),
                problems: Vec::new(),
            },
        };
        inner.shown = inner.status();
        Self {
            inner: Mutex::new(inner),
            changed: Condvar::new(),
            wake: Notify::new(),
            look: Notify::new(),
            source,
            dir: config.dir,
            scheme: config.scheme,
            app_version: config.app_version,
            lasts,
            events,
        }
    }

    pub fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Changes something, then tells whoever wants to know. Every change
    /// that [`Status`] can show goes through here.
    pub fn update<T>(&self, change: impl FnOnce(&mut Inner, &mut Vec<Event>) -> T) -> T {
        let mut events = Vec::new();
        let result = {
            let mut inner = self.lock();
            let result = change(&mut inner, &mut events);
            let status = inner.status();
            if status != inner.shown {
                inner.shown = status;
                events.push(Event::Changed);
            }
            result
        };
        self.changed.notify_all();
        for event in events {
            (self.events)(event);
        }
        result
    }

    pub fn log(&self, line: String) {
        (self.events)(Event::Log(line));
    }

    /// Waits until `ready`. False if that takes longer than `limit`.
    pub fn wait(&self, limit: Duration, ready: impl Fn(&Inner) -> bool) -> bool {
        let deadline = Instant::now() + limit;
        let mut inner = self.lock();
        while !ready(&inner) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            inner = self
                .changed
                .wait_timeout(inner, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        true
    }

    pub fn ended(&self, limit: Duration) -> bool {
        self.wait(limit, |i| i.service != Service::Ending)
    }

    /// Runs a command of the user's on settings that could be read.
    pub fn command<T>(
        &self,
        run: impl FnOnce(&mut Inner, &mut Vec<Event>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.ended(ENDING);
        self.update(|i, events| {
            if i.closed {
                return Err(Error::Stopped);
            }
            if i.service == Service::Ending {
                return Err(Error::Busy);
            }
            self.load(i);
            if i.unsaved.is_some() {
                let _ = self.store(i);
            }
            i.saved()?;
            run(i, events)
        })
    }

    /// Reads whichever file hasn't been read yet, or couldn't be: someone
    /// may have repaired it.
    pub fn load(&self, i: &mut Inner) {
        if !matches!(i.saved, Some(Ok(_))) {
            i.saved = Some(Saved::load(&self.dir));
            i.key = None;
        }
        if let (Some(Ok(saved)), None | Some(Err(_))) = (&i.saved, &i.key) {
            i.key = Some(store::load_key(&self.dir, saved));
        }
    }

    /// Makes a change that gives phones more: only once it is saved.
    pub fn commit(&self, i: &mut Inner, change: impl FnOnce(&mut Saved)) -> Result<(), Error> {
        let mut next = i.saved()?.clone();
        change(&mut next);
        next.save(&self.dir)
            .map_err(|e| Error::NotChanged(e.to_string()))?;
        i.saved = Some(Ok(next));
        i.unsaved = None;
        Ok(())
    }

    /// Saves what is in effect already.
    pub fn store(&self, i: &mut Inner) -> Result<(), Error> {
        let saved = i.saved()?.save(&self.dir).map_err(|e| e.to_string());
        i.unsaved = saved.as_ref().err().cloned();
        saved.map_err(Error::NotSaved)
    }

    /// Tries again to save what couldn't be.
    pub fn flush(&self) {
        if self.lock().unsaved.is_some() {
            self.update(|i, _| {
                let _ = self.store(i);
            });
        }
    }

    pub fn require_key(&self, i: &mut Inner) -> Result<(), Error> {
        match &i.key {
            Some(Ok(Some(_))) => Ok(()),
            Some(Err(problem)) => Err(Error::Problem(problem.clone())),
            Some(Ok(None)) | None => {
                let key =
                    store::create_key(&self.dir).map_err(|e| Error::NotChanged(e.to_string()))?;
                i.key = Some(Ok(Some(key)));
                Ok(())
            }
        }
    }

    pub fn launch(self: &Arc<Self>, i: &mut Inner) -> Result<(), Error> {
        if i.service != Service::None {
            return Ok(());
        }
        let shared = self.clone();
        std::thread::Builder::new()
            .name("mobile".into())
            .spawn(move || service::run(&shared))
            .map_err(|e| {
                i.failure = Some(e.to_string());
                Error::Failed(e.to_string())
            })?;
        i.service = Service::Running;
        i.failure = None;
        i.asked += 1;
        Ok(())
    }

    /// Ends the service without waiting for it. No connection is served or
    /// admitted from here on.
    pub fn halt(&self, i: &mut Inner) {
        i.code = None;
        i.addresses.clear();
        i.seen = false;
        i.failure = None;
        i.cut(|_, _| true);
        if i.service == Service::Running {
            i.service = Service::Ending;
            self.wake.notify_one();
        }
    }

    pub fn close(&self) {
        self.update(|i, _| {
            i.closed = true;
            self.halt(i);
        });
    }

    pub fn reopen(&self) {
        self.lock().closed = false;
    }

    /// Ends what has expired. Returns whether the service must end, or else
    /// when to ask again.
    pub fn expire(&self) -> Result<Option<Duration>, Over> {
        self.update(|i, _| {
            if i.service != Service::Running {
                return Err(Over);
            }
            let now = system_ms();
            if i.code
                .as_ref()
                .is_some_and(|c| !self.pending(c.until_ms, now))
            {
                i.code = None;
            }
            let state = i.saved().map(|s| s.state);
            if let Ok(State::SettingUp { until_ms }) = state
                && !self.pending(until_ms, now)
            {
                let _ = self.end_setup(i);
                return Err(Over);
            }
            let ends = [
                i.code.as_ref().map(|c| c.until_ms),
                match state {
                    Ok(State::SettingUp { until_ms }) => Some(until_ms),
                    _ => None,
                },
            ];
            let next = ends.into_iter().flatten().min();
            Ok(next.map(|ms| Duration::from_millis(u64::try_from(ms - now).unwrap_or(0))))
        })
    }

    /// Whether a time set with [`after`] is still to come. One much further
    /// away than it was set means that the clock was turned back.
    pub fn pending(&self, until_ms: i64, now: i64) -> bool {
        const SLACK_MS: i64 = 60_000;
        let lasts = i64::try_from(self.lasts.as_millis()).unwrap_or(i64::MAX);
        until_ms > now && until_ms.saturating_sub(now) <= lasts.saturating_add(SLACK_MS)
    }

    /// Off again, since no phone was paired.
    pub fn end_setup(&self, i: &mut Inner) -> Result<(), Error> {
        i.saved_mut()?.state = State::Off;
        self.halt(i);
        self.store(i)
    }

    pub fn setup_state(&self) -> State {
        State::SettingUp {
            until_ms: after(self.lasts),
        }
    }

    pub fn new_code(&self) -> Code {
        Code {
            value: chasm_mobile_protocol::wire::pairing_code(),
            until_ms: after(self.lasts),
        }
    }

    pub fn failed(&self, why: &str) {
        self.log(format!("mobile access failed: {why}"));
        self.update(|i, _| {
            i.addresses.clear();
            i.seen = false;
            i.cut(|_, _| true);
            if i.service == Service::Running {
                i.failure = Some(why.to_owned());
            }
        });
    }

    /// Starts afresh from the files, unless they lack a change. Returns
    /// whether access is still on.
    pub fn reload(&self) -> bool {
        self.update(|i, _| {
            if i.unsaved.is_none() || self.store(i).is_ok() {
                i.saved = None;
                i.key = None;
                self.load(i);
            }
            let on = i.saved().is_ok_and(|s| s.state != State::Off)
                && matches!(i.key, Some(Ok(Some(_))));
            if !on {
                self.halt(i);
            }
            on
        })
    }

    /// The service is gone, and its listeners with it.
    pub fn gone(&self) {
        self.update(|i, _| {
            i.service = Service::None;
            i.addresses.clear();
            i.seen = false;
            i.connections.clear();
        });
    }

    pub fn set_host(&self, name: &str) {
        self.lock().host = clean(name, "Computer");
    }

    /// Which addresses may be used now.
    pub fn wanted(&self, judge: &mut Judge, found: &[Interface]) -> Vec<Ipv4Addr> {
        let i = self.lock();
        let trusted = i.saved().map_or(&[][..], |s| &s.trusted);
        let judged = judge.judge(found, trusted, tokio::time::Instant::now());
        let usable = judged.into_iter().filter(|j| j.why.usable());
        usable.map(|j| j.ip).collect()
    }

    /// Takes in a look at the network and the listeners opened after it.
    /// Judges again, since a network may have been forgotten meanwhile.
    pub fn looked(
        &self,
        asked: u64,
        judge: &mut Judge,
        found: &[Interface],
        troubles: &HashMap<Ipv4Addr, Why>,
        listening: impl Fn(Ipv4Addr) -> bool,
    ) -> Vec<Judged> {
        self.update(|i, _| {
            if i.service != Service::Running {
                return Vec::new();
            }
            let trusted = i.saved().map_or(&[][..], |s| &s.trusted);
            let mut judged = judge.judge(found, trusted, tokio::time::Instant::now());
            for j in judged.iter_mut().filter(|j| j.why.usable()) {
                if let Some(why) = troubles.get(&j.ip) {
                    j.why = why.clone();
                } else if !listening(j.ip) {
                    // Trusted since the listeners were opened. The look that
                    // was asked for with it comes next.
                    j.why = Why::UnknownNetwork;
                }
            }
            i.addresses.clone_from(&judged);
            i.cut_unused();
            i.looked = asked;
            i.seen = true;
            i.failure = None;
            judged
        })
    }

    /// The saved port, if any, and whether a phone relies on it.
    pub fn port(&self) -> (Option<u16>, bool) {
        let i = self.lock();
        let saved = i.saved().ok();
        let relied_on = i.code.is_some() || saved.is_some_and(Saved::paired);
        (i.port(), relied_on)
    }

    pub fn save_port(&self, port: NonZeroU16) -> Result<(), Error> {
        self.update(|i, _| self.commit(i, |s| s.port = Some(port)))
    }

    pub fn key(&self) -> Option<Keypair> {
        match &self.lock().key {
            Some(Ok(key)) => key.clone(),
            _ => None,
        }
    }

    /// The computer's public key.
    pub fn key_of(&self, i: &Inner) -> Result<Key, Error> {
        match &i.key {
            Some(Ok(Some(key))) => Ok(key.public),
            Some(Err(problem)) => Err(Error::Problem(problem.clone())),
            _ => Err(Error::Stopped),
        }
    }

    /// Counts a connection from the moment it is accepted. `None` if there
    /// are too many.
    pub fn track(self: &Arc<Self>, peer: IpAddr, local: Ipv4Addr) -> Option<Tracked> {
        let mut i = self.lock();
        let unproven = i.connections.values().filter(|c| c.device.is_none());
        let (mut each, mut all) = (0, 0);
        for c in unproven {
            all += 1;
            each += usize::from(c.peer == peer);
        }
        if each >= UNPROVEN_EACH || all >= UNPROVEN {
            return None;
        }
        i.next += 1;
        let id = i.next;
        i.connections.insert(
            id,
            Connection {
                peer,
                local,
                device: None,
                task: None,
            },
        );
        Some(Tracked {
            shared: self.clone(),
            id,
        })
    }

    pub fn set_task(&self, id: u64, task: AbortHandle) {
        if let Some(c) = self.lock().connections.get_mut(&id) {
            c.task = Some(task);
        }
    }

    /// Decides on a phone's hello, in the order that
    /// [`opening`](chasm_mobile_protocol::opening) sets. `None` if the
    /// connection should just end.
    pub fn admit(&self, id: u64, key: Key, hello: &Hello) -> Option<Result<Welcome, Reason>> {
        self.update(|i, events| {
            let local = i.connections.get(&id)?.local;
            let used = |j: &Judged| j.ip == local && j.why.usable();
            if i.service != Service::Running || !i.addresses.iter().any(used) {
                return None;
            }
            let decided = self.decide(i, key, hello, events);
            if decided.is_ok()
                && let Some(c) = i.connections.get_mut(&id)
            {
                c.device = Some(key);
            }
            Some(decided.map(|()| Welcome {
                version: VERSION,
                app_version: self.app_version.clone(),
                host: i.host.clone(),
                now_ms: u64::try_from(system_ms()).unwrap_or(0),
                endpoints: i.endpoints().iter().map(ToString::to_string).collect(),
                actions: Vec::new(),
            }))
        })
    }

    fn decide(
        &self,
        i: &mut Inner,
        key: Key,
        hello: &Hello,
        events: &mut Vec<Event>,
    ) -> Result<(), Reason> {
        let now = system_ms();
        let saved = i.saved().map_err(|_| Reason::Failed)?;
        let (state, known) = (saved.state, saved.devices.iter().position(|d| d.key == key));
        let revoked = known.is_some_and(|n| saved.devices[n].revoked);
        let offered = i.code.as_ref().filter(|c| self.pending(c.until_ms, now));
        let fresh = offered.is_some_and(|c| hello.code.as_ref() == Some(&c.value));
        if revoked && !fresh {
            return Err(Reason::Revoked);
        }
        if !hello.speaks(VERSION) {
            return Err(Reason::Incompatible);
        }
        if state == State::Paused {
            return Err(Reason::Paused);
        }
        let device = Device {
            key,
            name: clean(&hello.device, "Phone"),
            app: clean(&hello.app, "Unknown app"),
            app_version: clean(&hello.app_version, "unknown"),
            last_connected_ms: now,
            revoked: false,
        };
        match known {
            Some(n) if !revoked => {
                // A phone already allowed in isn't kept out by a full disk.
                i.saved_mut().map_err(|_| Reason::Failed)?.devices[n] = device;
                let _ = self.store(i);
            }
            _ if fresh => {
                let paired = device.clone();
                self.commit(i, |s| {
                    match known {
                        Some(n) => s.devices[n] = device,
                        None => s.devices.push(device),
                    }
                    s.state = State::On;
                })
                .map_err(|_| Reason::Failed)?;
                events.push(Event::Paired(shown(&paired, true)));
            }
            _ if hello.code.is_some() => return Err(Reason::BadCode),
            _ => return Err(Reason::NotPaired),
        }
        if fresh {
            i.code = None;
        }
        Ok(())
    }
}

/// The service must end.
#[derive(Debug)]
pub(crate) struct Over;

fn shown(d: &Device, connected: bool) -> status::Device {
    status::Device {
        id: hex(&d.key),
        name: d.name.clone(),
        app: d.app.clone(),
        app_version: d.app_version.clone(),
        last_connected_ms: d.last_connected_ms,
        connected,
    }
}

impl Inner {
    pub fn saved(&self) -> Result<&Saved, Error> {
        match &self.saved {
            Some(Ok(saved)) => Ok(saved),
            Some(Err(problem)) => Err(Error::Problem(problem.clone())),
            None => Err(Error::Stopped),
        }
    }

    pub fn saved_mut(&mut self) -> Result<&mut Saved, Error> {
        match &mut self.saved {
            Some(Ok(saved)) => Ok(saved),
            Some(Err(problem)) => Err(Error::Problem(problem.clone())),
            None => Err(Error::Stopped),
        }
    }

    pub fn status(&self) -> Status {
        let saved = self.saved().ok();
        let state = saved.map_or(State::Off, |s| s.state);
        let mut problems = Vec::new();
        if state != State::Off && !self.supported {
            problems.push(Problem::Unsupported);
        }
        if let Some(Err(problem)) = &self.saved {
            problems.push(problem.clone());
        }
        if let Some(Err(problem)) = &self.key {
            problems.push(problem.clone());
        }
        let access = match state {
            _ if !problems.is_empty() => Access::Off,
            State::Off => Access::Off,
            State::SettingUp { until_ms } => Access::SettingUp { until_ms },
            State::On => Access::On,
            State::Paused => Access::Paused,
        };
        if let Some(why) = &self.unsaved {
            problems.push(Problem::NotSaved { why: why.clone() });
        }
        if let Some(why) = &self.failure {
            problems.push(Problem::Failed { why: why.clone() });
        }
        let port = self.port();
        let taken = self.addresses.iter().any(|j| j.why == Why::PortTaken);
        if let Some(port) = port.filter(|_| taken) {
            problems.push(Problem::PortTaken { port });
        } else if self.seen && !self.addresses.iter().any(|j| j.why.usable()) {
            problems.push(Problem::NoAddress);
        }
        let connected = |d: &Device| self.connections.values().any(|c| c.device == Some(d.key));
        let devices = saved.map_or(&[][..], |s| &s.devices).iter();
        Status {
            access,
            pairing_until_ms: self.code.as_ref().map(|c| c.until_ms),
            port,
            addresses: self
                .addresses
                .iter()
                .map(|j| Address {
                    interface: j.interface.clone(),
                    ip: j.ip,
                    used: j.why.usable(),
                    why: j.why.clone(),
                })
                .collect(),
            devices: devices
                .filter(|d| !d.revoked)
                .map(|d| shown(d, connected(d)))
                .collect(),
            problems,
        }
    }

    fn port(&self) -> Option<u16> {
        self.saved().ok()?.port.map(NonZeroU16::get)
    }

    /// Where phones can connect, best first.
    pub fn endpoints(&self) -> Vec<SocketAddr> {
        let Some(port) = self.port() else {
            return Vec::new();
        };
        let used = self.addresses.iter().filter(|j| j.why.usable());
        used.map(|j| (j.ip, port).into()).collect()
    }

    /// The networks this computer is on.
    pub fn networks(&self) -> Vec<crate::Network> {
        let known = self.addresses.iter().filter_map(|j| j.network.clone());
        known.collect()
    }

    /// Stops using the addresses of networks no longer trusted.
    pub fn distrust(&mut self, networks: &[crate::Network]) {
        for j in &mut self.addresses {
            if let Some(n) = j.network.as_ref().filter(|n| networks.contains(n)) {
                let subnet = n.subnet.clone();
                j.why = Why::UntrustedNetwork { subnet };
            }
        }
        self.cut_unused();
    }

    fn cut_unused(&mut self) {
        let used: Vec<_> = self
            .addresses
            .iter()
            .filter(|j| j.why.usable())
            .map(|j| j.ip)
            .collect();
        self.cut(|local, _| !used.contains(&local));
    }

    /// Ends connections by the address they came to and their device. One
    /// that isn't admitted yet never will be.
    pub fn cut(&mut self, which: impl Fn(Ipv4Addr, Option<&Key>) -> bool) {
        self.connections.retain(|_, c| {
            let cut = which(c.local, c.device.as_ref());
            if let Some(task) = c.task.as_ref().filter(|_| cut) {
                task.abort();
            }
            !cut
        });
    }
}

/// A connection's entry, which goes when the connection does.
pub(crate) struct Tracked {
    pub shared: Arc<Shared>,
    pub id: u64,
}

impl Drop for Tracked {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.shared.log("a phone's connection failed".into());
        }
        self.shared.update(|i, _| i.connections.remove(&self.id));
    }
}

/// Whether an error from binding means that another program has the port.
pub(crate) fn taken(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::AddrInUse
}

#[cfg(test)]
mod tests {
    use super::clean;

    #[test]
    fn names_from_phones_are_one_short_plain_line() {
        assert_eq!(clean("Ada's iPhone", "Phone"), "Ada's iPhone");
        assert_eq!(clean(" a\n\tb\u{1b}[31m\u{202e}c ", "Phone"), "a b[31mc");
        assert_eq!(clean("👩\u{200d}💻", "Phone"), "👩\u{200d}💻");
        for empty in ["", " \n", "\u{200b}\u{feff}", "\u{200d}"] {
            assert_eq!(clean(empty, "Phone"), "Phone");
        }
        assert_eq!(clean(&"é".repeat(500), "Phone").chars().count(), 64);
    }
}
