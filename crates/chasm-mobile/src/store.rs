//! What outlives chasmd: the computer's key, its phones, the networks it
//! trusts and whether access is on.
//!
//! Neither file is ever replaced because it can't be read. A new key would
//! strand every paired phone, and default settings would forget them.

use std::fs;
use std::io::{self, Write};
use std::num::NonZeroU16;
use std::path::Path;

use chasm_core::os;
use chasm_mobile_protocol::link::{hex, parse_key};
use chasm_mobile_protocol::wire::{Key, Keypair};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::network::Network;
use crate::status::Problem;

pub(crate) const KEY: &str = "mobile-host-key";
pub(crate) const SAVED: &str = "mobile.json";
/// The format of [`SAVED`]. Raise it for a change an older build would
/// misread.
const VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum State {
    Off,
    /// On until this time, unless a phone pairs first.
    SettingUp {
        until_ms: i64,
    },
    On,
    Paused,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Device {
    #[serde(serialize_with = "write_key", deserialize_with = "read_key")]
    pub key: Key,
    pub name: String,
    pub app: String,
    pub app_version: String,
    pub last_connected_ms: i64,
    /// Kept, so that the phone can be told.
    pub revoked: bool,
}

fn write_key<S: Serializer>(key: &Key, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&hex(key))
}

fn read_key<'de, D: Deserializer<'de>>(d: D) -> Result<Key, D::Error> {
    parse_key(&String::deserialize(d)?).ok_or_else(|| serde::de::Error::custom("not a key"))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Saved {
    version: u32,
    pub state: State,
    pub port: Option<NonZeroU16>,
    pub devices: Vec<Device>,
    pub trusted: Vec<Network>,
}

impl Default for Saved {
    fn default() -> Self {
        Self {
            version: VERSION,
            state: State::Off,
            port: None,
            devices: Vec::new(),
            trusted: Vec::new(),
        }
    }
}

impl Saved {
    /// Without a file, access was never turned on.
    pub fn load(dir: &Path) -> Result<Self, Problem> {
        #[derive(Deserialize)]
        struct Format {
            version: u32,
        }
        let path = dir.join(SAVED);
        let Some(text) = read(&path)? else {
            return Ok(Self::default());
        };
        let damaged = |_| Problem::SettingsDamaged {
            path: path.display().to_string(),
        };
        let format: Format = serde_json::from_slice(&text).map_err(damaged)?;
        if format.version > VERSION {
            return Err(Problem::SettingsNewer {
                path: path.display().to_string(),
            });
        }
        serde_json::from_slice(&text).map_err(damaged)
    }

    pub fn save(&self, dir: &Path) -> io::Result<()> {
        write(dir, SAVED, &serde_json::to_vec_pretty(self)?)
    }

    /// Whether any phone may connect.
    pub fn paired(&self) -> bool {
        self.devices.iter().any(|d| !d.revoked)
    }
}

/// The computer's key. `None` if there is none and `saved` never needed one.
pub(crate) fn load_key(dir: &Path, saved: &Saved) -> Result<Option<Keypair>, Problem> {
    let path = dir.join(KEY);
    let shown = || path.display().to_string();
    match read(&path)? {
        Some(text) => std::str::from_utf8(&text)
            .ok()
            .and_then(|t| parse_key(t.trim()))
            .map(|private| Some(Keypair::from_private(private)))
            .ok_or_else(|| Problem::KeyDamaged { path: shown() }),
        None if saved.devices.is_empty() => Ok(None),
        None => Err(Problem::KeyMissing { path: shown() }),
    }
}

pub(crate) fn create_key(dir: &Path) -> io::Result<Keypair> {
    let key = Keypair::generate();
    write(dir, KEY, format!("{}\n", hex(&key.private)).as_bytes())?;
    Ok(key)
}

fn read(path: &Path) -> Result<Option<Vec<u8>>, Problem> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Problem::Unreadable {
            path: path.display().to_string(),
            why: e.to_string(),
        }),
    }
}

/// Replaces a file in one step, readable only by the user.
fn write(dir: &Path, name: &str, body: &[u8]) -> io::Result<()> {
    os::private_dir().recursive(true).create(dir)?;
    let tmp = dir.join(format!("{name}.tmp"));
    // One left by a crash may have other permissions.
    match fs::remove_file(&tmp) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut file = os::private_file().write(true).create_new(true).open(&tmp)?;
    file.write_all(body)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, dir.join(name))?;
    os::sync_dir(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreadable_settings_are_reported_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Saved::load(dir.path()), Ok(Saved::default()));
        for (text, newer) in [
            ("", false),
            ("{}", false),
            (r#"{"version":1,"state":"sideways"}"#, false),
            (r#"{"version":2,"anything":true}"#, true),
        ] {
            fs::write(dir.path().join(SAVED), text).unwrap();
            let found = Saved::load(dir.path()).unwrap_err();
            assert_eq!(matches!(found, Problem::SettingsNewer { .. }), newer);
            assert_eq!(matches!(found, Problem::SettingsDamaged { .. }), !newer);
            assert_eq!(fs::read_to_string(dir.path().join(SAVED)).unwrap(), text);
        }
    }

    /// Installed builds have written this. It must stay readable.
    #[test]
    fn version_1_stays_readable() {
        let dir = tempfile::tempdir().unwrap();
        let text = r#"{
            "version": 1,
            "state": {"setting_up": {"until_ms": 5}},
            "port": 41000,
            "devices": [{
                "key": "0101010101010101010101010101010101010101010101010101010101010101",
                "name": "Phone", "app": "Chasm", "app_version": "1.0",
                "last_connected_ms": 7, "revoked": true
            }],
            "trusted": [{"router": "02:00:00:00:00:01", "subnet": "192.168.1.0/24"}]
        }"#;
        fs::write(dir.path().join(SAVED), text).unwrap();
        let saved = Saved::load(dir.path()).unwrap();
        assert_eq!(saved.state, State::SettingUp { until_ms: 5 });
        assert_eq!(saved.port, NonZeroU16::new(41000));
        assert_eq!(saved.devices[0].key, [1; 32]);
        assert!(!saved.paired());
        assert_eq!(saved.trusted[0].subnet, "192.168.1.0/24");
        saved.save(dir.path()).unwrap();
        assert_eq!(Saved::load(dir.path()), Ok(saved));
    }

    #[test]
    fn a_key_is_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let mut saved = Saved::default();
        assert!(load_key(dir.path(), &saved).unwrap().is_none());
        let key = create_key(dir.path()).unwrap();
        let again = load_key(dir.path(), &saved).unwrap().unwrap();
        assert_eq!(again.public, key.public);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir.path().join(KEY)).unwrap().permissions();
            assert_eq!(mode.mode() & 0o777, 0o600);
        }

        fs::write(dir.path().join(KEY), "nonsense").unwrap();
        let damaged = load_key(dir.path(), &saved);
        assert!(matches!(damaged, Err(Problem::KeyDamaged { .. })));

        fs::remove_file(dir.path().join(KEY)).unwrap();
        // Even a revoked phone still knows the old key.
        saved.devices.push(Device {
            key: [1; 32],
            name: String::new(),
            app: String::new(),
            app_version: String::new(),
            last_connected_ms: 0,
            revoked: true,
        });
        let missing = load_key(dir.path(), &saved);
        assert!(matches!(missing, Err(Problem::KeyMissing { .. })));
    }
}
