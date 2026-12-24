//! The first message each way on every connection, as JSON.
//!
//! **Frozen.** Every phone must be able to hold this exchange with every
//! computer, whatever versions they speak. Only optional fields may be
//! added, and neither side rejects a field it doesn't know. Nothing here may
//! use a type from [`message`](crate::message).
//!
//! The computer always answers a [`Hello`] it can read before closing the
//! connection. It checks, in this order:
//!
//! 1. the device was revoked and brings no valid code: [`Reason::Revoked`],
//!    so a revoked phone learns of it whatever its version;
//! 2. no shared version: [`Reason::Incompatible`], which leaves the pairing
//!    code usable;
//! 3. access is paused: [`Reason::Paused`];
//! 4. an unknown device: [`Reason::BadCode`] or [`Reason::NotPaired`],
//!    unless its code is valid.

use serde::{Deserialize, Serialize};

/// The phone's first message. The device is known by the key it proved to
/// hold, never by a field.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    /// The lowest and highest contract version the phone speaks.
    pub min: u16,
    pub max: u16,
    /// The phone app's name and version, to show. Any app may connect, so
    /// nothing depends on them.
    pub app: String,
    pub app_version: String,
    /// The phone's name, to show.
    pub device: String,
    /// The pairing code, until the phone has been welcomed once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

impl Hello {
    pub fn speaks(&self, version: u16) -> bool {
        (self.min..=self.max).contains(&version)
    }
}

/// The computer's answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Reply {
    Welcome(Welcome),
    /// The computer closes the connection after it.
    Refused(Refused),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Welcome {
    /// The contract version of every later message.
    pub version: u16,
    /// The computer's Chasm version, to show.
    pub app_version: String,
    /// The computer's name, to show.
    pub host: String,
    /// The computer's clock, in Unix milliseconds.
    pub now_ms: u64,
    /// Where phones may reach the computer now, each an IP address and port.
    /// The phone skips any it can't read.
    pub endpoints: Vec<String>,
    /// The names of the actions the computer accepts.
    pub actions: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refused {
    pub reason: Reason,
    /// The lowest and highest contract version the computer speaks.
    pub min: u16,
    pub max: u16,
    /// The computer's Chasm version, to show.
    pub app_version: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Revoked,
    Incompatible,
    Paused,
    /// An unknown device that brought no code.
    NotPaired,
    /// Wrong, expired, or already used by another phone.
    BadCode,
    /// The computer couldn't do its part, such as saving the new device. A
    /// pairing code is still usable.
    Failed,
    /// A reason this build doesn't know. Never sent.
    #[serde(other, skip_serializing)]
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Phone,
    Computer,
}

impl Refused {
    /// Which side needs an update for a phone that speaks `min` to `max`, or
    /// `None` if they share a version.
    pub fn outdated(&self, min: u16, max: u16) -> Option<Side> {
        if max < self.min {
            Some(Side::Phone)
        } else if min > self.max {
            Some(Side::Computer)
        } else {
            None
        }
    }
}
