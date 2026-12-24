//! The computer's side of mobile access: who may connect, from where, and
//! the connections themselves. What is said over them is in
//! [`chasm_mobile_protocol`].
//!
//! [`Mobile`] is the whole interface, and synchronous. While access is on, a
//! thread of its own serves phones. While it is off there is no thread and no
//! open port, and until it is first turned on there are no files.
//!
//! # State
//!
//! `Off` → `Setting up` → `On` ⇄ `Paused`
//!
//! Turning access on without a paired phone sets it up: it ends by itself,
//! also after a restart, unless a phone pairs in time.
//!
//! # Order of changes
//!
//! A change that gives phones more, such as pairing, is saved before it takes
//! effect. If it can't be saved, nothing happened. A change that takes
//! something away, such as revoking, takes effect first. If it then can't be
//! saved it stays in effect, is reported, and is saved as soon as possible.
//!
//! # Networks
//!
//! Phones can use the address of a network the user trusts, and those of the
//! Tailscale and WireGuard apps. See [`Why`] for the rest.

// Children start through chasm_core::spawn (see clippy.toml).

mod network;
mod service;
mod state;
mod status;
mod store;
mod system;
#[cfg(test)]
mod tests;

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use chasm_core::clock::system_ms;
use chasm_mobile_protocol::link::{Link, hex};

pub use network::{Interface, Kind, Network, Source};
pub use status::{Access, Address, Device, Problem, Status, Why};
pub use system::System;

use state::{Inner, Service, Shared};
use store::State;

/// How long setup and a pairing code last.
const LASTS: Duration = Duration::from_secs(5 * 60);
/// How long a command waits for the service to look at the network or end.
const PATIENCE: Duration = Duration::from_secs(10);

pub struct Config {
    /// The channel's data directory.
    pub dir: PathBuf,
    /// The scheme of the channel's links, which the pairing link gets too.
    pub scheme: String,
    /// This Chasm's version, to show on phones.
    pub app_version: String,
}

/// Something the owner of [`Mobile`] may want to act on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// [`Mobile::status`] has a new answer.
    Changed,
    /// A phone was paired just now, and saved.
    Paired(Device),
    /// A line for the log.
    Log(String),
}

/// What a phone scans. Give it only to whoever asked for it.
pub struct Pairing {
    /// The link to show as a QR code.
    pub link: String,
    pub until_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// This system can't have mobile access yet.
    Unsupported,
    /// The files can't be used.
    Problem(Problem),
    /// Nothing changed, since the change couldn't be saved.
    NotChanged(String),
    /// The change is in effect but couldn't be saved.
    NotSaved(String),
    Off,
    Paused,
    /// No phone is paired yet, so there is nothing to pause.
    NotPaired,
    /// No address phones could connect to.
    NoAddress,
    /// No network whose router is recognized.
    NoNetwork,
    UnknownDevice,
    /// The service didn't stop, or look at the network, in time.
    Busy,
    /// [`Mobile::start`] wasn't called, or [`Mobile::stop`] was.
    Stopped,
    Failed(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported => Problem::Unsupported.fmt(f),
            Self::Problem(problem) => problem.fmt(f),
            Self::NotChanged(why) => {
                write!(f, "Nothing changed, because it couldn't be saved: {why}")
            }
            Self::NotSaved(why) => Problem::NotSaved { why: why.clone() }.fmt(f),
            Self::Off => f.write_str("Mobile access is off"),
            Self::Paused => f.write_str("Mobile access is paused"),
            Self::NotPaired => f.write_str("No phone is paired"),
            Self::NoAddress => Problem::NoAddress.fmt(f),
            Self::NoNetwork => f.write_str("This computer's network isn't recognized"),
            Self::UnknownDevice => f.write_str("No such phone is paired"),
            Self::Busy => f.write_str("Mobile access is still busy. Try again"),
            Self::Stopped => f.write_str("Mobile access isn't running"),
            Self::Failed(why) => write!(f, "Mobile access can't start: {why}"),
        }
    }
}

impl std::error::Error for Error {}

/// Mobile access to this computer. Dropping it stops the service without
/// waiting.
pub struct Mobile {
    shared: Arc<Shared>,
}

impl Mobile {
    /// Does nothing until [`start`](Self::start).
    ///
    /// `events` is called from any thread, also during a call to this handle,
    /// and holds up mobile access while it runs. It may call
    /// [`status`](Self::status) but no command.
    pub fn new(
        config: Config,
        source: impl Source,
        events: impl Fn(Event) + Send + Sync + 'static,
    ) -> Self {
        Self::lasting(config, Arc::new(source), LASTS, Box::new(events))
    }

    fn lasting(
        config: Config,
        source: Arc<dyn Source>,
        lasts: Duration,
        events: Box<dyn Fn(Event) + Send + Sync>,
    ) -> Self {
        Self {
            shared: Arc::new(Shared::new(source, config, lasts, events)),
        }
    }

    /// Reads the files and serves phones if access was left on. What keeps
    /// it off is in [`status`](Self::status).
    pub fn start(&self) {
        self.shared.reopen();
        let started = self.shared.command(|i, _| {
            let state = i.saved()?.state;
            if let State::SettingUp { until_ms } = state
                && !self.shared.pending(until_ms, system_ms())
            {
                return self.shared.end_setup(i);
            }
            if state == State::Off || !self.shared.source.supported() {
                return Ok(());
            }
            self.shared.require_key(i)?;
            self.shared.launch(i)
        });
        if let Err(e) = started {
            self.shared.log(format!("mobile access: {e}"));
        }
    }

    /// Ends the service for good, as when chasmd exits, and leaves the
    /// settings alone. Returns whether the port was free again in time.
    pub fn stop(&self, deadline: Duration) -> bool {
        self.shared.close();
        self.shared.wait(deadline, |i| i.service == Service::None)
    }

    pub fn status(&self) -> Status {
        self.shared.lock().status()
    }

    /// Without a paired phone, starts setup or gives it its full time again.
    /// Leaves paused access paused.
    pub fn turn_on(&self) -> Result<(), Error> {
        if !self.shared.source.supported() {
            return Err(Error::Unsupported);
        }
        self.shared.command(|i, _| {
            self.shared.require_key(i)?;
            let saved = i.saved()?;
            let next = match saved.state {
                State::Off if saved.paired() => Some(State::On),
                State::Off | State::SettingUp { .. } => Some(self.shared.setup_state()),
                State::On | State::Paused => None,
            };
            if let Some(state) = next {
                self.shared.commit(i, |s| s.state = state)?;
            }
            self.shared.wake.notify_one();
            self.shared.launch(i)
        })
    }

    /// Disconnects every phone and closes the port. Phones stay paired.
    pub fn turn_off(&self) -> Result<(), Error> {
        let saved = self.shared.command(|i, _| {
            i.saved_mut()?.state = State::Off;
            self.shared.halt(i);
            self.shared.store(i)
        });
        self.finish(saved)
    }

    /// Waits for a service that was told to end.
    fn finish(&self, result: Result<(), Error>) -> Result<(), Error> {
        if self.shared.ended(PATIENCE) {
            result
        } else {
            result.and(Err(Error::Busy))
        }
    }

    /// Offers a new pairing code, which replaces the last. Waits, usually
    /// well under a second, if the network hasn't been looked at yet.
    pub fn pair(&self) -> Result<Pairing, Error> {
        let ready = |i: &Inner| match i.saved()?.state {
            State::Off => Err(Error::Off),
            State::Paused => Err(Error::Paused),
            State::SettingUp { .. } | State::On => Ok(()),
        };
        self.shared.command(|i, _| ready(i))?;
        self.looked();
        self.shared.command(|i, _| {
            ready(i)?;
            let endpoints = i.endpoints();
            let key = self.shared.key_of(i)?;
            if endpoints.is_empty() {
                return Err(Error::NoAddress);
            }
            // Setup lasts as long as its code. Also once every phone is
            // revoked, so that access doesn't stay on for nobody.
            if !i.saved()?.paired() {
                let state = self.shared.setup_state();
                self.shared.commit(i, |s| s.state = state)?;
            }
            let code = self.shared.new_code();
            let link = Link {
                host_key: key,
                code: code.value.clone(),
                endpoints,
            };
            let pairing = Pairing {
                link: link.format(&self.shared.scheme),
                until_ms: code.until_ms(),
            };
            i.code = Some(code);
            self.shared.wake.notify_one();
            Ok(pairing)
        })
    }

    /// Waits for every look at the network asked for so far.
    fn looked(&self) -> bool {
        let asked = self.shared.lock().asked;
        self.shared.wait(PATIENCE, |i| {
            i.looked >= asked || i.service != Service::Running
        })
    }

    /// Takes the pairing code back. Ends setup if no phone is paired.
    pub fn cancel(&self) -> Result<(), Error> {
        let saved = self.shared.command(|i, _| {
            i.code = None;
            match i.saved()?.state {
                State::SettingUp { .. } => self.shared.end_setup(i),
                _ => Ok(()),
            }
        });
        self.finish(saved)
    }

    /// Disconnects every phone and lets none back until
    /// [`resume`](Self::resume). Takes back the pairing code.
    pub fn pause(&self) -> Result<(), Error> {
        self.shared.command(|i, _| {
            match i.saved()?.state {
                State::Off => return Err(Error::Off),
                State::SettingUp { .. } => return Err(Error::NotPaired),
                State::On | State::Paused => {}
            }
            i.saved_mut()?.state = State::Paused;
            i.code = None;
            // Those still opening are told that access is paused.
            i.cut(|_, device| device.is_some());
            self.shared.store(i)
        })
    }

    pub fn resume(&self) -> Result<(), Error> {
        self.shared.command(|i, _| match i.saved()?.state {
            State::Off => Err(Error::Off),
            State::Paused => self.shared.commit(i, |s| s.state = State::On),
            State::SettingUp { .. } | State::On => Ok(()),
        })
    }

    /// Disconnects a phone, by its [`Device::id`], and lets it back only
    /// with a new pairing code. Works while access is off too.
    pub fn revoke(&self, id: &str) -> Result<(), Error> {
        self.shared.command(|i, _| {
            let mut devices = i.saved_mut()?.devices.iter_mut();
            let device = devices
                .find(|d| !d.revoked && hex(&d.key) == id)
                .ok_or(Error::UnknownDevice)?;
            device.revoked = true;
            let key = device.key;
            i.cut(|_, device| device == Some(&key));
            self.shared.store(i)
        })
    }

    /// Lets phones use the network this computer is on, or all of them if
    /// it is on several. Returns once they can.
    pub fn trust(&self) -> Result<(), Error> {
        self.on_networks(|i, networks| {
            self.shared.commit(i, |s| {
                for network in networks {
                    if !s.trusted.contains(&network) {
                        s.trusted.push(network);
                    }
                }
            })
        })?;
        if self.looked() {
            Ok(())
        } else {
            Err(Error::Busy)
        }
    }

    /// Undoes [`trust`](Self::trust) for the network this computer is on, and
    /// ends the connections through it.
    pub fn forget(&self) -> Result<(), Error> {
        self.on_networks(|i, networks| {
            i.saved_mut()?.trusted.retain(|n| !networks.contains(n));
            i.distrust(&networks);
            self.shared.store(i)
        })
    }

    fn on_networks(
        &self,
        change: impl FnOnce(&mut Inner, Vec<Network>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.looked();
        self.shared.command(|i, _| {
            if i.service != Service::Running {
                return Err(Error::Off);
            }
            let networks = i.networks();
            if networks.is_empty() {
                return Err(Error::NoNetwork);
            }
            let changed = change(i, networks);
            i.asked += 1;
            self.shared.look.notify_one();
            changed
        })
    }
}

impl Drop for Mobile {
    fn drop(&mut self) {
        self.shared.close();
    }
}
