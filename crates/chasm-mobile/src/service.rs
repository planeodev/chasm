//! The thread that serves phones while access is on.
//!
//! tokio catches a panic in a spawned task and carries on, so the tasks the
//! service can't do without are watched. When one ends, whatever the reason,
//! everything stops and starts again from the files.

use std::any::Any;
use std::collections::HashMap;
use std::future::poll_fn;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::num::NonZeroU16;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chasm_core::spawn;
use chasm_mobile_protocol::message::{ClientMsg, HostMsg, SILENCE, VERSION};
use chasm_mobile_protocol::opening::{Reason, Refused, Reply, Welcome};
use chasm_mobile_protocol::wire::{self, Incoming};
use tokio::net::{TcpListener, TcpStream};
use tokio::runtime;
use tokio::sync::Notify;
use tokio::task::{AbortHandle, JoinError, JoinSet};
use tokio::time::{sleep, sleep_until, timeout};

use crate::network::{Judge, Pace};
use crate::state::{Over, Service, Shared, Tracked, taken};
use crate::status::Why;

/// How long a connection has to say hello.
const HELLO: Duration = Duration::from_secs(10);
const WRITE: Duration = Duration::from_secs(10);
/// How long a look at the network may take.
const LOOK: Duration = Duration::from_secs(30);
/// Changes come in bursts.
const BURST: Duration = Duration::from_millis(500);
/// The longest between checks of the clock while something is to expire.
/// Timers stand still while the computer sleeps.
const CLOCK: Duration = Duration::from_secs(5);
/// A service that ran this long starts again without a growing delay.
const STEADY: Duration = Duration::from_secs(60);
/// Clear of the ports that macOS gives to outgoing connections and those of
/// `chasm-url-router`.
const PORTS: std::ops::Range<u16> = 41_000..49_000;
const PORT_TRIES: u16 = 100;
const ACCEPT_FAILURES: u32 = 20;

/// Why the service stopped when nobody asked it to.
type Failure = String;

pub(crate) fn run(shared: &Arc<Shared>) {
    struct Gone<'a>(&'a Shared);
    impl Drop for Gone<'_> {
        fn drop(&mut self) {
            self.0.gone();
        }
    }
    let _gone = Gone(shared);
    let mut failures = 0;
    loop {
        let began = Instant::now();
        let ended = catch_unwind(AssertUnwindSafe(|| attempt(shared)));
        let failure = match ended {
            Ok(Ok(Over)) => return,
            Ok(Err(failure)) => failure,
            Err(panic) => panicked(panic.as_ref()),
        };
        if began.elapsed() >= STEADY {
            failures = 0;
        }
        let backoff = Duration::from_secs(1 << failures.min(5));
        failures += 1;
        shared.failed(&failure);
        if !rest(shared, backoff) || !shared.reload() {
            return;
        }
    }
}

fn panicked(panic: &(dyn Any + Send)) -> Failure {
    let text = panic
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| panic.downcast_ref::<String>().map(String::as_str));
    format!("panicked: {}", text.unwrap_or("no message"))
}

/// Waits before starting again. False if the service must end instead.
fn rest(shared: &Shared, wait: Duration) -> bool {
    let until = Instant::now() + wait;
    loop {
        if shared.expire().is_err() {
            return false;
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return true;
        }
        shared.wait(left.min(Duration::from_secs(1)), |i| {
            i.service != Service::Running
        });
    }
}

fn attempt(shared: &Arc<Shared>) -> Result<Over, Failure> {
    let runtime = runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(2)
        .thread_name("mobile-look")
        .build()
        .map_err(|e| format!("can't start: {e}"))?;
    let ended = catch_unwind(AssertUnwindSafe(|| runtime.block_on(serve(shared))));
    // Closes every listener and connection, also without waiting for a look
    // that hangs.
    runtime.shutdown_timeout(Duration::from_secs(1));
    ended.unwrap_or_else(|panic| Err(panicked(panic.as_ref())))
}

fn failure(what: &str, ended: Result<Failure, JoinError>) -> Failure {
    match ended {
        Ok(why) => format!("{what}: {why}"),
        Err(e) if e.is_panic() => format!("{what} {}", panicked(e.into_panic().as_ref())),
        Err(e) => format!("{what}: {e}"),
    }
}

async fn serve(shared: &Arc<Shared>) -> Result<Over, Failure> {
    let changed = Arc::new(Notify::new());
    let mut essential = JoinSet::new();
    essential.spawn(shared.source.watch(changed.clone()));
    essential.spawn(follow(shared.clone(), changed));
    loop {
        let Ok(next) = shared.expire() else {
            return Ok(Over);
        };
        tokio::select! {
            biased;
            () = shared.wake.notified() => {}
            Some(ended) = essential.join_next() => return Err(failure("the network follower", ended)),
            () = sleep(next.unwrap_or(CLOCK).min(CLOCK)), if next.is_some() => {}
        }
    }
}

async fn blocking<T: Send + 'static>(
    shared: &Arc<Shared>,
    run: impl FnOnce(&Shared) -> T + Send + 'static,
) -> Result<T, Failure> {
    let shared = shared.clone();
    match timeout(LOOK, tokio::task::spawn_blocking(move || run(&shared))).await {
        Ok(Ok(found)) => Ok(found),
        Ok(Err(e)) if e.is_panic() => Err(panicked(e.into_panic().as_ref())),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err("looking at the network takes too long".into()),
    }
}

/// Keeps one listener on each address phones may use, as addresses and
/// trust come and go.
async fn follow(shared: Arc<Shared>, changed: Arc<Notify>) -> Failure {
    match blocking(&shared, |s| s.source.host_name()).await {
        Ok(name) => shared.set_host(&name),
        Err(why) => return why,
    }
    let mut judge = Judge::default();
    let mut pace = Pace::new(tokio::time::Instant::now());
    let mut open: HashMap<Ipv4Addr, AbortHandle> = HashMap::new();
    let mut accepting = JoinSet::new();
    loop {
        let asked = shared.lock().asked;
        let found = match blocking(&shared, |s| s.source.look()).await {
            Ok(Ok(found)) => found,
            Ok(Err(e)) => return format!("can't look at the network: {e}"),
            Err(why) => return why,
        };
        let mut fresh = HashMap::new();
        let mut troubles = HashMap::new();
        for ip in shared.wanted(&mut judge, &found) {
            if open.contains_key(&ip) || fresh.contains_key(&ip) {
                continue;
            }
            match listen(&shared, ip, open.is_empty() && fresh.is_empty()).await {
                Ok(listener) => drop(fresh.insert(ip, listener)),
                Err(why) => drop(troubles.insert(ip, why)),
            }
        }
        let judged = shared.looked(asked, &mut judge, &found, &troubles, |ip| {
            open.contains_key(&ip) || fresh.contains_key(&ip)
        });
        let used = |ip: &Ipv4Addr| judged.iter().any(|j| j.ip == *ip && j.why.usable());
        open.retain(|ip, task| {
            let keep = used(ip);
            if !keep {
                shared.log(format!("stopped listening for phones on {ip}"));
                task.abort();
            }
            keep
        });
        for (ip, listener) in fresh {
            if used(&ip) {
                shared.log(format!("listening for phones on {ip}"));
                open.insert(ip, accepting.spawn(accept(shared.clone(), listener, ip)));
            }
        }
        shared.flush();
        let now = tokio::time::Instant::now();
        let next = now + pace.next(&judged, &judge, !troubles.is_empty(), now);
        loop {
            tokio::select! {
                () = changed.notified() => {
                    sleep(BURST).await;
                    // The rest of the burst is covered by the same look.
                    let _ = timeout(Duration::ZERO, changed.notified()).await;
                    pace.changed(tokio::time::Instant::now());
                }
                () = shared.look.notified() => {}
                () = sleep_until(next) => {}
                Some(ended) = accepting.join_next() => match ended {
                    Err(e) if e.is_cancelled() => continue,
                    ended => return failure("a listener", ended),
                },
            }
            break;
        }
    }
}

/// Opens a listener on the saved port. Chooses one if there is none, or if
/// it is taken while no phone knows it and `alone`, with no listener open.
async fn listen(shared: &Shared, ip: Ipv4Addr, alone: bool) -> Result<TcpListener, Why> {
    let (port, relied_on) = shared.port();
    if let Some(port) = port {
        match bind(ip, port).await {
            Err(Why::PortTaken) if alone && !relied_on => {}
            result => return result,
        }
    }
    // Installations start at different ports, so that two channels or users
    // rarely meet.
    let start = shared.key().map_or(0, |k| {
        u16::from_be_bytes([k.public[0], k.public[1]]) % (PORTS.end - PORTS.start)
    });
    for port in PORTS.cycle_from(start).take(usize::from(PORT_TRIES)) {
        if answers(Ipv4Addr::LOCALHOST, port).await {
            continue;
        }
        match bind(ip, port).await {
            Err(Why::PortTaken) => {}
            Err(why) => return Err(why),
            Ok(listener) => {
                let port = NonZeroU16::new(port).expect("the range starts above 0");
                return match shared.save_port(port) {
                    Ok(()) => Ok(listener),
                    Err(e) => Err(Why::CannotListen { why: e.to_string() }),
                };
            }
        }
    }
    Err(Why::PortTaken)
}

trait CycleFrom {
    fn cycle_from(&self, start: u16) -> impl Iterator<Item = u16>;
}

impl CycleFrom for std::ops::Range<u16> {
    fn cycle_from(&self, start: u16) -> impl Iterator<Item = u16> {
        let first = self.start;
        let len = self.end - first;
        (0..len).map(move |n| first + (start + n) % len)
    }
}

/// Whether some program accepts connections there.
async fn answers(ip: Ipv4Addr, port: u16) -> bool {
    let dial = TcpStream::connect((ip, port));
    matches!(timeout(BURST, dial).await, Ok(Ok(_)))
}

async fn bind(ip: Ipv4Addr, port: u16) -> Result<TcpListener, Why> {
    // macOS lets a program listen on one address beside another that listens
    // on all of them.
    if answers(ip, port).await {
        return Err(Why::PortTaken);
    }
    let open = || {
        let listener = std::net::TcpListener::bind((ip, port))?;
        listener.set_nonblocking(true)?;
        Ok(listener)
    };
    // A shim that inherited the listener would keep the port.
    let listener: io::Result<_> = spawn::between(open);
    listener.and_then(TcpListener::from_std).map_err(|e| {
        if taken(&e) {
            Why::PortTaken
        } else {
            Why::CannotListen { why: e.to_string() }
        }
    })
}

async fn accept(shared: Arc<Shared>, listener: TcpListener, local: Ipv4Addr) -> Failure {
    let mut failures = 0;
    loop {
        // A child that inherited a connection would keep it open after we
        // close it.
        let accepted = poll_fn(|cx| spawn::between(|| listener.poll_accept(cx))).await;
        match accepted {
            Ok((stream, peer)) => {
                failures = 0;
                let Some(tracked) = shared.track(peer.ip(), local) else {
                    continue;
                };
                let id = tracked.id;
                let task = tokio::spawn(connection(tracked, stream, peer));
                shared.set_task(id, task.abort_handle());
            }
            Err(e) => {
                failures += 1;
                if failures == ACCEPT_FAILURES {
                    return e.to_string();
                }
                sleep(Duration::from_millis(200)).await;
            }
        }
    }
}

async fn connection(tracked: Tracked, stream: TcpStream, peer: SocketAddr) {
    let shared = &tracked.shared;
    let Some(key) = shared.key() else {
        return;
    };
    let accepted = timeout(HELLO, async {
        stream.set_nodelay(true)?;
        wire::accept(stream, &key.private).await
    });
    let Incoming {
        phone_key,
        hello,
        reader,
        mut writer,
    } = match accepted.await {
        Ok(Ok(incoming)) => incoming,
        // A phone that dialed several addresses drops all but one.
        Ok(Err(e)) if e.kind() == io::ErrorKind::UnexpectedEof => return,
        Ok(Err(e)) => return shared.log(format!("{peer} isn't a phone: {e}")),
        Err(_) => return shared.log(format!("{peer} said nothing")),
    };
    match shared.admit(tracked.id, phone_key, &hello) {
        None => {}
        Some(Err(reason)) => {
            // A paused phone asks every few seconds.
            if reason != Reason::Paused {
                shared.log(format!("refused a phone at {peer}: {reason:?}"));
            }
            let refused = Reply::Refused(Refused {
                reason,
                min: VERSION,
                max: VERSION,
                app_version: shared.app_version.clone(),
            });
            let _ = timeout(WRITE, writer.send(&refused)).await;
        }
        Some(Ok(welcome)) => {
            shared.log(format!("a phone connected from {peer}"));
            let why = talk(reader, writer, welcome).await;
            shared.log(format!("the phone at {peer} disconnected: {why}"));
        }
    }
}

/// Answers a phone until the connection ends, and says why it did.
async fn talk(
    mut reader: wire::Reader<TcpStream>,
    mut writer: wire::Writer<TcpStream>,
    welcome: Welcome,
) -> String {
    let mut reply = timeout(WRITE, writer.send(&Reply::Welcome(welcome))).await;
    loop {
        match reply {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return format!("can't send: {e}"),
            Err(_) => return "it stopped reading".into(),
        }
        let message = loop {
            let received = reader.received();
            match timeout(SILENCE, reader.recv()).await {
                Ok(message) => break message,
                // A large message can take longer to arrive.
                Err(_) if reader.received() != received => {}
                Err(_) => return "it went silent".into(),
            }
        };
        reply = match message {
            Ok(ClientMsg::Ping { n }) => timeout(WRITE, writer.send(&HostMsg::Pong { n })).await,
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return "it left".into(),
            Err(e) => return e.to_string(),
        };
    }
}
