//! The phone's connection engine: dials every known address, keeps one
//! connection, notices when it is dead and dials again.
//!
//! It never sends an action again; see the
//! [crate documentation](crate#lost-replies).

use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::net::TcpStream;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::task::JoinSet;
use tokio::time::{
    Instant, MissedTickBehavior, interval_at, sleep, sleep_until, timeout, timeout_at,
};

use crate::message::{ClientMsg, HEARTBEAT, HostMsg, MISSES, VERSION};
use crate::opening::{Hello, Reason, Refused, Reply, Welcome};
use crate::wire::{self, Key};

/// Between starting one address and the next.
const STAGGER: Duration = Duration::from_millis(250);
/// When every address is tried again beside the attempts still waiting: a
/// tunnel can swallow the first connection after a wake.
const SECOND_TRY: Duration = Duration::from_secs(2);
const DIAL_TIMEOUT: Duration = Duration::from_secs(8);
const REPLY_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a connection has to answer when it may have died.
const PROBE: Duration = Duration::from_secs(2);
/// An absence after which the connection is replaced without asking.
const LONG_ABSENCE: Duration = Duration::from_secs(10);
const PAUSED_RETRY: Duration = Duration::from_secs(5);
/// The longest device name sent, in characters.
const MAX_NAME: usize = 64;

#[derive(Clone)]
pub struct Config {
    pub private_key: Key,
    pub host_key: Key,
    pub endpoints: Vec<SocketAddr>,
    /// The phone app's name and version.
    pub app: String,
    pub app_version: String,
    /// The phone's name.
    pub device: String,
    /// The pairing code, if no welcome has arrived yet.
    pub code: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Starting to connect. Not repeated for each retry, so
    /// [`Unreachable`](Self::Unreachable) and a pause stay the state to show
    /// until something changes.
    Connecting,
    /// The pairing code, if any, is used up.
    Connected {
        endpoint: SocketAddr,
        took: Duration,
        welcome: Welcome,
    },
    /// The computer's addresses changed. Save them for the next launch.
    Endpoints(Vec<SocketAddr>),
    /// The connection ended. Another is tried at once or shortly.
    Disconnected { why: String },
    /// No address led to the computer. Tried again with growing pauses.
    Unreachable { trouble: Trouble, detail: String },
    /// After [`Reason::Paused`] the engine keeps checking. After any other
    /// reason it waits for [`Client::returned`] or [`Client::reconnect`].
    Refused(Refused),
    /// A line for the connection log.
    Log(String),
}

/// Why no address worked: the most telling of what happened to each, so
/// later ones here win.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Trouble {
    /// The phone has no network.
    Offline,
    /// Nothing came back from any address: the computer is off or away, or
    /// something on it or the network blocks connections.
    TimedOut,
    /// "No route to host": on iOS, at once and every time, a missing Local
    /// Network permission.
    NoRoute,
    /// A device is there, but nothing listens on the port.
    NotListening,
    /// Something answered and closed the connection without proving to be
    /// the paired computer.
    HungUp,
    /// Connected, but no answer: most likely a firewall on the computer
    /// waiting for someone to allow Chasm.
    NoReply,
}

enum Command {
    /// The app came back after this long. `left` is the connection that was
    /// open when it went away.
    Returned {
        away: Duration,
        left: u64,
    },
    Network(String),
    Reconnect,
    Stop,
}

/// The app's hold on a running engine, which stops when this is dropped.
pub struct Client {
    commands: UnboundedSender<Command>,
    open: Arc<AtomicU64>,
    left: AtomicU64,
}

impl Client {
    /// The client, and its engine for the caller to spawn on a tokio
    /// runtime. `emit` must not block.
    pub fn new(
        config: Config,
        emit: impl Fn(Event) + Send + Sync + 'static,
    ) -> (Self, impl Future<Output = ()> + Send + 'static) {
        let (commands, receiver) = unbounded_channel();
        let open = Arc::new(AtomicU64::new(NONE));
        let engine = Engine {
            config,
            commands: receiver,
            emit: Box::new(emit),
            network: None,
            last_good: HashMap::new(),
            failures: 0,
            opened: NONE,
            open: open.clone(),
        };
        let client = Self {
            commands,
            open,
            left: AtomicU64::new(NONE),
        };
        (client, engine.run())
    }

    fn send(&self, command: Command) {
        // Fails only once the engine has stopped.
        let _ = self.commands.send(command);
    }

    /// The app went to the background. Not for Control Center or the app
    /// switcher.
    ///
    /// Notes the open connection here rather than in the engine, which the
    /// system may suspend before it gets to run.
    pub fn left(&self) {
        self.left
            .store(self.open.load(Ordering::SeqCst), Ordering::SeqCst);
    }

    /// The app is back, this long after the last [`left`](Self::left) by the
    /// wall clock: the monotonic one stops while an iPhone sleeps.
    ///
    /// After a long absence, replaces the connection that was open then. Any
    /// other is only tested, since the system can run the app, and so let it
    /// reconnect, before reporting that it is back.
    pub fn returned(&self, away: Duration) {
        let left = self.left.swap(NONE, Ordering::SeqCst);
        self.send(Command::Returned { away, left });
    }

    /// The phone's network, by a name that changes only when it does. May be
    /// repeated.
    pub fn network(&self, name: impl Into<String>) {
        self.send(Command::Network(name.into()));
    }

    /// Someone asked to connect again.
    pub fn reconnect(&self) {
        self.send(Command::Reconnect);
    }

    pub fn stop(&self) {
        self.send(Command::Stop);
    }
}

/// The number of no connection; the first is 1.
const NONE: u64 = 0;

struct Engine {
    config: Config,
    commands: UnboundedReceiver<Command>,
    emit: Box<dyn Fn(Event) + Send + Sync>,
    network: Option<String>,
    /// The address that last worked on each network.
    last_good: HashMap<Option<String>, SocketAddr>,
    failures: u32,
    /// The number of the last connection opened.
    opened: u64,
    /// The number of the open connection, shared with [`Client`].
    open: Arc<AtomicU64>,
}

enum End {
    Stopped,
    Lost(String),
    Unreachable { trouble: Trouble, detail: String },
    Refused(Refused),
}

enum Wake {
    Stopped,
    /// Something changed that makes trying now worthwhile.
    Now,
    Elapsed,
}

type Reader = wire::Reader<TcpStream>;
type Writer = wire::Writer<TcpStream>;

struct Connection {
    endpoint: SocketAddr,
    reader: Reader,
    writer: Writer,
    welcome: Welcome,
    took: Duration,
    /// The app returned while this was being opened, so it may have died
    /// during the absence.
    suspect: bool,
}

impl Engine {
    fn log(&self, line: String) {
        (self.emit)(Event::Log(line));
    }

    async fn run(mut self) {
        let mut announce = true;
        loop {
            if announce {
                (self.emit)(Event::Connecting);
            }
            let end = match self.open().await {
                Ok(connection) => self.hold(connection).await,
                Err(end) => end,
            };
            announce = matches!(end, End::Lost(_));
            let wait = match end {
                End::Stopped => return,
                End::Lost(why) => {
                    (self.emit)(Event::Disconnected { why });
                    Some(self.backoff())
                }
                End::Unreachable { trouble, detail } => {
                    (self.emit)(Event::Unreachable { trouble, detail });
                    Some(self.backoff())
                }
                End::Refused(refused) => {
                    self.failures = 0;
                    // The computer can resume without telling anyone.
                    let wait = (refused.reason == Reason::Paused).then_some(PAUSED_RETRY);
                    (self.emit)(Event::Refused(refused));
                    wait
                }
            };
            match self.rest(wait).await {
                Wake::Stopped => return,
                Wake::Now => {
                    self.failures = 0;
                    announce = true;
                }
                Wake::Elapsed => {}
            }
        }
    }

    fn backoff(&mut self) -> Duration {
        let wait = match self.failures {
            0 => Duration::ZERO,
            n => Duration::from_secs(1 << (n - 1).min(4)),
        };
        self.failures += 1;
        wait
    }

    /// Waits before the next attempt, or without `wait` until asked.
    async fn rest(&mut self, wait: Option<Duration>) -> Wake {
        let mut elapsed = pin!(async {
            match wait {
                Some(wait) => sleep(wait).await,
                None => std::future::pending().await,
            }
        });
        loop {
            tokio::select! {
                biased;
                command = self.commands.recv() => match command {
                    None | Some(Command::Stop) => return Wake::Stopped,
                    Some(Command::Returned { .. } | Command::Reconnect) => return Wake::Now,
                    // Another network doesn't change a refusal.
                    Some(Command::Network(to)) => if self.moved(to) && wait.is_some() {
                        return Wake::Now;
                    }
                },
                () = &mut elapsed => return Wake::Elapsed,
            }
        }
    }

    /// Takes in a network report. False if it is the same network, also when
    /// it is the first report: the engine was on it all along.
    fn moved(&mut self, to: String) -> bool {
        if self.network.as_ref() == Some(&to) {
            return false;
        }
        let from = self.network.replace(to.clone());
        if from.is_none() {
            if let Some(good) = self.last_good.remove(&None) {
                self.last_good.insert(Some(to), good);
            }
            return false;
        }
        self.log(format!("network is now {to}"));
        true
    }

    /// Dials until a connection is welcomed or every address failed. Only a
    /// change of network starts over: sockets of the old one are dead.
    async fn open(&mut self) -> Result<Connection, End> {
        loop {
            let mut order = self.config.endpoints.clone();
            if let Some(good) = self.last_good.get(&self.network) {
                order.sort_by_key(|e| e != good);
            }
            let (log, mut lines) = unbounded_channel();
            let mut attempt = pin!(attempt(self.config.clone(), order, log));
            let mut suspect = false;
            loop {
                tokio::select! {
                    biased;
                    command = self.commands.recv() => match command {
                        None | Some(Command::Stop) => return Err(End::Stopped),
                        Some(Command::Network(to)) => if self.moved(to) {
                            self.failures = 0;
                            break;
                        }
                        Some(Command::Returned { .. }) => suspect = true,
                        Some(Command::Reconnect) => {}
                    },
                    Some(line) = lines.recv() => self.log(line),
                    result = &mut attempt => {
                        while let Ok(line) = lines.try_recv() {
                            self.log(line);
                        }
                        return result.map(|c| Connection { suspect, ..c });
                    }
                }
            }
        }
    }

    async fn hold(&mut self, connection: Connection) -> End {
        self.config.code = None;
        self.last_good
            .insert(self.network.clone(), connection.endpoint);
        let endpoints: Vec<SocketAddr> = connection
            .welcome
            .endpoints
            .iter()
            .filter_map(|e| e.parse().ok())
            .collect();
        if !endpoints.is_empty() && endpoints != self.config.endpoints {
            self.config.endpoints.clone_from(&endpoints);
            (self.emit)(Event::Endpoints(endpoints));
        }
        self.opened += 1;
        self.open.store(self.opened, Ordering::SeqCst);
        (self.emit)(Event::Connected {
            endpoint: connection.endpoint,
            took: connection.took,
            welcome: connection.welcome,
        });
        let end = self
            .talk(connection.reader, connection.writer, connection.suspect)
            .await;
        self.open.store(NONE, Ordering::SeqCst);
        end
    }

    async fn talk(&mut self, mut reader: Reader, mut writer: Writer, suspect: bool) -> End {
        let mut beat = interval_at(Instant::now() + HEARTBEAT, HEARTBEAT);
        // A suspended app wakes to one overdue beat, not to all it missed.
        beat.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let (mut heard, mut misses, mut n) = (reader.received(), 0, 0);
        // Only the reply to its own ping settles a probe: messages buffered
        // before the phone slept arrive after it too.
        let mut probe: Option<(Instant, u64, &str)> = None;
        let mut doubt = suspect.then_some("an absence while connecting");
        let mut ping = true;
        loop {
            if let Some(why) = doubt.take() {
                probe = Some((Instant::now() + PROBE, n + 1, why));
                ping = true;
            }
            if std::mem::take(&mut ping) {
                n += 1;
                // A full send buffer must not hide a dead connection.
                match timeout(PROBE, writer.send(&ClientMsg::Ping { n })).await {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => return End::Lost(format!("send failed: {e}")),
                    Err(_) => return End::Lost("send stalled".into()),
                }
            }
            let deadline = probe.map_or_else(Instant::now, |(at, ..)| at);
            // The app's commands first, so one that explains a dead
            // connection isn't taken for the next one's. Heartbeats before
            // messages, so a busy connection still sends them. The deadline
            // last, so a reply that arrived in time counts.
            tokio::select! {
                biased;
                command = self.commands.recv() => match command {
                    None | Some(Command::Stop) => return End::Stopped,
                    Some(Command::Reconnect) => {
                        self.failures = 0;
                        return End::Lost("asked to reconnect".into());
                    }
                    Some(Command::Returned { away, left })
                        if away >= LONG_ABSENCE && left == self.opened =>
                    {
                        self.failures = 0;
                        return End::Lost(format!("away for {} s", away.as_secs()));
                    }
                    Some(Command::Returned { .. }) => doubt = Some("an absence"),
                    Some(Command::Network(to)) => if self.moved(to) {
                        self.failures = 0;
                        doubt = Some("a network change");
                    }
                },
                _ = beat.tick() => {
                    let received = reader.received();
                    if received == heard {
                        misses += 1;
                    } else {
                        // It has lasted, so losing it starts a new count.
                        (heard, misses, self.failures) = (received, 0, 0);
                    }
                    if misses == MISSES {
                        return End::Lost(format!("{MISSES} heartbeats unanswered"));
                    }
                    ping = true;
                }
                message = reader.recv::<HostMsg>() => match message {
                    Ok(HostMsg::Pong { n }) => {
                        if let Some((_, _, why)) = probe.take_if(|p| p.1 == n) {
                            self.log(format!("still connected after {why}"));
                        }
                    }
                    Ok(HostMsg::Unknown) => {}
                    Err(e) => return End::Lost(format!("connection ended: {e}")),
                },
                () = sleep_until(deadline), if probe.is_some() => {
                    let why = probe.map_or("", |(_, _, why)| why);
                    return End::Lost(format!("no answer after {why}"));
                }
            }
        }
    }
}

/// Reaches the computer and holds the opening exchange.
async fn attempt(
    config: Config,
    order: Vec<SocketAddr>,
    log: UnboundedSender<String>,
) -> Result<Connection, End> {
    let started = Instant::now();
    let (endpoint, mut reader, mut writer) = race(&config, order, &log).await?;
    let hello = Hello {
        min: VERSION,
        max: VERSION,
        app: config.app,
        app_version: config.app_version,
        device: config.device.chars().take(MAX_NAME).collect(),
        code: config.code,
    };
    let reply = timeout(REPLY_TIMEOUT, async {
        writer.send(&hello).await?;
        reader.recv::<Reply>().await
    });
    let failed = |trouble, why: String| End::Unreachable {
        trouble,
        detail: format!("{endpoint}: {why}"),
    };
    match reply.await {
        Ok(Ok(Reply::Welcome(welcome))) if hello.speaks(welcome.version) => Ok(Connection {
            endpoint,
            reader,
            writer,
            welcome,
            took: started.elapsed(),
            suspect: false,
        }),
        Ok(Ok(Reply::Welcome(welcome))) => Err(End::Refused(Refused {
            reason: Reason::Incompatible,
            min: welcome.version,
            max: welcome.version,
            app_version: welcome.app_version,
        })),
        Ok(Ok(Reply::Refused(refused))) => Err(End::Refused(refused)),
        Ok(Err(e)) => Err(failed(Trouble::HungUp, format!("no welcome: {e}"))),
        Err(_) => Err(failed(Trouble::NoReply, "no welcome in time".into())),
    }
}

/// The first address to prove it is the paired computer. Nothing is asked of
/// the ones that lose, so dialing several is harmless.
async fn race(
    config: &Config,
    order: Vec<SocketAddr>,
    log: &UnboundedSender<String>,
) -> Result<(SocketAddr, Reader, Writer), End> {
    let started = Instant::now();
    let mut tries = JoinSet::new();
    for (round, base) in [(1, Duration::ZERO), (2, SECOND_TRY)] {
        let mut after = base;
        for &endpoint in &order {
            let (private, host_key) = (config.private_key, config.host_key);
            tries.spawn(async move {
                sleep(after).await;
                let began = Instant::now();
                let result = reach(endpoint, &private, &host_key).await;
                (endpoint, round, began.elapsed(), result)
            });
            after += STAGGER;
        }
    }
    let mut worst = Trouble::Offline;
    let mut failed = Vec::new();
    while let Some(done) = tries.join_next().await {
        let Ok((endpoint, round, took, result)) = done else {
            continue;
        };
        let took = took.as_millis();
        match result {
            Ok((reader, writer)) => {
                let _ = log.send(format!(
                    "{endpoint} answered in {took} ms on try {round}, {} ms after dialing began",
                    started.elapsed().as_millis()
                ));
                return Ok((endpoint, reader, writer));
            }
            Err((trouble, why)) => {
                let _ = log.send(format!(
                    "{endpoint} try {round} failed after {took} ms: {why}"
                ));
                worst = worst.max(trouble);
                let line = format!("{endpoint}: {why}");
                if !failed.contains(&line) {
                    failed.push(line);
                }
            }
        }
    }
    Err(End::Unreachable {
        trouble: worst,
        detail: failed.join("; "),
    })
}

async fn reach(
    endpoint: SocketAddr,
    private: &Key,
    host_key: &Key,
) -> Result<(Reader, Writer), (Trouble, String)> {
    let deadline = Instant::now() + DIAL_TIMEOUT;
    let stream = match timeout_at(deadline, dial(endpoint)).await {
        Ok(Ok(stream)) => stream,
        Ok(Err(e)) => return Err((trouble(e.kind()), e.to_string())),
        Err(_) => return Err((Trouble::TimedOut, "no answer".into())),
    };
    match timeout_at(deadline, wire::connect(stream, private, host_key)).await {
        Ok(Ok(connected)) => Ok(connected),
        Ok(Err(e)) => Err((Trouble::HungUp, format!("no handshake: {e}"))),
        Err(_) => Err((Trouble::NoReply, "connected, but no reply".into())),
    }
}

/// The only place that opens a connection.
async fn dial(endpoint: SocketAddr) -> io::Result<TcpStream> {
    let stream = TcpStream::connect(endpoint).await?;
    stream.set_nodelay(true)?;
    Ok(stream)
}

fn trouble(kind: io::ErrorKind) -> Trouble {
    match kind {
        io::ErrorKind::NetworkUnreachable | io::ErrorKind::NetworkDown => Trouble::Offline,
        io::ErrorKind::HostUnreachable => Trouble::NoRoute,
        io::ErrorKind::ConnectionRefused => Trouble::NotListening,
        io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted => Trouble::HungUp,
        _ => Trouble::TimedOut,
    }
}
