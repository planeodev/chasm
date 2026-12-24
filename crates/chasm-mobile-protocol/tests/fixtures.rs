//! Every message has a fixture that decodes and encodes to the same JSON,
//! and what a newer side adds is ignored or rejected as the crate promises.
//!
//! The fixtures are reviewed wire data, written by hand. Those of the
//! opening exchange may never change.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use chasm_mobile_protocol::message::{ClientMsg, HostMsg};
use chasm_mobile_protocol::opening::{Hello, Reason, Refused, Reply, Side};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

fn fixture(name: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("fixtures/{name}.json"));
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

fn read<T: Serialize + DeserializeOwned>(name: &str) -> T {
    let value = fixture(name);
    let message: T = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(serde_json::to_value(&message).unwrap(), value, "{name}");
    message
}

// Exhaustive, so a new kind doesn't compile until it is named here, and its
// fixture is then required below.

fn of_client(m: &ClientMsg) -> &'static str {
    match m {
        ClientMsg::Ping { .. } => "ping",
    }
}

fn of_host(m: &HostMsg) -> &'static str {
    match m {
        HostMsg::Pong { .. } => "pong",
        HostMsg::Unknown => panic!("never sent"),
    }
}

fn of_reply(m: &Reply) -> &'static str {
    match m {
        Reply::Welcome(_) => "welcome",
        Reply::Refused(r) => match r.reason {
            Reason::Revoked => "refused_revoked",
            Reason::Incompatible => "refused_incompatible",
            Reason::Paused => "refused_paused",
            Reason::NotPaired => "refused_not_paired",
            Reason::BadCode => "refused_bad_code",
            Reason::Failed => "refused_failed",
            Reason::Other => panic!("never sent"),
        },
    }
}

const REPLIES: [&str; 7] = [
    "welcome",
    "refused_revoked",
    "refused_incompatible",
    "refused_paused",
    "refused_not_paired",
    "refused_bad_code",
    "refused_failed",
];

#[test]
fn every_message_keeps_its_json() {
    let mut names = BTreeSet::new();
    for name in ["hello", "hello_with_code"] {
        let hello: Hello = read(&format!("opening/{name}"));
        assert_eq!(hello.code.is_some(), name == "hello_with_code");
        names.insert(format!("opening/{name}"));
    }
    for name in REPLIES {
        assert_eq!(of_reply(&read(&format!("opening/{name}"))), name);
        names.insert(format!("opening/{name}"));
    }
    assert_eq!(of_client(&read("messages/ping")), "ping");
    assert_eq!(of_host(&read("messages/pong")), "pong");
    names.extend(["messages/ping".into(), "messages/pong".into()]);

    let mut files = BTreeSet::new();
    for dir in ["opening", "messages"] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures")
            .join(dir);
        for file in fs::read_dir(path).unwrap() {
            let stem = file.unwrap().path().with_extension("");
            files.insert(format!(
                "{dir}/{}",
                stem.file_name().unwrap().to_str().unwrap()
            ));
        }
    }
    assert_eq!(files, names, "a fixture no test reads, or the reverse");
}

fn with_more(name: &str) -> Value {
    let mut value = fixture(name);
    value["added_later"] = json!({"nested": [1, 2]});
    value
}

fn ignores_more<T: Serialize + DeserializeOwned>(name: &str) {
    let message: T = serde_json::from_value(with_more(name)).unwrap();
    assert_eq!(
        serde_json::to_value(&message).unwrap(),
        fixture(name),
        "{name}"
    );
}

#[test]
fn reading_ignores_unknown_fields() {
    ignores_more::<Hello>("opening/hello");
    ignores_more::<Hello>("opening/hello_with_code");
    for name in REPLIES {
        ignores_more::<Reply>(&format!("opening/{name}"));
    }
    ignores_more::<HostMsg>("messages/pong");
}

#[test]
fn the_phone_ignores_unknown_kinds_but_not_broken_ones() {
    let read = |v: Value| serde_json::from_value::<HostMsg>(v);
    assert_eq!(
        read(json!({"type": "added_later", "n": "x"})).unwrap(),
        HostMsg::Unknown
    );
    assert!(read(json!({"type": "pong"})).is_err());
    assert!(serde_json::to_value(HostMsg::Unknown).is_err());
}

#[test]
fn the_computer_rejects_all_it_does_not_know() {
    let read = |v: Value| serde_json::from_value::<ClientMsg>(v);
    assert!(read(fixture("messages/ping")).is_ok());
    assert!(read(with_more("messages/ping")).is_err());
    assert!(read(json!({"type": "added_later"})).is_err());
    assert!(read(json!({"type": "ping", "n": "7"})).is_err());
}

fn refused(change: impl Fn(&mut Value)) -> Refused {
    let mut value = fixture("opening/refused_incompatible");
    change(&mut value);
    match serde_json::from_value(value).unwrap() {
        Reply::Refused(refused) => refused,
        Reply::Welcome(_) => unreachable!(),
    }
}

#[test]
fn a_reason_added_later_is_still_a_refusal() {
    assert_eq!(
        refused(|v| v["reason"] = json!("added_later")).reason,
        Reason::Other
    );
}

#[test]
fn a_mismatch_says_which_side_to_update() {
    let host = refused(|v| (v["min"], v["max"]) = (json!(3), json!(4)));
    assert_eq!(host.outdated(1, 2), Some(Side::Phone));
    assert_eq!(host.outdated(5, 5), Some(Side::Computer));
    assert_eq!(host.outdated(2, 3), None);
}
