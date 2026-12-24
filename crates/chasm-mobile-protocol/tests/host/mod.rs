//! The least computer a phone's engine can be tested against. Keeps
//! everything in memory.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard};

use chasm_mobile_protocol::link::Link;
use chasm_mobile_protocol::message::{ClientMsg, HostMsg, VERSION};
use chasm_mobile_protocol::opening::{Hello, Reason, Refused, Reply, Welcome};
use chasm_mobile_protocol::wire::{self, Incoming, Key, Keypair};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::AbortHandle;

pub struct State {
    /// Each device, and whether it was revoked.
    pub devices: HashMap<Key, bool>,
    pub code: Option<String>,
    pub paused: bool,
    pub version: u16,
    pub endpoints: Vec<String>,
    /// How many hellos to decide on without answering.
    pub lose_replies: usize,
    /// Close each connection right after the welcome.
    pub flaky: bool,
    /// Every hello heard.
    pub hellos: Vec<Hello>,
    live: Vec<(Key, AbortHandle)>,
}

pub struct Host {
    pub key: Keypair,
    pub at: SocketAddr,
    state: Mutex<State>,
}

impl Host {
    pub async fn start() -> Arc<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        let host = Arc::new(Self {
            key: Keypair::generate(),
            at,
            state: Mutex::new(State {
                devices: HashMap::new(),
                code: None,
                paused: false,
                version: VERSION,
                endpoints: vec![at.to_string()],
                lose_replies: 0,
                flaky: false,
                hellos: Vec::new(),
                live: Vec::new(),
            }),
        });
        let accepting = host.clone();
        tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                tokio::spawn(accepting.clone().serve(stream));
            }
        });
        host
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    pub fn pair(&self) -> Link {
        let code = wire::pairing_code();
        self.state().code = Some(code.clone());
        Link {
            host_key: self.key.public,
            code,
            endpoints: vec![self.at],
        }
    }

    pub fn revoke(&self, key: &Key) {
        self.state().devices.insert(*key, true);
        self.drop_connections(|k| k == key);
    }

    pub fn pause(&self) {
        self.state().paused = true;
        self.drop_connections(|_| true);
    }

    pub fn drop_connections(&self, which: impl Fn(&Key) -> bool) {
        for (key, task) in &self.state().live {
            if which(key) {
                task.abort();
            }
        }
    }

    fn decide(&self, key: Key, hello: &Hello) -> Result<Welcome, Reason> {
        let mut s = self.state();
        let fresh = s.code.is_some() && s.code == hello.code;
        let known = s.devices.get(&key).copied();
        if known == Some(true) && !fresh {
            return Err(Reason::Revoked);
        }
        if !hello.speaks(s.version) {
            return Err(Reason::Incompatible);
        }
        if s.paused {
            return Err(Reason::Paused);
        }
        if known.is_none() && !fresh {
            return Err(match hello.code {
                Some(_) => Reason::BadCode,
                None => Reason::NotPaired,
            });
        }
        s.devices.insert(key, false);
        if fresh {
            s.code = None;
        }
        Ok(Welcome {
            version: s.version,
            app_version: "0.2.0".into(),
            host: "Test Mac".into(),
            now_ms: 1,
            endpoints: s.endpoints.clone(),
            actions: Vec::new(),
        })
    }

    async fn serve(self: Arc<Self>, stream: TcpStream) {
        let Ok(incoming) = wire::accept(stream, &self.key.private).await else {
            return;
        };
        let Incoming {
            phone_key,
            hello,
            mut reader,
            mut writer,
        } = incoming;
        let decided = self.decide(phone_key, &hello);
        let mut s = self.state();
        s.hellos.push(hello);
        if s.lose_replies > 0 {
            s.lose_replies -= 1;
            return;
        }
        let (flaky, version) = (s.flaky, s.version);
        let task = tokio::spawn(async move {
            let reply = match decided {
                Ok(welcome) => Reply::Welcome(welcome),
                Err(reason) => Reply::Refused(Refused {
                    reason,
                    min: version,
                    max: version,
                    app_version: "0.2.0".into(),
                }),
            };
            let refused = matches!(reply, Reply::Refused(_));
            if writer.send(&reply).await.is_err() || refused || flaky {
                return;
            }
            while let Ok(ClientMsg::Ping { n }) = reader.recv().await {
                if writer.send(&HostMsg::Pong { n }).await.is_err() {
                    return;
                }
            }
        });
        s.live.push((phone_key, task.abort_handle()));
    }
}
