//! What the command line and the app show.

use std::fmt;
use std::net::Ipv4Addr;

use serde::{Deserialize, Serialize};

/// Everything there is to show. Never holds the pairing code. Times are Unix
/// milliseconds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub access: Access,
    /// When the pairing code on offer expires.
    pub pairing_until_ms: Option<i64>,
    /// Kept while access is off. `None` until it is first chosen.
    pub port: Option<u16>,
    /// This computer's addresses, best first. Empty while access is off.
    pub addresses: Vec<Address>,
    /// The paired phones, without revoked ones.
    pub devices: Vec<Device>,
    pub problems: Vec<Problem>,
}

/// What is in effect, which a [`Problem`] can keep from what was asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    Off,
    /// On, but off again at this time unless a phone pairs.
    SettingUp {
        until_ms: i64,
    },
    On,
    /// Phones are told that access is paused.
    Paused,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Address {
    pub interface: String,
    pub ip: Ipv4Addr,
    /// Whether phones can connect to it now.
    pub used: bool,
    pub why: Why,
}

/// Why an address is used or not. Shown with `Display`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    TrustedNetwork {
        subnet: String,
    },
    /// Still used for a moment, as after a wake.
    RecognizingNetwork {
        subnet: String,
    },
    PersonalVpn {
        app: String,
    },
    UntrustedNetwork {
        subnet: String,
    },
    UnknownNetwork,
    OtherVpn {
        app: String,
    },
    UnknownTunnel,
    Virtual,
    PortTaken,
    CannotListen {
        why: String,
    },
}

impl Why {
    pub(crate) fn usable(&self) -> bool {
        matches!(
            self,
            Self::TrustedNetwork { .. }
                | Self::RecognizingNetwork { .. }
                | Self::PersonalVpn { .. }
        )
    }
}

impl fmt::Display for Why {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TrustedNetwork { subnet } => write!(f, "trusted network {subnet}"),
            Self::RecognizingNetwork { subnet } => {
                write!(f, "trusted network {subnet}, looking for its router")
            }
            Self::PersonalVpn { app } => write!(f, "{app} VPN"),
            Self::UntrustedNetwork { subnet } => write!(f, "network {subnet} isn't trusted"),
            Self::UnknownNetwork => f.write_str("a network whose router isn't recognized"),
            Self::OtherVpn { app } => {
                write!(f, "a VPN of {app}. Only Tailscale and WireGuard are used")
            }
            Self::UnknownTunnel => f.write_str(
                "a VPN no app claims. One started from the command line, as with wg-quick or \
                 tailscaled, isn't recognized. Use the Tailscale or WireGuard app",
            ),
            Self::Virtual => f.write_str("a virtual or internal network"),
            Self::PortTaken => f.write_str("another program uses the port"),
            Self::CannotListen { why } => write!(f, "can't listen: {why}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    /// Names the device in [`Mobile::revoke`](crate::Mobile::revoke). Not a
    /// secret.
    pub id: String,
    /// As the phone gave them, so not to be relied on.
    pub name: String,
    pub app: String,
    pub app_version: String,
    pub last_connected_ms: i64,
    pub connected: bool,
}

/// Something for the user to know or fix. Shown with `Display`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Problem {
    /// Access was on, but this system can't have it.
    Unsupported,
    SettingsDamaged {
        path: String,
    },
    SettingsNewer {
        path: String,
    },
    KeyMissing {
        path: String,
    },
    KeyDamaged {
        path: String,
    },
    Unreadable {
        path: String,
        why: String,
    },
    /// The last change is in effect, but lost if chasmd ends first.
    NotSaved {
        why: String,
    },
    /// The service failed and is being started again.
    Failed {
        why: String,
    },
    PortTaken {
        port: u16,
    },
    NoAddress,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported => f.write_str("Mobile access isn't supported on this system yet"),
            Self::SettingsDamaged { path } => write!(
                f,
                "Mobile access is off because {path} is damaged. Restore it from a backup, or \
                 delete it and pair every phone again"
            ),
            Self::SettingsNewer { path } => write!(
                f,
                "Mobile access is off because a newer version of Chasm wrote {path}. Update Chasm"
            ),
            Self::KeyMissing { path } => write!(
                f,
                "Mobile access is off because this computer's key, {path}, is missing. Restore \
                 it from a backup, or delete {} beside it and pair every phone again",
                crate::store::SAVED
            ),
            Self::KeyDamaged { path } => write!(
                f,
                "Mobile access is off because this computer's key, {path}, is damaged. Restore \
                 it from a backup, or delete it and {} beside it and pair every phone again",
                crate::store::SAVED
            ),
            Self::Unreadable { path, why } => {
                write!(
                    f,
                    "Mobile access is off because {path} can't be read: {why}"
                )
            }
            Self::NotSaved { why } => write!(
                f,
                "The last change is in effect but couldn't be saved, so a restart may undo it: \
                 {why}"
            ),
            Self::Failed { why } => write!(f, "Mobile access failed and is restarting: {why}"),
            Self::PortTaken { port } => write!(
                f,
                "Another program uses port {port}, which paired phones connect to"
            ),
            Self::NoAddress => f.write_str(
                "Phones can't reach this computer. Trust this network, or connect Tailscale or \
                 WireGuard",
            ),
        }
    }
}
