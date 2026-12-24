//! Messages after the opening exchange, as JSON objects whose `type` names
//! their kind. They follow [`VERSION`]; the rules are in the
//! [crate documentation](crate#versioning).

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// The contract version this build speaks.
pub const VERSION: u16 = 1;

/// How often the phone sends [`ClientMsg::Ping`].
pub const HEARTBEAT: Duration = Duration::from_secs(5);
/// How many heartbeats may go unanswered before the phone gives up.
pub const MISSES: u32 = 3;
/// How long the computer keeps a connection on which nothing arrives.
pub const SILENCE: Duration = Duration::from_secs(16);

/// From the phone. Unknown kinds and fields are errors.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ClientMsg {
    /// Answered at once with [`HostMsg::Pong`] and the same `n`.
    Ping { n: u64 },
}

/// From the computer. Unknown fields are ignored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostMsg {
    Pong {
        n: u64,
    },
    /// A kind this build doesn't know, to be ignored. Never sent.
    #[serde(other, skip_serializing)]
    Unknown,
}
