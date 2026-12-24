//! Keys, encryption and framing.
//!
//! The phone and the computer speak Noise over any ordered byte stream. The phone knows the
//! computer's key from the pairing link, and the computer learns the phone's
//! from the handshake. Each frame is a big-endian `u16` length and one Noise
//! message. A logical message spans one or more frames, whose plaintext
//! starts with 1 while more follow and 0 on the last.

use std::io;
use std::sync::Arc;

use serde::{Serialize, de::DeserializeOwned};
use snow::params::DHChoice;
use snow::resolvers::{CryptoResolver, DefaultResolver};
use snow::{Builder, HandshakeState, StatelessTransportState};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};

use crate::link::hex;
use crate::opening::Hello;

/// Never changes. Apple's CryptoKit has every part of it.
const PATTERN: &str = "Noise_IK_25519_ChaChaPoly_SHA256";
/// Never changes, and names no version: sides with different labels can't
/// complete a handshake, so neither could say what is wrong.
const LABEL: &[u8] = b"chasm mobile";
const MAX_FRAME: usize = 65_535;
const TAG: usize = 16;
const CHUNK: usize = MAX_FRAME - TAG - 1;
/// The largest frame taken during the handshake.
const MAX_HANDSHAKE: usize = 256;
/// The largest [`Hello`] the computer takes, from a phone it may not know.
pub const MAX_HELLO: usize = 4 * 1024;
/// The largest logical message either side takes.
pub const MAX_MESSAGE: usize = 16 * 1024 * 1024;

/// An X25519 key.
pub type Key = [u8; 32];

#[derive(Clone)]
pub struct Keypair {
    pub private: Key,
    pub public: Key,
}

impl Keypair {
    pub fn generate() -> Self {
        Self::from_private(random())
    }

    pub fn from_private(private: Key) -> Self {
        let mut dh = DefaultResolver
            .resolve_dh(&DHChoice::Curve25519)
            .expect("built with curve25519");
        dh.set(&private);
        let public = dh.pubkey().try_into().expect("32-byte key");
        Self { private, public }
    }
}

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    DefaultResolver
        .resolve_rng()
        .and_then(|mut rng| rng.try_fill_bytes(&mut bytes).ok())
        .expect("system randomness");
    bytes
}

/// A new pairing code: 128 random bits, so comparing one needs no care about
/// timing.
pub fn pairing_code() -> String {
    hex(&random::<16>())
}

fn bad(e: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e.to_string())
}

fn builder(private: &Key) -> Builder<'_> {
    Builder::new(PATTERN.parse().expect("valid pattern"))
        .local_private_key(private)
        .and_then(|b| b.prologue(LABEL))
        .expect("each is set once")
}

async fn read_handshake(stream: &mut (impl AsyncRead + Unpin)) -> io::Result<Vec<u8>> {
    let len = usize::from(stream.read_u16().await?);
    if len > MAX_HANDSHAKE {
        return Err(bad(format!("handshake of {len} bytes")));
    }
    let mut frame = vec![0; len];
    stream.read_exact(&mut frame).await?;
    Ok(frame)
}

async fn write_frame(w: &mut (impl AsyncWrite + Unpin), body: &[u8]) -> io::Result<()> {
    let mut frame = Vec::with_capacity(body.len() + 2);
    frame.extend(u16::try_from(body.len()).map_err(bad)?.to_be_bytes());
    frame.extend(body);
    w.write_all(&frame).await
}

fn split<S: AsyncRead + AsyncWrite>(
    stream: S,
    handshake: HandshakeState,
) -> io::Result<(Reader<S>, Writer<S>)> {
    let noise = Arc::new(handshake.into_stateless_transport_mode().map_err(bad)?);
    let (r, w) = tokio::io::split(stream);
    Ok((
        Reader {
            inner: r,
            noise: noise.clone(),
            nonce: 0,
            received: 0,
            buffer: Vec::new(),
            message: Vec::new(),
        },
        Writer {
            inner: w,
            noise,
            nonce: 0,
        },
    ))
}

/// The phone's side. Fails unless the peer holds the private half of
/// `host_key`. Nothing is asked of the computer yet, so a phone may connect
/// several times at once and drop all but one.
///
/// Messages are small and answered, so turn off Nagle's algorithm on a TCP
/// `stream`.
pub async fn connect<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    private: &Key,
    host_key: &Key,
) -> io::Result<(Reader<S>, Writer<S>)> {
    let handshake = builder(private)
        .remote_public_key(host_key)
        .and_then(Builder::build_initiator)
        .map_err(bad)?;
    initiate(stream, handshake).await
}

async fn initiate<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    mut handshake: HandshakeState,
) -> io::Result<(Reader<S>, Writer<S>)> {
    let mut buf = [0; MAX_HANDSHAKE];
    let n = handshake.write_message(&[], &mut buf).map_err(bad)?;
    write_frame(&mut stream, &buf[..n]).await?;
    let reply = read_handshake(&mut stream).await?;
    handshake.read_message(&reply, &mut buf).map_err(bad)?;
    split(stream, handshake)
}

/// A connection whose phone proved it holds `phone_key` and said hello. It
/// may still be any phone.
pub struct Incoming<S> {
    pub phone_key: Key,
    pub hello: Hello,
    pub reader: Reader<S>,
    pub writer: Writer<S>,
}

/// The computer's side, up to and including the phone's [`Hello`]. The key in
/// the handshake alone could be a replay; the hello proves it.
///
/// Sets no time limit. A phone that dialed several addresses closes all but
/// one connection, which ends here as [`io::ErrorKind::UnexpectedEof`]. Turn
/// off Nagle's algorithm on a TCP `stream`.
pub async fn accept<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    private: &Key,
) -> io::Result<Incoming<S>> {
    respond(stream, builder(private).build_responder().map_err(bad)?).await
}

async fn respond<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    mut handshake: HandshakeState,
) -> io::Result<Incoming<S>> {
    let mut buf = [0; MAX_HANDSHAKE];
    let first = read_handshake(&mut stream).await?;
    handshake.read_message(&first, &mut buf).map_err(bad)?;
    let phone_key = handshake
        .get_remote_static()
        .and_then(|k| k.try_into().ok())
        .ok_or_else(|| bad("no phone key"))?;
    let n = handshake.write_message(&[], &mut buf).map_err(bad)?;
    write_frame(&mut stream, &buf[..n]).await?;
    let (mut reader, writer) = split(stream, handshake)?;
    let hello = reader.recv_bytes(MAX_HELLO).await?;
    Ok(Incoming {
        phone_key,
        hello: serde_json::from_slice(&hello).map_err(bad)?,
        reader,
        writer,
    })
}

pub struct Reader<S> {
    inner: ReadHalf<S>,
    noise: Arc<StatelessTransportState>,
    nonce: u64,
    received: u64,
    /// Bytes of the frame being read, and perhaps of the next.
    buffer: Vec<u8>,
    /// The frames so far of the message being read.
    message: Vec<u8>,
}

impl<S: AsyncRead> Reader<S> {
    /// How many bytes have arrived, which grows while a large message is
    /// still on its way.
    pub fn received(&self) -> u64 {
        self.received
    }

    async fn fill(&mut self, len: usize) -> io::Result<()> {
        while self.buffer.len() < len {
            self.buffer.reserve(len - self.buffer.len());
            match self.inner.read_buf(&mut self.buffer).await? {
                0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                n => self.received += n as u64,
            }
        }
        Ok(())
    }

    /// The next message, of at most `max` bytes. Cancel-safe: a later call
    /// carries on where a dropped one stopped. After an error the connection
    /// is of no more use.
    pub async fn recv_bytes(&mut self, max: usize) -> io::Result<Vec<u8>> {
        loop {
            self.fill(2).await?;
            let len = usize::from(u16::from_be_bytes([self.buffer[0], self.buffer[1]]));
            if len > max.saturating_add(TAG + 1) {
                return Err(bad("message too large"));
            }
            self.fill(2 + len).await?;
            let mut plain = vec![0; len];
            let n = self
                .noise
                .read_message(self.nonce, &self.buffer[2..2 + len], &mut plain)
                .map_err(bad)?;
            self.nonce += 1;
            self.buffer.drain(..2 + len);
            let more = match plain[..n].split_first() {
                Some((0, body)) => {
                    self.message.extend_from_slice(body);
                    false
                }
                Some((1, body)) if !body.is_empty() => {
                    self.message.extend_from_slice(body);
                    true
                }
                _ => return Err(bad("malformed frame")),
            };
            if self.message.len() > max {
                return Err(bad("message too large"));
            }
            if !more {
                return Ok(std::mem::take(&mut self.message));
            }
        }
    }

    /// The next message, read from JSON. Cancel-safe, as
    /// [`recv_bytes`](Self::recv_bytes).
    pub async fn recv<T: DeserializeOwned>(&mut self) -> io::Result<T> {
        serde_json::from_slice(&self.recv_bytes(MAX_MESSAGE).await?).map_err(bad)
    }
}

pub struct Writer<S> {
    inner: WriteHalf<S>,
    noise: Arc<StatelessTransportState>,
    nonce: u64,
}

impl<S: AsyncWrite> Writer<S> {
    /// Not cancel-safe: after a dropped send the connection is of no more
    /// use.
    pub async fn send_bytes(&mut self, message: &[u8]) -> io::Result<()> {
        if message.len() > MAX_MESSAGE {
            return Err(bad("message too large"));
        }
        let mut rest = message;
        loop {
            let (chunk, after) = rest.split_at(rest.len().min(CHUNK));
            let mut plain = Vec::with_capacity(chunk.len() + 1);
            plain.push(u8::from(!after.is_empty()));
            plain.extend_from_slice(chunk);
            let mut sealed = vec![0; plain.len() + TAG];
            let n = self
                .noise
                .write_message(self.nonce, &plain, &mut sealed)
                .map_err(bad)?;
            self.nonce += 1;
            write_frame(&mut self.inner, &sealed[..n]).await?;
            if after.is_empty() {
                return Ok(());
            }
            rest = after;
        }
    }

    /// Sends `message` as JSON. Not cancel-safe, as
    /// [`send_bytes`](Self::send_bytes).
    pub async fn send<T: Serialize>(&mut self, message: &T) -> io::Result<()> {
        self.send_bytes(&serde_json::to_vec(message).map_err(bad)?)
            .await
    }
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;
    use tokio::io::{DuplexStream, duplex};

    use super::*;
    use crate::link::parse_key;
    use crate::message::{ClientMsg, HostMsg};
    use crate::opening::Reply;

    /// `fixtures/vectors.json`, which other implementations test against.
    /// Byte strings are hex, and frames include their length.
    #[derive(Deserialize)]
    struct Vectors {
        pattern: String,
        label: String,
        host: Keys,
        phone: Keys,
        phone_handshake: String,
        host_handshake: String,
        phone_sends: Vec<Sent>,
        host_sends: Vec<Sent>,
    }

    #[derive(Deserialize)]
    struct Keys {
        private: String,
        public: String,
        ephemeral_private: String,
    }

    #[derive(Deserialize)]
    struct Sent {
        message: String,
        frame: String,
    }

    fn vectors() -> Vectors {
        serde_json::from_str(include_str!("../fixtures/vectors.json")).unwrap()
    }

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    fn key(s: &str) -> Key {
        parse_key(s).unwrap()
    }

    async fn expect(far: &mut DuplexStream, frame: &str) {
        let mut got = vec![0; frame.len() / 2];
        far.read_exact(&mut got).await.unwrap();
        assert_eq!(hex(&got), frame);
    }

    async fn play(far: &mut DuplexStream, frame: &str) {
        far.write_all(&unhex(frame)).await.unwrap();
    }

    #[tokio::test]
    async fn the_phones_bytes_match_the_vectors() {
        let v = vectors();
        assert_eq!((v.pattern.as_str(), v.label.as_bytes()), (PATTERN, LABEL));
        let (private, ephemeral) = (key(&v.phone.private), key(&v.phone.ephemeral_private));
        assert_eq!(hex(&Keypair::from_private(private).public), v.phone.public);
        let handshake = builder(&private)
            .fixed_ephemeral_key_for_testing_only(&ephemeral)
            .remote_public_key(&key(&v.host.public))
            .unwrap()
            .build_initiator()
            .unwrap();
        let (near, mut far) = duplex(4096);
        let computer = async {
            expect(&mut far, &v.phone_handshake).await;
            play(&mut far, &v.host_handshake).await;
        };
        let (opened, ()) = tokio::join!(initiate(near, handshake), computer);
        let (mut reader, mut writer) = opened.unwrap();
        for sent in &v.phone_sends {
            writer.send_bytes(sent.message.as_bytes()).await.unwrap();
            expect(&mut far, &sent.frame).await;
        }
        for sent in &v.host_sends {
            play(&mut far, &sent.frame).await;
            let got = reader.recv_bytes(MAX_MESSAGE).await.unwrap();
            assert_eq!(got, sent.message.as_bytes());
        }
        serde_json::from_str::<Reply>(&v.host_sends[0].message).unwrap();
        serde_json::from_str::<HostMsg>(&v.host_sends[1].message).unwrap();
    }

    #[tokio::test]
    async fn the_computers_bytes_match_the_vectors() {
        let v = vectors();
        let (private, ephemeral) = (key(&v.host.private), key(&v.host.ephemeral_private));
        assert_eq!(hex(&Keypair::from_private(private).public), v.host.public);
        let handshake = builder(&private)
            .fixed_ephemeral_key_for_testing_only(&ephemeral)
            .build_responder()
            .unwrap();
        let (near, mut far) = duplex(4096);
        let phone = async {
            play(&mut far, &v.phone_handshake).await;
            expect(&mut far, &v.host_handshake).await;
            play(&mut far, &v.phone_sends[0].frame).await;
        };
        let (incoming, ()) = tokio::join!(respond(near, handshake), phone);
        let mut incoming = incoming.unwrap();
        assert_eq!(hex(&incoming.phone_key), v.phone.public);
        let hello: Hello = serde_json::from_str(&v.phone_sends[0].message).unwrap();
        assert_eq!(incoming.hello, hello);
        play(&mut far, &v.phone_sends[1].frame).await;
        incoming.reader.recv::<ClientMsg>().await.unwrap();
        for sent in &v.host_sends {
            incoming
                .writer
                .send_bytes(sent.message.as_bytes())
                .await
                .unwrap();
            expect(&mut far, &sent.frame).await;
        }
    }

    async fn pair() -> (
        (Reader<DuplexStream>, Writer<DuplexStream>),
        Incoming<DuplexStream>,
    ) {
        let (phone, host) = (Keypair::generate(), Keypair::generate());
        let (near, far) = duplex(1000);
        let hello = vectors().phone_sends.remove(0).message;
        let phone = async {
            let (r, mut w) = connect(near, &phone.private, &host.public).await.unwrap();
            w.send_bytes(hello.as_bytes()).await.unwrap();
            (r, w)
        };
        let (phone, host) = tokio::join!(phone, accept(far, &host.private));
        (phone, host.unwrap())
    }

    #[tokio::test]
    async fn large_messages_cross_in_pieces_even_when_reads_are_dropped() {
        let ((mut reader, _writer), mut host) = pair().await;
        let sent = [vec![7; 200_000], vec![], vec![8; CHUNK], vec![9; 70_000]];
        let bodies = sent.clone();
        let sending = tokio::spawn(async move {
            for body in &bodies {
                host.writer.send_bytes(body).await.unwrap();
            }
            host
        });
        for body in &sent {
            let got = loop {
                // Gives up on a read whenever it has to wait.
                tokio::select! {
                    biased;
                    got = reader.recv_bytes(MAX_MESSAGE) => break got.unwrap(),
                    () = tokio::task::yield_now() => {}
                }
            };
            assert!(got == *body);
        }
        sending.await.unwrap();
    }

    #[tokio::test]
    async fn a_message_over_the_limit_is_refused() {
        let ((_reader, mut writer), mut host) = pair().await;
        writer.send_bytes(&[0; 100]).await.unwrap();
        writer.send_bytes(&[0; 101]).await.unwrap();
        assert_eq!(host.reader.recv_bytes(100).await.unwrap().len(), 100);
        assert!(host.reader.recv_bytes(100).await.is_err());
    }

    #[tokio::test]
    async fn the_computer_takes_only_a_small_hello() {
        for (size, taken) in [(MAX_HELLO, true), (MAX_HELLO + 1, false)] {
            let (phone, host) = (Keypair::generate(), Keypair::generate());
            let (near, far) = duplex(10_000);
            let mut hello = vectors().phone_sends.remove(0).message;
            hello.extend(std::iter::repeat_n(' ', size - hello.len()));
            let phone = async {
                let (r, mut w) = connect(near, &phone.private, &host.public).await.unwrap();
                w.send_bytes(hello.as_bytes()).await.unwrap();
                (r, w)
            };
            let (_phone, incoming) = tokio::join!(phone, accept(far, &host.private));
            assert_eq!(incoming.is_ok(), taken, "{size}");
        }
    }
}
