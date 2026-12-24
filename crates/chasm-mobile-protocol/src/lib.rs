//! What a paired phone and the computer exchange, and the phone's side of
//! the connection.
//!
//! | Module | Holds |
//! | --- | --- |
//! | [`link`] | the pairing link a QR code carries |
//! | [`wire`] | keys, encryption and framing over TCP |
//! | [`opening`] | the first message each way, whose shape is frozen |
//! | [`message`] | everything after it, which follows [`message::VERSION`] |
//! | [`client`] | the phone's connection engine |
//!
//! `PROTOCOL.md` beside this crate's manifest describes the protocol for
//! people writing a client of their own, and `fixtures/` holds every message
//! and the encryption's test vectors. Change them together with the code.
//!
//! # Versioning
//!
//! The two sides connect only if they share a contract version. A mismatch
//! is explained rather than seen as a broken connection, so any version must
//! be able to hold the opening exchange with any other:
//!
//! - The opening messages never change, except that optional fields may be
//!   added. So may refusal reasons, which older phones read as
//!   [`opening::Reason::Other`].
//! - The label and the Noise pattern in [`wire`] never change.
//!
//! Within a version, [`message`] only gains things:
//!
//! - **Reading is tolerant.** The phone ignores fields and message kinds it
//!   doesn't know.
//! - **Acting is strict.** The computer rejects a phone's message with a
//!   field, kind or value it doesn't know, so nothing runs with part of its
//!   meaning lost. Every struct inside a [`message::ClientMsg`] needs
//!   `deny_unknown_fields` of its own. The phone sends only the actions
//!   named in [`opening::Welcome::actions`].
//!
//! Tests can't catch a changed meaning. Before any change, ask: could the
//! older side now do or show something false? If so, raise the version.
//!
//! # Lost replies
//!
//! Nothing here sends an action twice. When a connection ends, the outcome
//! of whatever was sent on it and not answered is unknown, and only a person
//! may decide to send it again. The pairing code is the one thing repeated,
//! until the first welcome. The computer binds it to the phone's key.

pub mod client;
pub mod link;
pub mod message;
pub mod opening;
pub mod wire;
