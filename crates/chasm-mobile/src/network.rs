//! Which of this computer's addresses phones may use.

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::net::Ipv4Addr;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::Notify;
use tokio::time::Instant;

use crate::status::Why;

/// How long an address stays in use while its network's router can't be
/// recognized, as after a wake.
const GRACE: Duration = Duration::from_secs(15);
/// How long after a change the system may still be finding things out.
const SETTLING: Duration = Duration::from_secs(15);
const SOON: Duration = Duration::from_secs(3);
/// Between looks when nothing reports a change.
const RECHECK: Duration = Duration::from_secs(60);

/// The computer's network. [`System`](crate::System) is the real one, and
/// tests bring their own.
pub trait Source: Send + Sync + 'static {
    /// Whether mobile access can work here at all.
    fn supported(&self) -> bool {
        true
    }

    /// The computer's name, to show on phones. May block.
    fn host_name(&self) -> String;

    /// The addresses phones might reach. May block, for a few seconds at
    /// most.
    fn look(&self) -> io::Result<Vec<Interface>>;

    /// Notifies `changed` whenever [`look`](Self::look) may have a new
    /// answer. Runs for as long as access is on and ends only if it can't
    /// go on, with the reason.
    fn watch(&self, changed: Arc<Notify>) -> Pin<Box<dyn Future<Output = String> + Send>>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Interface {
    pub name: String,
    pub ip: Ipv4Addr,
    pub kind: Kind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Wi-Fi or Ethernet, with its network once the router is recognized.
    Lan(Option<Network>),
    /// A VPN, with the bundle ID of the app that runs it.
    Tunnel(Option<String>),
    /// Virtual machines, containers and links between Apple devices.
    Virtual,
}

/// A network by its router's hardware address and its subnet. Names of Wi-Fi
/// networks need the Location permission, and Ethernet has none.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Network {
    pub router: String,
    pub subnet: String,
}

fn vpn(app: &str) -> Why {
    // Address ranges can't tell VPNs apart: Twingate, for one, uses
    // Tailscale's.
    let known = [
        ("io.tailscale.", "Tailscale"),
        ("com.wireguard.", "WireGuard"),
    ];
    match known.iter().find(|(id, _)| app.starts_with(id)) {
        Some((_, name)) => Why::PersonalVpn {
            app: (*name).into(),
        },
        None => Why::OtherVpn { app: app.into() },
    }
}

/// The order in which phones should try addresses.
fn rank(kind: &Kind) -> u8 {
    match kind {
        Kind::Tunnel(Some(app)) if app.starts_with("io.tailscale.") => 0,
        Kind::Lan(_) => 1,
        Kind::Tunnel(_) => 2,
        Kind::Virtual => 3,
    }
}

/// An interface and what was decided about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Judged {
    pub interface: String,
    pub ip: Ipv4Addr,
    pub why: Why,
    /// Also while its router is being looked for again.
    pub network: Option<Network>,
}

/// Remembers recognized networks through moments when their routers can't be.
#[derive(Default)]
pub(crate) struct Judge {
    /// Each address's trusted network, and since when it isn't recognized.
    known: HashMap<Ipv4Addr, (Network, Option<Instant>)>,
}

impl Judge {
    pub fn judge(&mut self, found: &[Interface], trusted: &[Network], now: Instant) -> Vec<Judged> {
        self.known.retain(|ip, (network, since)| {
            let recognized = found
                .iter()
                .any(|i| i.ip == *ip && matches!(i.kind, Kind::Lan(Some(_))));
            if recognized {
                *since = None;
            } else {
                since.get_or_insert(now);
            }
            trusted.contains(network) && since.is_none_or(|s| now - s < GRACE)
        });
        let mut found: Vec<_> = found.iter().collect();
        found.sort_by_key(|i| (rank(&i.kind), &i.name, i.ip));
        let judged = found.into_iter().map(|i| {
            let (why, network) = match &i.kind {
                Kind::Virtual => (Why::Virtual, None),
                Kind::Tunnel(None) => (Why::UnknownTunnel, None),
                Kind::Tunnel(Some(app)) => (vpn(app), None),
                Kind::Lan(Some(network)) => {
                    let subnet = network.subnet.clone();
                    let why = if trusted.contains(network) {
                        self.known.insert(i.ip, (network.clone(), None));
                        Why::TrustedNetwork { subnet }
                    } else {
                        self.known.remove(&i.ip);
                        Why::UntrustedNetwork { subnet }
                    };
                    (why, Some(network.clone()))
                }
                Kind::Lan(None) => match self.known.get(&i.ip) {
                    Some((network, _)) => {
                        let subnet = network.subnet.clone();
                        (Why::RecognizingNetwork { subnet }, Some(network.clone()))
                    }
                    None => (Why::UnknownNetwork, None),
                },
            };
            Judged {
                interface: i.name.clone(),
                ip: i.ip,
                why,
                network,
            }
        });
        judged.collect()
    }

    fn next_expiry(&self) -> Option<Instant> {
        let since = self.known.values().filter_map(|(_, since)| *since);
        since.min().map(|s| s + GRACE)
    }
}

/// When to look again without being told to.
pub(crate) struct Pace {
    changed: Instant,
    /// The change has been looked at more than once.
    twice: bool,
    failures: u32,
}

impl Pace {
    pub fn new(now: Instant) -> Self {
        Self {
            changed: now,
            twice: false,
            failures: 0,
        }
    }

    pub fn changed(&mut self, now: Instant) {
        *self = Self::new(now);
    }

    /// `stuck` if an address that may be used can't be listened on.
    pub fn next(
        &mut self,
        judged: &[Judged],
        judge: &Judge,
        stuck: bool,
        now: Instant,
    ) -> Duration {
        let unsettled = judged.iter().any(|j| {
            matches!(
                j.why,
                Why::UnknownNetwork | Why::UnknownTunnel | Why::RecognizingNetwork { .. }
            )
        });
        let settling = now - self.changed < SETTLING;
        // An app can claim its tunnel, and a router answer, after the
        // address appears.
        let mut wait = if !self.twice || (unsettled && settling) {
            SOON
        } else {
            RECHECK
        };
        self.twice = true;
        if stuck {
            wait = wait.min(Duration::from_secs(1 << self.failures.min(5)));
            self.failures += 1;
        } else {
            self.failures = 0;
        }
        match judge.next_expiry() {
            Some(at) => wait.min(at.saturating_duration_since(now)),
            None => wait,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(name: &str, kind: Kind) -> Interface {
        Interface {
            name: name.into(),
            ip: Ipv4Addr::new(192, 168, 1, 42),
            kind,
        }
    }

    fn network(router: &str) -> Network {
        Network {
            router: router.into(),
            subnet: "192.168.1.0/24".into(),
        }
    }

    fn usable(judge: &mut Judge, kind: Kind, trusted: &[Network], now: Instant) -> bool {
        judge.judge(&[at("x", kind)], trusted, now)[0].why.usable()
    }

    #[test]
    fn only_personal_vpns_are_used() {
        let now = Instant::now();
        for (app, used) in [
            (Some("com.wireguard.macos"), true),
            (Some("io.tailscale.ipn.macsys"), true),
            (Some("com.twingate.macos"), false),
            (Some("com.example.com.wireguard.macos"), false),
            (None, false),
        ] {
            let kind = Kind::Tunnel(app.map(Into::into));
            assert_eq!(
                usable(&mut Judge::default(), kind, &[], now),
                used,
                "{app:?}"
            );
        }
        assert!(!usable(&mut Judge::default(), Kind::Virtual, &[], now));
        assert!(Why::UnknownTunnel.to_string().contains("wg-quick"));
    }

    #[test]
    fn tailscale_comes_first() {
        let found = [
            at("bridge100", Kind::Virtual),
            at("utun4", Kind::Tunnel(Some("com.wireguard.macos".into()))),
            at("en0", Kind::Lan(None)),
            at("utun9", Kind::Tunnel(Some("io.tailscale.ipn.macos".into()))),
        ];
        let judged = Judge::default().judge(&found, &[], Instant::now());
        let names: Vec<_> = judged.iter().map(|j| j.interface.as_str()).collect();
        assert_eq!(names, ["utun9", "en0", "utun4", "bridge100"]);
    }

    #[test]
    fn a_lan_needs_a_recognized_and_trusted_router() {
        let (home, cafe) = (network("a"), network("b"));
        let trusted = [home.clone()];
        let now = Instant::now();
        let mut j = Judge::default();
        assert!(!usable(&mut j, Kind::Lan(None), &trusted, now));
        assert!(usable(&mut j, Kind::Lan(Some(home)), &trusted, now));
        assert!(!usable(&mut j, Kind::Lan(Some(cafe)), &trusted, now));
        // The other network ended the first one's claim to a grace period.
        assert!(!usable(&mut j, Kind::Lan(None), &trusted, now));
    }

    #[test]
    fn an_unrecognized_router_is_given_a_moment() {
        let home = network("a");
        let trusted = [home.clone()];
        let start = Instant::now();
        let after = |s| start + Duration::from_secs(s);
        let mut j = Judge::default();
        assert!(usable(&mut j, Kind::Lan(Some(home)), &trusted, start));
        // Counted from when it is first missed, not from the last look.
        assert!(usable(&mut j, Kind::Lan(None), &trusted, after(100)));
        // The address can be gone for a while too.
        j.judge(&[], &trusted, after(105));
        assert!(usable(&mut j, Kind::Lan(None), &trusted, after(114)));
        assert_eq!(j.next_expiry(), Some(after(115)));
        assert!(!usable(&mut j, Kind::Lan(None), &trusted, after(115)));
        assert!(!usable(&mut j, Kind::Lan(None), &trusted, after(116)));
    }

    #[test]
    fn a_forgotten_network_gets_no_moment() {
        let home = network("a");
        let now = Instant::now();
        let mut j = Judge::default();
        assert!(usable(&mut j, Kind::Lan(Some(home.clone())), &[home], now));
        assert!(!usable(&mut j, Kind::Lan(None), &[], now));
    }

    #[test]
    fn looks_are_rare_once_things_settle() {
        let start = Instant::now();
        let after = |s| start + Duration::from_secs(s);
        let (mut pace, mut judge) = (Pace::new(start), Judge::default());
        let quiet = judge.judge(&[at("bridge100", Kind::Virtual)], &[], start);
        assert_eq!(pace.next(&quiet, &judge, false, start), SOON);
        assert_eq!(pace.next(&quiet, &judge, false, after(3)), RECHECK);

        // A tunnel nobody claims is looked at a few times, not forever.
        let tunnel = judge.judge(&[at("utun9", Kind::Tunnel(None))], &[], start);
        pace.changed(start);
        assert_eq!(pace.next(&tunnel, &judge, false, start), SOON);
        assert_eq!(pace.next(&tunnel, &judge, false, after(3)), SOON);
        assert_eq!(pace.next(&tunnel, &judge, false, after(15)), RECHECK);

        let waits: Vec<_> = (0..8)
            .map(|_| pace.next(&quiet, &judge, true, after(20)).as_secs())
            .collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 32, 32]);
    }
}
