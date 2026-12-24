//! The pairing link a QR code carries:
//! `<scheme>://pair?k=<computer's key>&c=<code>&a=<address:port>,...`, with
//! the key in hex.
//!
//! The scheme is the one of the channel's other links (`chasm` for stable),
//! so a phone app pairs only with the channel it was built for. Fields and
//! addresses a phone can't read are skipped.

use std::fmt::{self, Write};
use std::net::SocketAddr;

use crate::wire::Key;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub host_key: Key,
    pub code: String,
    pub endpoints: Vec<SocketAddr>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkError {
    NotPairing,
    /// A pairing link of another channel.
    OtherChannel,
    Damaged,
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotPairing => "not a Chasm pairing code",
            Self::OtherChannel => "a pairing code for another version of the Chasm app",
            Self::Damaged => "an incomplete pairing code",
        })
    }
}

impl std::error::Error for LinkError {}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Reads a key written by [`hex`].
pub fn parse_key(s: &str) -> Option<Key> {
    if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut key = [0; 32];
    for (i, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(key)
}

impl Link {
    pub fn format(&self, scheme: &str) -> String {
        let endpoints: Vec<_> = self.endpoints.iter().map(ToString::to_string).collect();
        format!(
            "{scheme}://pair?k={}&c={}&a={}",
            hex(&self.host_key),
            self.code,
            endpoints.join(",")
        )
    }

    pub fn parse(scheme: &str, text: &str) -> Result<Self, LinkError> {
        let (found, query) = text
            .trim()
            .split_once("://pair?")
            .ok_or(LinkError::NotPairing)?;
        if found != scheme {
            return Err(if found == "chasm" || found.starts_with("chasm-") {
                LinkError::OtherChannel
            } else {
                LinkError::NotPairing
            });
        }
        let (mut key, mut code, mut endpoints) = (None, None, Vec::new());
        for (name, value) in query.split('&').filter_map(|p| p.split_once('=')) {
            match name {
                "k" => key = parse_key(value),
                "c" => code = Some(value.to_owned()).filter(|c| !c.is_empty()),
                "a" => endpoints = value.split(',').filter_map(|a| a.parse().ok()).collect(),
                _ => {}
            }
        }
        match (key, code) {
            (Some(host_key), Some(code)) if !endpoints.is_empty() => Ok(Self {
                host_key,
                code,
                endpoints,
            }),
            _ => Err(LinkError::Damaged),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link() -> Link {
        Link {
            host_key: std::array::from_fn(|i| i as u8 * 8),
            code: "00ff".into(),
            endpoints: vec![
                "192.168.1.42:41000".parse().unwrap(),
                "[fd7a::1]:41000".parse().unwrap(),
            ],
        }
    }

    #[test]
    fn links_keep_their_text() {
        let text = "chasm://pair?k=0008101820283038404850586068707880889098a0a8b0b8c0c8d0d8e0e8f0f8\
                    &c=00ff&a=192.168.1.42:41000,[fd7a::1]:41000";
        assert_eq!(link().format("chasm"), text);
        assert_eq!(Link::parse("chasm", text), Ok(link()));
    }

    #[test]
    fn another_channels_link_is_told_apart() {
        let dev = link().format("chasm-dev");
        assert_eq!(Link::parse("chasm", &dev), Err(LinkError::OtherChannel));
        let stable = link().format("chasm");
        assert_eq!(
            Link::parse("chasm-dev", &stable),
            Err(LinkError::OtherChannel)
        );
        for other in [
            "https://example.com",
            "shop://pair?k=1",
            "chasm://open?path=/",
            "",
        ] {
            assert_eq!(Link::parse("chasm", other), Err(LinkError::NotPairing));
        }
    }

    #[test]
    fn what_a_newer_computer_adds_is_skipped() {
        let text = link().format("chasm") + ",mac.example:41000&z=later&flag";
        assert_eq!(Link::parse("chasm", &text), Ok(link()));
    }

    #[test]
    fn an_incomplete_link_is_damaged() {
        let text = link().format("chasm");
        for (from, to) in [
            ("k=00", "k=0"),
            ("k=00", "k=+0"),
            ("c=00ff", "c="),
            ("a=", "b="),
        ] {
            let cut = text.replacen(from, to, 1);
            assert_eq!(Link::parse("chasm", &cut), Err(LinkError::Damaged), "{cut}");
        }
    }
}
