//! Call history, settings and the phone's contacts, kept as JSON in the
//! app's data folder (`~/Library/Application Support/dev.abin.phonebridge`).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use callaudio::{ConnectionMode, PairedPhone};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::calls::CallRecord;
use crate::contacts::SavedContacts;

const CONTACTS_FILE: &str = "contacts.json";

pub const MAX_HISTORY: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// Bluetooth address of the phone to connect to.
    pub phone_address: Option<String>,
    /// Connect to the phone when the app starts and whenever the link drops.
    pub auto_connect: bool,
    /// Route call audio through the Mac's microphone and speakers.
    pub call_audio: bool,
    /// How the Mac reaches the phone for call audio (over adb).
    pub connection_mode: ConnectionMode,
    /// `ip:port` saved when wireless was set up over the cable.
    pub wifi_address: Option<String>,
    /// A rooted phone reached without adb, through its companion app.
    pub paired_phone: Option<PairedPhone>,
    /// A phone address the user typed.
    pub custom_address: Option<String>,
    /// Mac input device id for call audio; `None` means the system default.
    pub microphone: Option<String>,
    pub speaker: Option<String>,
    /// Mute the phone's own mic while the Mac's audio goes into the call, so
    /// the caller hears only the Mac.
    pub mute_phone_mic: bool,
    /// Keep the phone itself silent while the Mac carries the call.
    pub mute_phone_sound: bool,
    /// Copy the phone's contacts over Bluetooth to show who's calling.
    pub contacts: bool,
    /// Ring on this Mac for incoming calls.
    pub ringtone: bool,
    /// Output device id for the ringtone; `None` means the system default.
    pub ringer_device: Option<String>,
    /// While Bluetooth isn't connected, follow and place calls over call
    /// audio's connection instead.
    pub remote_calls: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            phone_address: None,
            auto_connect: true,
            call_audio: true,
            connection_mode: ConnectionMode::Automatic,
            wifi_address: None,
            paired_phone: None,
            custom_address: None,
            microphone: None,
            speaker: None,
            mute_phone_mic: true,
            mute_phone_sound: true,
            contacts: true,
            ringtone: true,
            ringer_device: None,
            remote_calls: true,
        }
    }
}

pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// This Mac's private key for paired phones.
    pub fn link_key_file(&self) -> PathBuf {
        self.dir.join("link-key.pem")
    }

    pub fn load_settings(&self) -> io::Result<Settings> {
        self.load("settings.json")
    }

    pub fn save_settings(&self, settings: &Settings) -> io::Result<()> {
        self.save("settings.json", settings)
    }

    /// Newest first.
    pub fn load_history(&self) -> io::Result<Vec<CallRecord>> {
        self.load("history.json")
    }

    pub fn save_history(&self, history: &[CallRecord]) -> io::Result<()> {
        self.save("history.json", &history[..history.len().min(MAX_HISTORY)])
    }

    pub fn load_contacts(&self) -> io::Result<SavedContacts> {
        self.load(CONTACTS_FILE)
    }

    pub fn save_contacts(&self, contacts: &SavedContacts) -> io::Result<()> {
        self.save(CONTACTS_FILE, contacts)
    }

    /// Deletes the saved contacts; having none saved is fine.
    pub fn remove_contacts(&self) -> io::Result<()> {
        match fs::remove_file(self.dir.join(CONTACTS_FILE)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }

    /// A missing file means "nothing saved yet"; a corrupt one is an error so
    /// the caller can tell the user instead of silently starting over.
    fn load<T: DeserializeOwned + Default>(&self, name: &str) -> io::Result<T> {
        match fs::read(self.dir.join(name)) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("{name}: {e}"))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(T::default()),
            Err(e) => Err(e),
        }
    }

    /// Writes to a temporary file first so a crash can't leave half a file.
    fn save<T: Serialize + ?Sized>(&self, name: &str, value: &T) -> io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        let bytes = serde_json::to_vec_pretty(value).map_err(io::Error::other)?;
        let target = self.dir.join(name);
        let temporary = temporary_path(&target);
        fs::write(&temporary, bytes)?;
        fs::rename(&temporary, &target)
    }
}

fn temporary_path(target: &Path) -> PathBuf {
    let mut name = target.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    target.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calls::CallOutcome;
    use hfp::CallDirection;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn scratch_store(label: &str) -> Store {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "phonebridge-test-{label}-{}-{nanos}",
            std::process::id()
        ));
        Store::new(dir)
    }

    fn record(n: u64) -> CallRecord {
        CallRecord {
            number: Some(format!("+91{n:010}")),
            name: None,
            direction: CallDirection::Incoming,
            outcome: CallOutcome::Missed,
            started_at_ms: n,
            duration_secs: 0,
        }
    }

    #[test]
    fn missing_files_give_defaults() {
        let store = scratch_store("defaults");
        assert_eq!(store.load_settings().unwrap(), Settings::default());
        assert!(store.load_history().unwrap().is_empty());
        assert!(Settings::default().auto_connect);
    }

    #[test]
    fn settings_and_history_round_trip() {
        let store = scratch_store("round-trip");
        let settings = Settings {
            phone_address: Some("00-11-22-33-44-55".into()),
            auto_connect: false,
            connection_mode: ConnectionMode::Tailscale,
            custom_address: Some("192.0.2.10:5555".into()),
            paired_phone: Some(PairedPhone { name: "SM-S948N".into(), fingerprint: "ABCD".into() }),
            ..Settings::default()
        };
        store.save_settings(&settings).unwrap();
        assert_eq!(store.load_settings().unwrap(), settings);

        let history = vec![record(2), record(1)];
        store.save_history(&history).unwrap();
        assert_eq!(store.load_history().unwrap(), history);
        fs::remove_dir_all(&store.dir).unwrap();
    }

    #[test]
    fn settings_from_before_call_audio_still_load() {
        let store = scratch_store("old-settings");
        fs::create_dir_all(&store.dir).unwrap();
        fs::write(
            store.dir.join("settings.json"),
            br#"{ "phoneAddress": "00-11-22-33-44-55", "autoConnect": false }"#,
        )
        .unwrap();
        let settings = store.load_settings().unwrap();
        assert_eq!(settings.phone_address.as_deref(), Some("00-11-22-33-44-55"));
        assert!(!settings.auto_connect);
        assert!(settings.call_audio);
        assert!(settings.contacts);
        assert!(settings.ringtone);
        assert_eq!(settings.ringer_device, None);
        assert!(settings.remote_calls);
        assert_eq!(settings.connection_mode, ConnectionMode::Automatic);
        assert_eq!(settings.paired_phone, None);
        fs::remove_dir_all(&store.dir).unwrap();
    }

    #[test]
    fn contacts_round_trip_and_removal() {
        let store = scratch_store("contacts");
        assert_eq!(store.load_contacts().unwrap(), SavedContacts::default());
        let saved = SavedContacts {
            phone_address: Some("00-11-22-33-44-55".into()),
            synced_at_ms: Some(1_700_000_000_000),
            contacts: vec![phonebook::Contact {
                name: "Asha Kumar".into(),
                numbers: vec![phonebook::ContactNumber {
                    number: "+91 98123 45678".into(),
                    label: Some("Mobile".into()),
                }],
            }],
        };
        store.save_contacts(&saved).unwrap();
        assert_eq!(store.load_contacts().unwrap(), saved);
        store.remove_contacts().unwrap();
        store.remove_contacts().unwrap();
        assert_eq!(store.load_contacts().unwrap(), SavedContacts::default());
        fs::remove_dir_all(&store.dir).unwrap();
    }

    #[test]
    fn history_is_capped() {
        let store = scratch_store("cap");
        let history: Vec<_> = (0..(MAX_HISTORY as u64 + 20)).map(record).collect();
        store.save_history(&history).unwrap();
        assert_eq!(store.load_history().unwrap().len(), MAX_HISTORY);
        fs::remove_dir_all(&store.dir).unwrap();
    }

    #[test]
    fn corrupt_file_is_reported() {
        let store = scratch_store("corrupt");
        fs::create_dir_all(&store.dir).unwrap();
        fs::write(store.dir.join("history.json"), b"{not json").unwrap();
        let error = store.load_history().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        fs::remove_dir_all(&store.dir).unwrap();
    }
}
