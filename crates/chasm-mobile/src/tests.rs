//! The handle, driven as chasmd would, with the real phone engine over TCP
//! on loopback.

use std::fs;
use std::future::Future;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chasm_mobile_protocol::client::{Client, Config as PhoneConfig, Event as Phoned};
use chasm_mobile_protocol::link::Link;
use chasm_mobile_protocol::message::{ClientMsg, HostMsg, SILENCE, VERSION};
use chasm_mobile_protocol::opening::{Hello, Reason, Reply};
use chasm_mobile_protocol::wire::{self, Keypair};
use tempfile::TempDir;
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio::time::{Instant, sleep, timeout};

use super::*;
use crate::state::UNPROVEN_EACH;
use crate::store::{KEY, SAVED, Saved};

const SOON: Duration = Duration::from_secs(20);

/// A network with this computer's loopback address on it.
#[derive(Clone)]
struct Fake(Arc<Mutex<Net>>);

struct Net {
    kind: Kind,
    supported: bool,
    /// Panic at the next look.
    break_look: bool,
    /// How long a look takes.
    slow: Duration,
    changed: Option<Arc<Notify>>,
    /// Makes the watcher panic.
    break_watch: Arc<Notify>,
}

fn wifi(router: &str) -> Kind {
    Kind::Lan(Some(Network {
        router: router.into(),
        subnet: "127.0.0.0/8".into(),
    }))
}

fn wireguard() -> Kind {
    Kind::Tunnel(Some("com.wireguard.macos".into()))
}

impl Fake {
    fn new(kind: Kind) -> Self {
        Self(Arc::new(Mutex::new(Net {
            kind,
            supported: true,
            break_look: false,
            slow: Duration::ZERO,
            changed: None,
            break_watch: Arc::default(),
        })))
    }

    fn set(&self, change: impl FnOnce(&mut Net)) {
        let mut net = self.0.lock().unwrap();
        change(&mut net);
        if let Some(changed) = &net.changed {
            changed.notify_one();
        }
    }
}

impl Source for Fake {
    fn supported(&self) -> bool {
        self.0.lock().unwrap().supported
    }

    fn host_name(&self) -> String {
        "Test\nMac".into()
    }

    fn look(&self) -> io::Result<Vec<Interface>> {
        let (kind, slow, broken) = {
            let mut net = self.0.lock().unwrap();
            let broken = std::mem::take(&mut net.break_look);
            (net.kind.clone(), net.slow, broken)
        };
        std::thread::sleep(slow);
        assert!(!broken, "the look broke");
        Ok(vec![Interface {
            name: "test0".into(),
            ip: Ipv4Addr::LOCALHOST,
            kind,
        }])
    }

    fn watch(&self, changed: Arc<Notify>) -> Pin<Box<dyn Future<Output = String> + Send>> {
        let mut net = self.0.lock().unwrap();
        net.changed = Some(changed);
        let broken = net.break_watch.clone();
        Box::pin(async move {
            broken.notified().await;
            panic!("the watcher broke")
        })
    }
}

struct Host {
    mobile: Mobile,
    net: Fake,
    events: Arc<Mutex<Vec<Event>>>,
    dir: Arc<TempDir>,
}

impl std::ops::Deref for Host {
    type Target = Mobile;
    fn deref(&self) -> &Mobile {
        &self.mobile
    }
}

fn host_in(dir: Arc<TempDir>, net: Fake, lasts: Duration) -> Host {
    let events = Arc::<Mutex<Vec<_>>>::default();
    let config = Config {
        dir: dir.path().join("data"),
        scheme: "chasm-test".into(),
        app_version: "1.2.3".into(),
    };
    let seen = events.clone();
    let emit = Box::new(move |e| seen.lock().unwrap().push(e));
    let mobile = Mobile::lasting(config, Arc::new(net.clone()), lasts, emit);
    mobile.start();
    Host {
        mobile,
        net,
        events,
        dir,
    }
}

fn host() -> Host {
    let dir = Arc::new(tempfile::tempdir().unwrap());
    host_in(dir, Fake::new(wireguard()), LASTS)
}

impl Host {
    fn data(&self) -> std::path::PathBuf {
        self.dir.path().join("data")
    }

    fn link(&self) -> Link {
        Link::parse("chasm-test", &self.pair().unwrap().link).unwrap()
    }

    fn on_disk(&self) -> Saved {
        Saved::load(&self.data()).unwrap()
    }

    fn at(&self) -> SocketAddr {
        (Ipv4Addr::LOCALHOST, self.status().port.unwrap()).into()
    }

    /// As when chasmd ends and another starts.
    fn restart(self) -> Self {
        assert!(self.stop(Duration::from_secs(5)));
        host_in(self.dir.clone(), self.net.clone(), self.shared.lasts)
    }

    async fn until(&self, what: &str, ready: impl Fn(&Status) -> bool) -> Status {
        let deadline = Instant::now() + SOON;
        loop {
            let status = self.status();
            if ready(&status) {
                return status;
            }
            assert!(Instant::now() < deadline, "no {what}: {status:#?}");
            sleep(Duration::from_millis(10)).await;
        }
    }

    async fn paired(&self) -> (Keypair, Phone) {
        let key = Keypair::generate();
        let mut phone = pairing(&key, &self.link());
        phone.connected().await;
        (key, phone)
    }

    /// Makes saving fail, until undone.
    fn break_disk(&self) -> impl FnOnce() + use<> {
        let file = self.data().join(SAVED);
        let aside = self.data().join("aside");
        fs::rename(&file, &aside).unwrap();
        fs::create_dir(&file).unwrap();
        move || {
            fs::remove_dir(&file).unwrap();
            fs::rename(&aside, &file).unwrap();
        }
    }
}

struct Phone {
    client: Client,
    events: UnboundedReceiver<Phoned>,
}

fn phone(key: &Keypair, link: &Link, code: Option<&str>) -> Phone {
    let (tx, events) = unbounded_channel();
    let config = PhoneConfig {
        private_key: key.private,
        host_key: link.host_key,
        endpoints: link.endpoints.clone(),
        app: "Someone else's app".into(),
        app_version: "9.9".into(),
        device: "Test\u{202e} phone".into(),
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

impl Phone {
    async fn until<T>(&mut self, what: &str, want: impl Fn(&Phoned) -> Option<T>) -> T {
        let mut seen = Vec::new();
        let found = timeout(SOON, async {
            loop {
                let e = self.events.recv().await.expect("the engine runs");
                if let Some(found) = want(&e) {
                    return found;
                }
                seen.push(e);
            }
        });
        match found.await {
            Ok(found) => found,
            Err(_) => panic!("no {what}, only {seen:#?}"),
        }
    }

    async fn connected(&mut self) -> chasm_mobile_protocol::opening::Welcome {
        self.until("connection", |e| match e {
            Phoned::Connected { welcome, .. } => Some(welcome.clone()),
            _ => None,
        })
        .await
    }

    async fn disconnected(&mut self) {
        self.until("disconnection", |e| {
            matches!(e, Phoned::Disconnected { .. }).then_some(())
        })
        .await;
    }

    async fn refused(&mut self) -> Reason {
        self.until("refusal", |e| match e {
            Phoned::Refused(r) => Some(r.reason),
            _ => None,
        })
        .await
    }

    /// Fails if the connection was lost since the last wait.
    fn stayed(&mut self) {
        while let Ok(e) = self.events.try_recv() {
            assert!(!matches!(e, Phoned::Disconnected { .. }), "{e:?}");
        }
    }
}

type Raw = (wire::Reader<TcpStream>, wire::Writer<TcpStream>);

/// A connection by hand, up to the end of the encryption's handshake.
async fn dial(at: SocketAddr, key: &Keypair, host_key: &wire::Key) -> Raw {
    let stream = TcpStream::connect(at).await.unwrap();
    wire::connect(stream, &key.private, host_key).await.unwrap()
}

fn hello(version: u16, code: Option<&str>) -> Hello {
    Hello {
        min: version,
        max: version,
        app: "By hand".into(),
        app_version: "1".into(),
        device: "Raw".into(),
        code: code.map(Into::into),
    }
}

async fn ask(at: SocketAddr, key: &Keypair, link: &Link, hello: &Hello) -> Result<Raw, Reason> {
    let (mut r, mut w) = dial(at, key, &link.host_key).await;
    w.send(hello).await.unwrap();
    match r.recv::<Reply>().await.unwrap() {
        Reply::Welcome(_) => Ok((r, w)),
        Reply::Refused(refused) => Err(refused.reason),
    }
}

fn free(at: SocketAddr) -> bool {
    std::net::TcpStream::connect(at).is_err() && TcpListener::bind(at).is_ok()
}

#[cfg(target_os = "linux")]
fn threads() -> usize {
    let tasks = fs::read_dir("/proc/self/task").unwrap();
    tasks
        .filter_map(|t| fs::read_to_string(t.unwrap().path().join("comm")).ok())
        .filter(|name| name.starts_with("mobile"))
        .count()
}

#[tokio::test]
async fn off_means_no_thread_port_or_file() {
    let h = host();
    let status = h.status();
    assert_eq!(status.access, Access::Off);
    assert_eq!(status.port, None);
    assert_eq!(status.problems, []);
    assert!(matches!(h.pair(), Err(Error::Off)));
    assert_eq!(h.pause(), Err(Error::Off));
    assert_eq!(h.trust(), Err(Error::Off));
    h.cancel().unwrap();
    assert!(!h.data().exists());
    assert_eq!(h.shared.lock().service, Service::None);
    #[cfg(target_os = "linux")]
    {
        assert_eq!(threads(), 0);
        h.turn_on().unwrap();
        assert!(threads() > 0, "the count works");
        h.turn_off().unwrap();
        let deadline = Instant::now() + SOON;
        while threads() > 0 {
            assert!(Instant::now() < deadline);
            sleep(Duration::from_millis(10)).await;
        }
    }
}

#[tokio::test]
async fn a_whole_life() {
    let h = host();
    h.turn_on().unwrap();
    let setup = |s: &Status| matches!(s.access, Access::SettingUp { .. });
    assert!(setup(&h.status()));
    let link = h.link();
    assert!((41_000..49_000).contains(&link.endpoints[0].port()));

    let (a, b) = (Keypair::generate(), Keypair::generate());
    let mut pa = pairing(&a, &link);
    let welcome = pa.connected().await;
    assert_eq!(welcome.host, "Test Mac");
    assert_eq!(welcome.app_version, "1.2.3");
    assert_eq!(welcome.endpoints, [link.endpoints[0].to_string()]);
    let status = h.status();
    assert_eq!(status.access, Access::On);
    assert_eq!(status.pairing_until_ms, None, "the code is spent");
    assert_eq!(status.devices[0].name, "Test phone");
    assert_eq!(status.devices[0].app, "Someone else's app");
    assert!(status.devices[0].connected);
    assert!(status.devices[0].last_connected_ms > 0);
    let paired = |h: &Host| {
        let events = h.events.lock().unwrap();
        let paired = events.iter().filter(|e| matches!(e, Event::Paired(_)));
        paired.count()
    };
    assert_eq!(paired(&h), 1);

    let mut pb = pairing(&b, &h.link());
    pb.connected().await;
    assert_eq!(paired(&h), 2);

    // Revoking one leaves the other alone.
    h.revoke(&hex(&a.public)).unwrap();
    pa.disconnected().await;
    assert_eq!(pa.refused().await, Reason::Revoked);
    pb.stayed();
    let status = h.status();
    assert_eq!(status.devices.len(), 1);
    assert!(status.devices[0].connected);
    assert_eq!(h.revoke(&hex(&a.public)), Err(Error::UnknownDevice));

    // A pause survives a restart, on the same port, and needs no new scan.
    h.pause().unwrap();
    pb.disconnected().await;
    assert_eq!(pb.refused().await, Reason::Paused);
    assert!(matches!(h.pair(), Err(Error::Paused)));
    let h = h.restart();
    assert_eq!(h.status().access, Access::Paused);
    pb.client.reconnect();
    assert_eq!(pb.refused().await, Reason::Paused);
    h.resume().unwrap();
    pb.client.reconnect();
    pb.connected().await;
    let h = h.restart();
    pb.disconnected().await;
    pb.connected().await;
    assert_eq!(h.at(), link.endpoints[0]);

    // Off closes the port at once and keeps the phone.
    h.turn_off().unwrap();
    assert!(free(link.endpoints[0]));
    pb.disconnected().await;
    let h = h.restart();
    assert_eq!(h.status().access, Access::Off);
    assert_eq!(h.shared.lock().service, Service::None);
    h.turn_on().unwrap();
    assert_eq!(h.status().access, Access::On);
    pb.client.reconnect();
    pb.connected().await;

    // A revoked phone can pair again with a new code.
    let mut pa = pairing(&a, &h.link());
    pa.connected().await;
    assert_eq!(h.status().devices.len(), 2);
    let shown = serde_json::to_string(&h.status()).unwrap();
    assert!(!shown.contains(&h.link().code));
}

#[tokio::test]
async fn a_code_pairs_one_phone_once() {
    let h = host();
    h.turn_on().unwrap();
    let old = h.link();
    let link = h.link();
    let (a, b) = (Keypair::generate(), Keypair::generate());
    assert_eq!(pairing(&a, &old).refused().await, Reason::BadCode);
    // A version that doesn't match leaves the code usable.
    let newer = hello(VERSION + 1, Some(&link.code));
    let refused = ask(h.at(), &a, &link, &newer).await;
    assert_eq!(refused.err(), Some(Reason::Incompatible));
    pairing(&a, &link).connected().await;
    assert_eq!(pairing(&b, &link).refused().await, Reason::BadCode);
    assert_eq!(phone(&b, &link, None).refused().await, Reason::NotPaired);
    // As after a lost reply: the phone still sends the code it used.
    pairing(&a, &link).connected().await;
    assert_eq!(h.status().devices.len(), 1);

    let link = h.link();
    h.cancel().unwrap();
    assert_eq!(pairing(&b, &link).refused().await, Reason::BadCode);
    assert_eq!(h.status().access, Access::On, "a phone is paired");
}

#[tokio::test]
async fn refusals_come_in_the_promised_order() {
    let h = host();
    h.turn_on().unwrap();
    let (a, _pa) = h.paired().await;
    let (b, _pb) = h.paired().await;
    let link = h.link();
    h.revoke(&hex(&a.public)).unwrap();
    h.pause().unwrap();
    let stranger = Keypair::generate();
    for (key, version, reason) in [
        (&a, VERSION + 1, Reason::Revoked),
        (&b, VERSION + 1, Reason::Incompatible),
        (&b, VERSION, Reason::Paused),
        (&stranger, VERSION, Reason::Paused),
    ] {
        let refused = ask(h.at(), key, &link, &hello(version, Some("wrong"))).await;
        assert_eq!(refused.err(), Some(reason));
    }
}

#[tokio::test]
async fn setup_ends_by_itself() {
    let dir = Arc::new(tempfile::tempdir().unwrap());
    let h = host_in(dir, Fake::new(wireguard()), Duration::from_secs(2));
    h.turn_on().unwrap();
    let at = h.link().endpoints[0];
    let status = h.until("end", |s| s.access == Access::Off).await;
    assert_eq!(status.pairing_until_ms, None);
    assert!(h.shared.ended(SOON));
    assert!(free(at));
    assert_eq!(h.on_disk().state, State::Off);

    // Also when chasmd isn't running at the time.
    h.turn_on().unwrap();
    assert!(h.stop(SOON));
    assert!(matches!(h.on_disk().state, State::SettingUp { .. }));
    sleep(Duration::from_millis(2100)).await;
    let h = h.restart();
    assert_eq!(h.status().access, Access::Off);
    assert_eq!(h.shared.lock().service, Service::None);
    assert_eq!(h.on_disk().state, State::Off);

    // A code that expires leaves paired phones connected.
    h.turn_on().unwrap();
    let (_, mut p) = h.paired().await;
    h.pair().unwrap();
    h.until("expiry", |s| s.pairing_until_ms.is_none()).await;
    assert_eq!(h.status().access, Access::On);
    p.stayed();
}

#[tokio::test]
async fn canceled_setup_turns_access_off() {
    let h = host();
    h.turn_on().unwrap();
    let link = h.link();
    h.cancel().unwrap();
    assert_eq!(h.status().access, Access::Off);
    assert!(free(link.endpoints[0]));

    // Also once every phone is revoked.
    h.turn_on().unwrap();
    let (a, _p) = h.paired().await;
    h.revoke(&hex(&a.public)).unwrap();
    assert_eq!(h.status().access, Access::On);
    h.pair().unwrap();
    h.cancel().unwrap();
    assert_eq!(h.status().access, Access::Off);
}

#[tokio::test]
async fn a_phone_that_cannot_be_saved_is_not_paired() {
    let h = host();
    h.turn_on().unwrap();
    let link = h.link();
    let repair = h.break_disk();
    let key = Keypair::generate();
    let mut p = pairing(&key, &link);
    assert_eq!(p.refused().await, Reason::Failed);
    let status = h.status();
    assert_eq!(status.devices, []);
    assert!(matches!(status.access, Access::SettingUp { .. }));
    assert!(
        !h.events
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, Event::Paired(_)))
    );
    repair();
    p.client.reconnect();
    p.connected().await;
    assert_eq!(h.on_disk().devices.len(), 1);
}

#[tokio::test]
async fn blocking_works_when_it_cannot_be_saved() {
    let unsaved = |s: &Status| {
        let mut problems = s.problems.iter();
        problems.any(|p| matches!(p, Problem::NotSaved { .. }))
    };
    let h = host();
    h.turn_on().unwrap();
    let (a, mut pa) = h.paired().await;
    let (_, mut pb) = h.paired().await;
    let repair = h.break_disk();
    let revoked = h.revoke(&hex(&a.public));
    assert!(matches!(revoked, Err(Error::NotSaved(_))), "{revoked:?}");
    pa.disconnected().await;
    assert_eq!(pa.refused().await, Reason::Revoked);
    assert!(unsaved(&h.status()));
    assert!(matches!(h.pause(), Err(Error::NotSaved(_))));
    pb.disconnected().await;
    assert_eq!(pb.refused().await, Reason::Paused);
    // Resuming gives access, so it doesn't happen unsaved.
    assert!(matches!(h.resume(), Err(Error::NotChanged(_))));
    assert_eq!(h.status().access, Access::Paused);

    // A failure must not bring back what the files still say.
    h.net.set(|n| n.break_look = true);
    let failing = |s: &Status| {
        let mut problems = s.problems.iter();
        problems.any(|p| matches!(p, Problem::Failed { .. }))
    };
    h.until("failure", failing).await;
    h.until("recovery", |s| {
        !failing(s) && s.addresses.iter().any(|a| a.used)
    })
    .await;
    pa.client.reconnect();
    assert_eq!(pa.refused().await, Reason::Revoked);
    assert!(unsaved(&h.status()));

    repair();
    h.net.set(|_| {});
    h.until("save", |s| !unsaved(s)).await;
    let saved = h.on_disk();
    assert_eq!(saved.state, State::Paused);
    assert_eq!(saved.devices.iter().filter(|d| d.revoked).count(), 1);
}

#[tokio::test]
async fn unusable_files_keep_access_off_and_unchanged() {
    let h = host();
    h.turn_on().unwrap();
    let (key, mut p) = h.paired().await;
    assert!(h.stop(SOON));
    let (key_file, saved_file) = (h.data().join(KEY), h.data().join(SAVED));
    let (good_key, good_saved) = (fs::read(&key_file).unwrap(), fs::read(&saved_file).unwrap());
    let newer = br#"{"version": 999}"#;
    for (file, content, revocable) in [
        (&key_file, None, true),
        (&key_file, Some(&b"nonsense"[..]), true),
        (&saved_file, Some(&b"{"[..]), false),
        (&saved_file, Some(&newer[..]), false),
    ] {
        fs::write(&key_file, &good_key).unwrap();
        fs::write(&saved_file, &good_saved).unwrap();
        match content {
            Some(c) => fs::write(file, c).unwrap(),
            None => fs::remove_file(file).unwrap(),
        }
        let h = host_in(h.dir.clone(), h.net.clone(), LASTS);
        let status = h.status();
        assert_eq!(status.access, Access::Off);
        assert_eq!(status.problems.len(), 1, "{status:?}");
        assert!(matches!(h.turn_on(), Err(Error::Problem(_))));
        assert!(h.pair().is_err());
        assert_eq!(h.shared.lock().service, Service::None);
        assert_eq!(fs::read(file).ok().as_deref(), content);
        assert_eq!(h.revoke(&hex(&key.public)).is_ok(), revocable);
    }

    // Turning access on reads repaired files.
    fs::write(&saved_file, "{").unwrap();
    let h = host_in(h.dir.clone(), h.net.clone(), LASTS);
    fs::write(&saved_file, &good_saved).unwrap();
    h.turn_on().unwrap();
    assert_eq!(h.status().problems, []);
    p.client.reconnect();
    p.connected().await;
}

#[tokio::test]
async fn a_panic_restarts_the_service() {
    let h = host();
    h.turn_on().unwrap();
    let (_, mut p) = h.paired().await;
    let at = h.at();
    for watcher in [false, true] {
        if watcher {
            h.net.set(|n| n.break_watch.notify_one());
        } else {
            h.net.set(|n| n.break_look = true);
        }
        p.disconnected().await;
        let status = h.until("report", |s| !s.problems.is_empty()).await;
        let [Problem::Failed { why }] = &status.problems[..] else {
            panic!("{status:?}");
        };
        assert!(why.contains("broke"), "{why}");
        assert_eq!(status.access, Access::On);
        p.connected().await;
        assert_eq!(h.status().problems, []);
        assert_eq!(h.at(), at);
    }
}

#[tokio::test]
async fn a_failing_service_can_be_turned_off() {
    let h = host();
    h.turn_on().unwrap();
    h.link();
    h.net.set(|n| n.break_look = true);
    h.until("failure", |s| !s.problems.is_empty()).await;
    h.turn_off().unwrap();
    assert_eq!(h.status().access, Access::Off);
    assert_eq!(h.status().problems, []);
}

#[tokio::test]
async fn a_taken_port_is_kept_once_a_phone_knows_it() {
    let h = host();
    h.turn_on().unwrap();
    let first = h.link().endpoints[0];
    h.turn_off().unwrap();

    // Nobody knows the port yet, so another will do.
    let other = TcpListener::bind(first).unwrap();
    h.turn_on().unwrap();
    let (_, mut p) = h.paired().await;
    let at = h.at();
    assert_ne!(at, first);
    drop(other);
    h.turn_off().unwrap();
    p.disconnected().await;

    // One on every address, which macOS allows beside ours.
    let other = TcpListener::bind(("0.0.0.0", at.port())).unwrap();
    h.turn_on().unwrap();
    let taken = Problem::PortTaken { port: at.port() };
    let status = h.until("report", |s| s.problems.contains(&taken)).await;
    assert_eq!(status.addresses[0].why, Why::PortTaken);
    assert!(!status.addresses[0].used);
    assert_eq!(status.port, Some(at.port()));
    assert!(matches!(h.pair(), Err(Error::NoAddress)));
    drop(other);
    h.until("listener", |s| s.addresses.iter().any(|a| a.used))
        .await;
    p.client.reconnect();
    p.connected().await;
    assert_eq!(h.at(), at);
}

#[tokio::test]
async fn a_network_must_be_trusted() {
    let dir = Arc::new(tempfile::tempdir().unwrap());
    let h = host_in(dir, Fake::new(wifi("home")), LASTS);
    h.turn_on().unwrap();
    assert!(matches!(h.pair(), Err(Error::NoAddress)));
    let status = h.status();
    assert_eq!(status.problems, [Problem::NoAddress]);
    assert!(matches!(
        status.addresses[0].why,
        Why::UntrustedNetwork { .. }
    ));
    h.trust().unwrap();
    assert!(h.status().addresses[0].used);
    let (_, mut p) = h.paired().await;
    let at = h.at();

    // Somewhere else with the same addresses.
    h.net.set(|n| n.kind = wifi("cafe"));
    p.disconnected().await;
    h.until("distrust", |s| !s.addresses[0].used).await;
    h.net.set(|n| n.kind = wifi("home"));
    h.until("trust", |s| s.addresses[0].used).await;
    p.client.reconnect();
    p.connected().await;

    // A router that can't be found yet changes nothing at first.
    h.net.set(|n| n.kind = Kind::Lan(None));
    let status = h
        .until("doubt", |s| {
            matches!(s.addresses[0].why, Why::RecognizingNetwork { .. })
        })
        .await;
    assert!(status.addresses[0].used);
    p.stayed();

    h.forget().unwrap();
    assert!(!h.status().addresses[0].used);
    p.disconnected().await;
    let deadline = Instant::now() + SOON;
    while !free(at) {
        assert!(Instant::now() < deadline);
        sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(h.on_disk().trusted, []);
    assert_eq!(h.trust(), Err(Error::NoNetwork));
}

#[tokio::test]
async fn a_network_can_lose_trust_during_a_handshake() {
    for leave in [false, true] {
        let dir = Arc::new(tempfile::tempdir().unwrap());
        let h = host_in(dir, Fake::new(wifi("home")), LASTS);
        h.turn_on().unwrap();
        h.trust().unwrap();
        let link = h.link();
        let key = Keypair::generate();
        let (mut r, mut w) = dial(h.at(), &key, &link.host_key).await;
        if leave {
            h.net.set(|n| n.kind = wifi("cafe"));
            h.until("distrust", |s| !s.addresses[0].used).await;
        } else {
            h.forget().unwrap();
        }
        let _ = w.send(&hello(VERSION, Some(&link.code))).await;
        assert!(r.recv::<Reply>().await.is_err());
        assert_eq!(h.status().devices, []);
    }
}

/// The check at admission alone, for a connection that nothing ended.
#[tokio::test]
async fn admission_checks_everything_again() {
    let h = host();
    h.turn_on().unwrap();
    let link = h.link();
    let key = Keypair::generate();
    let hello = hello(VERSION, Some(&link.code));
    let (here, elsewhere) = (Ipv4Addr::LOCALHOST, Ipv4Addr::new(192, 0, 2, 1));
    let track = |local| h.shared.track(here.into(), local).unwrap();

    let wrong = track(elsewhere);
    assert!(h.shared.admit(wrong.id, key.public, &hello).is_none());
    let cut = track(here);
    h.shared.lock().cut(|_, _| true);
    assert!(h.shared.admit(cut.id, key.public, &hello).is_none());
    let early = track(here);
    h.turn_off().unwrap();
    assert!(h.shared.admit(early.id, key.public, &hello).is_none());
    assert_eq!(h.status().devices, []);
}

#[tokio::test]
async fn silent_strangers_are_limited_and_dropped() {
    let h = host();
    h.turn_on().unwrap();
    let link = h.link();
    let began = Instant::now();
    let mut strangers = Vec::new();
    for _ in 0..UNPROVEN_EACH {
        strangers.push(TcpStream::connect(h.at()).await.unwrap());
    }
    let mut extra = TcpStream::connect(h.at()).await.unwrap();
    let closed = timeout(Duration::from_secs(5), extra.read_u8()).await;
    assert!(closed.expect("closed at once").is_err());
    for mut s in strangers {
        assert!(timeout(SOON, s.read_u8()).await.unwrap().is_err());
    }
    let took = began.elapsed();
    assert!(took >= Duration::from_secs(9), "{took:?}");
    pairing(&Keypair::generate(), &link).connected().await;
}

#[tokio::test]
async fn a_silent_phone_is_dropped() {
    let h = host();
    h.turn_on().unwrap();
    let link = h.link();
    let key = Keypair::generate();
    let first = hello(VERSION, Some(&link.code));
    let (mut r, mut w) = ask(h.at(), &key, &link, &first).await.ok().unwrap();
    w.send(&ClientMsg::Ping { n: 7 }).await.unwrap();
    assert_eq!(r.recv::<HostMsg>().await.unwrap(), HostMsg::Pong { n: 7 });
    let began = Instant::now();
    assert!(h.status().devices[0].connected);
    let ended = timeout(SILENCE * 2, r.recv::<HostMsg>()).await;
    assert!(ended.unwrap().is_err());
    assert!(began.elapsed() >= SILENCE - Duration::from_secs(1));
    h.until("disconnection", |s| !s.devices[0].connected).await;
}

#[tokio::test]
async fn stopping_does_not_wait_for_a_slow_look() {
    let h = host();
    h.turn_on().unwrap();
    let at = h.link().endpoints[0];
    h.net.set(|n| n.slow = Duration::from_secs(8));
    sleep(Duration::from_secs(1)).await;
    let began = Instant::now();
    assert!(h.stop(Duration::from_secs(5)));
    assert!(began.elapsed() < Duration::from_secs(4));
    assert!(free(at));
    assert_eq!(h.turn_on(), Err(Error::Stopped));
}

#[tokio::test]
async fn an_unsupported_system_says_so() {
    let net = Fake::new(wireguard());
    net.set(|n| n.supported = false);
    let h = host_in(Arc::new(tempfile::tempdir().unwrap()), net, LASTS);
    assert_eq!(h.turn_on(), Err(Error::Unsupported));
    assert_eq!(h.status().problems, []);
    assert!(!h.data().exists());

    // As with files copied from a Mac.
    let mut saved = Saved::default();
    saved.state = State::On;
    saved.save(&h.data()).unwrap();
    let h = h.restart();
    assert_eq!(h.status().access, Access::Off);
    assert_eq!(h.status().problems, [Problem::Unsupported]);
    assert_eq!(h.shared.lock().service, Service::None);
    h.turn_off().unwrap();
    assert_eq!(h.status().problems, []);
}

#[test]
fn files_are_only_for_the_user() {
    let h = host();
    h.turn_on().unwrap();
    #[cfg(unix)]
    for file in [KEY, SAVED] {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&h.data().join(file)), 0o600);
        assert_eq!(mode(&h.data()), 0o700);
    }
}
