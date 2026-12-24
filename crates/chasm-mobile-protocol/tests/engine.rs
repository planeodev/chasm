//! The phone's engine against a small computer, over TCP on loopback.

mod host;

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use chasm_mobile_protocol::client::{Client, Config, Event, Trouble};
use chasm_mobile_protocol::link::Link;
use chasm_mobile_protocol::message::VERSION;
use chasm_mobile_protocol::opening::{Reason, Refused, Reply, Side, Welcome};
use chasm_mobile_protocol::wire::{self, Incoming, Keypair};
use host::Host;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio::sync::watch;
use tokio::time::{Instant, sleep, timeout};

const LONG: Duration = Duration::from_secs(600);
const SHORT: Duration = Duration::from_secs(3);

struct Phone {
    client: Client,
    events: UnboundedReceiver<Event>,
}

fn phone(key: &Keypair, link: &Link, code: Option<&str>) -> Phone {
    let (tx, events) = unbounded_channel();
    let config = Config {
        private_key: key.private,
        host_key: link.host_key,
        endpoints: link.endpoints.clone(),
        app: "Someone else's app".into(),
        app_version: "9.9".into(),
        device: "Test phone".into(),
        code: code.map(Into::into),
    };
    let (client, engine) = Client::new(config, move |e| {
        let _ = tx.send(e);
    });
    tokio::spawn(engine);
    Phone { client, events }
}

fn pairing(key: &Keypair, link: &Link) -> Phone {
    phone(key, link, Some(&link.code))
}

async fn paired(host: &Host) -> Phone {
    let mut p = pairing(&Keypair::generate(), &host.pair());
    p.connected().await;
    p
}

impl Phone {
    async fn until(&mut self, what: &str, want: impl Fn(&Event) -> bool) -> Event {
        let mut seen = Vec::new();
        let found = timeout(Duration::from_secs(20), async {
            loop {
                let e = self.events.recv().await.expect("the engine runs");
                if want(&e) {
                    return e;
                }
                seen.push(e);
            }
        })
        .await;
        found.unwrap_or_else(|_| panic!("no {what}, only {seen:#?}"))
    }

    async fn connected(&mut self) -> SocketAddr {
        let e = self
            .until("connection", |e| matches!(e, Event::Connected { .. }))
            .await;
        match e {
            Event::Connected { endpoint, .. } => endpoint,
            _ => unreachable!(),
        }
    }

    async fn disconnected(&mut self) {
        self.until("disconnection", |e| matches!(e, Event::Disconnected { .. }))
            .await;
    }

    async fn refused(&mut self) -> Refused {
        match self
            .until("refusal", |e| matches!(e, Event::Refused(_)))
            .await
        {
            Event::Refused(r) => r,
            _ => unreachable!(),
        }
    }

    /// Waits for the open connection to pass a test, and fails if it is
    /// replaced instead.
    async fn still_connected(&mut self) {
        let e = self
            .until("answer", |e| match e {
                Event::Log(l) => l.contains("still connected"),
                Event::Disconnected { .. } => true,
                _ => false,
            })
            .await;
        assert!(matches!(e, Event::Log(_)), "{e:?}");
    }

    /// Everything but log lines that happens within `time`.
    async fn within(&mut self, time: Duration) -> Vec<Event> {
        sleep(time).await;
        let mut all = Vec::new();
        while let Ok(e) = self.events.try_recv() {
            if !matches!(e, Event::Log(_)) {
                all.push(e);
            }
        }
        all
    }
}

#[tokio::test]
async fn a_code_pairs_one_phone_once() {
    let h = Host::start().await;
    let link = h.pair();
    let (a, b) = (Keypair::generate(), Keypair::generate());
    pairing(&a, &link).connected().await;
    assert_eq!(pairing(&b, &link).refused().await.reason, Reason::BadCode);
    assert_eq!(
        phone(&b, &link, None).refused().await.reason,
        Reason::NotPaired
    );
    // The paired one needs no code.
    phone(&a, &link, None).connected().await;
    let hellos = &h.state().hellos;
    assert_eq!(hellos[0].app, "Someone else's app");
    assert_eq!(hellos[0].app_version, "9.9");
}

#[tokio::test]
async fn a_lost_pairing_reply_needs_no_new_scan() {
    let h = Host::start().await;
    h.state().lose_replies = 1;
    let mut p = pairing(&Keypair::generate(), &h.pair());
    p.connected().await;
    assert_eq!(h.state().devices.len(), 1);
    // The code is sent until the first welcome only.
    p.client.reconnect();
    p.connected().await;
    let codes: Vec<_> = h.state().hellos.iter().map(|h| h.code.is_some()).collect();
    assert_eq!(codes, [true, true, false]);
}

#[tokio::test]
async fn revoking_ends_one_phone_and_not_the_other() {
    let h = Host::start().await;
    let a = Keypair::generate();
    let mut pa = pairing(&a, &h.pair());
    pa.connected().await;
    let mut pb = paired(&h).await;
    h.revoke(&a.public);
    assert_eq!(pa.refused().await.reason, Reason::Revoked);
    // It stays so until someone asks, whatever the network does.
    pa.client.network("wifi");
    pa.client.network("cellular");
    assert_eq!(pa.within(Duration::from_millis(500)).await, []);
    pa.client.reconnect();
    assert_eq!(pa.refused().await.reason, Reason::Revoked);
    pb.client.returned(SHORT);
    pb.still_connected().await;
    // A new code lets the revoked phone back in.
    pairing(&a, &h.pair()).connected().await;
}

#[tokio::test]
async fn pausing_disconnects_and_resuming_needs_no_scan() {
    let h = Host::start().await;
    let mut p = paired(&h).await;
    h.pause();
    assert_eq!(p.refused().await.reason, Reason::Paused);
    // Checks again without alternating between two states.
    let e = p
        .until("another event", |e| !matches!(e, Event::Log(_)))
        .await;
    assert!(
        matches!(&e, Event::Refused(r) if r.reason == Reason::Paused),
        "{e:?}"
    );
    h.state().paused = false;
    p.connected().await;
}

#[tokio::test]
async fn a_version_mismatch_is_explained_and_keeps_the_code() {
    let h = Host::start().await;
    h.state().version = VERSION + 1;
    let mut p = pairing(&Keypair::generate(), &h.pair());
    let refused = p.refused().await;
    assert_eq!(refused.reason, Reason::Incompatible);
    assert_eq!(refused.outdated(VERSION, VERSION), Some(Side::Phone));
    h.state().version = VERSION;
    p.client.returned(SHORT);
    p.connected().await;
}

#[tokio::test]
async fn another_computer_at_the_address_is_not_trusted() {
    let (real, other) = (Host::start().await, Host::start().await);
    let mut link = real.pair();
    link.endpoints = vec![other.at];
    let e = pairing(&Keypair::generate(), &link)
        .until("failure", |e| matches!(e, Event::Unreachable { .. }))
        .await;
    assert!(
        matches!(
            e,
            Event::Unreachable {
                trouble: Trouble::HungUp,
                ..
            }
        ),
        "{e:?}"
    );
    assert!(other.state().hellos.is_empty());
    // With both addresses known it finds the real one.
    link.endpoints.push(real.at);
    assert_eq!(
        pairing(&Keypair::generate(), &link).connected().await,
        real.at
    );
}

/// Relays to `to`, and can stop passing anything on while keeping
/// connections open, as a network that went away does. Counts the
/// connections made to it.
struct Relay {
    at: SocketAddr,
    stuck: watch::Sender<bool>,
    dials: Arc<AtomicUsize>,
}

async fn relay(to: SocketAddr) -> Relay {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    let (tx, stuck) = watch::channel(false);
    let dials = Arc::new(AtomicUsize::new(0));
    let count = dials.clone();
    tokio::spawn(async move {
        loop {
            let (mut near, _) = listener.accept().await.unwrap();
            count.fetch_add(1, Ordering::SeqCst);
            let mut stuck = stuck.clone();
            tokio::spawn(async move {
                let copy = async {
                    let mut far = TcpStream::connect(to).await.unwrap();
                    let _ = tokio::io::copy_bidirectional(&mut near, &mut far).await;
                };
                let jammed = async { drop(stuck.wait_for(|s| *s).await) };
                let freed = tokio::select! {
                    biased;
                    () = jammed => false,
                    () = copy => true,
                };
                if !freed {
                    drop(stuck.wait_for(|s| !*s).await);
                }
            });
        }
    });
    Relay {
        at,
        stuck: tx,
        dials,
    }
}

impl Relay {
    fn dials(&self) -> usize {
        self.dials.load(Ordering::SeqCst)
    }
}

#[tokio::test]
async fn a_swallowed_first_connection_is_hedged() {
    let h = Host::start().await;
    let relay = relay(h.at).await;
    relay.stuck.send(true).unwrap();
    let mut link = h.pair();
    link.endpoints = vec![relay.at];
    let began = Instant::now();
    let mut p = pairing(&Keypair::generate(), &link);
    sleep(Duration::from_millis(1500)).await;
    // Later connections work; the first stayed unanswered and now closes.
    relay.stuck.send(false).unwrap();
    p.connected().await;
    let took = began.elapsed();
    assert!(
        took >= Duration::from_secs(2) && took < Duration::from_secs(4),
        "{took:?}"
    );
}

#[tokio::test]
async fn a_dead_route_is_noticed_and_the_other_used() {
    let h = Host::start().await;
    let relay = relay(h.at).await;
    let mut link = h.pair();
    link.endpoints = vec![relay.at, h.at];
    h.state().endpoints = vec![relay.at.to_string(), "later:1".into(), h.at.to_string()];
    let mut p = pairing(&Keypair::generate(), &link);
    p.client.network("wifi");
    assert_eq!(p.connected().await, relay.at);
    relay.stuck.send(true).unwrap();
    let began = Instant::now();
    p.client.network("cellular");
    assert_eq!(p.connected().await, h.at);
    let took = began.elapsed();
    assert!(took < Duration::from_secs(4), "{took:?}");
}

#[tokio::test]
async fn the_computers_new_addresses_are_taken_up() {
    let h = Host::start().await;
    let relay = relay(h.at).await;
    h.state().endpoints = vec!["later:1".into(), relay.at.to_string()];
    let mut p = pairing(&Keypair::generate(), &h.pair());
    let e = p
        .until("addresses", |e| matches!(e, Event::Endpoints(_)))
        .await;
    assert_eq!(e, Event::Endpoints(vec![relay.at]));
    p.client.reconnect();
    p.disconnected().await;
    assert_eq!(p.connected().await, relay.at);
}

#[tokio::test]
async fn a_connection_survives_a_short_absence_only() {
    let h = Host::start().await;
    let mut p = paired(&h).await;
    p.client.left();
    p.client.returned(SHORT);
    p.still_connected().await;
    p.client.left();
    p.client.returned(LONG);
    p.disconnected().await;
    p.connected().await;
    assert_eq!(p.within(Duration::from_millis(500)).await, []);
    assert_eq!(h.state().hellos.len(), 2);
}

#[tokio::test]
async fn a_connection_made_before_the_app_reports_back_is_kept() {
    let h = Host::start().await;
    let mut p = paired(&h).await;
    p.client.left();
    // The computer gave up on the sleeping phone, and the system lets the
    // engine run before the app is told that it is back.
    h.drop_connections(|_| true);
    p.disconnected().await;
    p.connected().await;
    p.client.returned(LONG);
    p.still_connected().await;
    assert_eq!(p.within(Duration::from_millis(500)).await, []);
    assert_eq!(h.state().hellos.len(), 2);
}

#[tokio::test]
async fn only_a_new_network_restarts_a_dial() {
    let h = Host::start().await;
    let relay = relay(h.at).await;
    relay.stuck.send(true).unwrap();
    let mut link = h.pair();
    link.endpoints = vec![relay.at];
    let p = pairing(&Keypair::generate(), &link);
    for _ in 0..5 {
        sleep(Duration::from_millis(100)).await;
        p.client.network("wifi");
        p.client.left();
        p.client.returned(LONG);
        p.client.reconnect();
    }
    assert_eq!(relay.dials(), 1);
    p.client.network("cellular");
    sleep(Duration::from_millis(300)).await;
    assert_eq!(relay.dials(), 2);
}

/// A computer that pairs with anyone after `delay`, then says `extra` and
/// nothing more.
async fn silent(delay: Duration, extra: &'static [u8]) -> Link {
    let key = Keypair::generate();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let link = Link {
        host_key: key.public,
        code: "00".into(),
        endpoints: vec![listener.local_addr().unwrap()],
    };
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let private = key.private;
            tokio::spawn(async move {
                sleep(delay).await;
                let Ok(Incoming {
                    reader, mut writer, ..
                }) = wire::accept(stream, &private).await
                else {
                    return;
                };
                let welcome = Reply::Welcome(Welcome {
                    version: VERSION,
                    app_version: "0.2.0".into(),
                    host: "Silent".into(),
                    now_ms: 1,
                    endpoints: Vec::new(),
                    actions: Vec::new(),
                });
                writer.send(&welcome).await.unwrap();
                if !extra.is_empty() {
                    writer.send_bytes(extra).await.unwrap();
                }
                std::future::pending::<()>().await;
                drop(reader);
            });
        }
    });
    link
}

#[tokio::test]
async fn a_return_while_dialing_tests_the_new_connection() {
    let link = silent(Duration::from_millis(300), b"").await;
    let mut p = pairing(&Keypair::generate(), &link);
    sleep(Duration::from_millis(100)).await;
    p.client.returned(LONG);
    p.connected().await;
    let began = Instant::now();
    p.disconnected().await;
    let took = began.elapsed();
    assert!(took < Duration::from_secs(4), "{took:?}");
}

#[tokio::test]
async fn three_unanswered_heartbeats_end_a_connection() {
    let link = silent(Duration::ZERO, br#"{"type":"added_later","x":[1]}"#).await;
    let mut p = pairing(&Keypair::generate(), &link);
    p.connected().await;
    // An unknown message changes nothing.
    assert_eq!(p.within(Duration::from_millis(300)).await, []);
    // Nothing more arrives, so time can run as fast as the timers allow.
    tokio::time::pause();
    let began = Instant::now();
    p.disconnected().await;
    let took = began.elapsed();
    assert!(
        took > Duration::from_secs(14) && took < Duration::from_secs(21),
        "{took:?}"
    );
}

#[tokio::test]
async fn a_computer_that_keeps_hanging_up_is_dialed_ever_less() {
    let h = Host::start().await;
    h.state().flaky = true;
    let _p = pairing(&Keypair::generate(), &h.pair());
    sleep(Duration::from_millis(2500)).await;
    // At once, then after one second, then after two.
    assert_eq!(h.state().hellos.len(), 3);
}

#[tokio::test]
async fn an_address_nobody_listens_on_is_told_apart_and_tried_again() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    drop(listener);
    let link = Link {
        host_key: Keypair::generate().public,
        code: "00".into(),
        endpoints: vec![at],
    };
    let mut p = pairing(&Keypair::generate(), &link);
    let mut seen = Vec::new();
    while seen.len() < 3 {
        seen.push(p.until("event", |e| !matches!(e, Event::Log(_))).await);
    }
    // One steady state, rather than connecting again and again.
    assert_eq!(seen[0], Event::Connecting);
    for e in &seen[1..] {
        assert!(
            matches!(
                e,
                Event::Unreachable {
                    trouble: Trouble::NotListening,
                    ..
                }
            ),
            "{e:?}"
        );
    }
}
