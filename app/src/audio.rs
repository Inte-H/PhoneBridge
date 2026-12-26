//! Runs call audio (crates/callaudio): started for calls the phone
//! reports over Bluetooth, or by hand from the window.

use std::time::Duration;

use std::path::Path;

use callaudio::{
    Adb, ConnectionMode, ConnectionPrefs, PairedLink, PhoneCommand, Session, SessionConfig, SessionEvent,
};
use serde::{Deserialize, Serialize};

use crate::store::Settings;

pub const ADB_MISSING: &str = "adb isn't installed on this Mac. Install Android's platform tools \
                               (brew install android-platform-tools), then try again.";
const MAX_DEVICE_ID: usize = 512;

/// The call-audio part of the settings, as the window edits it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioSettings {
    pub enabled: bool,
    pub connection_mode: ConnectionMode,
    pub custom_address: Option<String>,
    /// Found by wireless set-up; shown in the window but not edited there.
    #[serde(default)]
    pub wifi_address: Option<String>,
    /// The phone paired for connecting without adb; not edited there either.
    #[serde(default)]
    pub paired_phone: Option<String>,
    pub microphone: Option<String>,
    pub speaker: Option<String>,
    pub mute_phone_mic: bool,
    #[serde(default = "on")]
    pub mute_phone_sound: bool,
    /// Ring on this Mac for incoming calls, on `ringer_device`.
    #[serde(default = "on")]
    pub ringtone: bool,
    #[serde(default)]
    pub ringer_device: Option<String>,
    /// Follow and place calls over this connection while Bluetooth isn't connected.
    #[serde(default = "on")]
    pub remote_calls: bool,
}

/// Settings a window from before they existed doesn't send stay on.
fn on() -> bool {
    true
}

impl AudioSettings {
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            enabled: settings.call_audio,
            connection_mode: settings.connection_mode,
            custom_address: settings.custom_address.clone(),
            wifi_address: settings.wifi_address.clone(),
            paired_phone: settings.paired_phone.as_ref().map(|phone| phone.name.clone()),
            microphone: settings.microphone.clone(),
            speaker: settings.speaker.clone(),
            mute_phone_mic: settings.mute_phone_mic,
            mute_phone_sound: settings.mute_phone_sound,
            ringtone: settings.ringtone,
            ringer_device: settings.ringer_device.clone(),
            remote_calls: settings.remote_calls,
        }
    }

    /// Checks what the window sent: a typed address must be a host and
    /// port, and an empty device id means the system default.
    pub fn validated(mut self) -> Result<Self, String> {
        self.custom_address = match self.custom_address.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(typed) => Some(callaudio::normalize_address(typed)?),
        };
        for id in [&mut self.microphone, &mut self.speaker, &mut self.ringer_device] {
            if id.as_deref().is_some_and(str::is_empty) {
                *id = None;
            }
            if id.as_deref().is_some_and(|value| value.len() > MAX_DEVICE_ID) {
                return Err("That audio device isn't valid.".to_owned());
            }
        }
        Ok(self)
    }

    /// A running session reconnects to pick up these changes.
    pub fn differs_for_session(&self, settings: &Settings) -> bool {
        self.connection_mode != settings.connection_mode
            || self.custom_address != settings.custom_address
            || self.microphone != settings.microphone
            || self.speaker != settings.speaker
            || self.mute_phone_mic != settings.mute_phone_mic
            || self.mute_phone_sound != settings.mute_phone_sound
    }

    pub fn apply_to(self, settings: &mut Settings) {
        settings.call_audio = self.enabled;
        settings.connection_mode = self.connection_mode;
        settings.custom_address = self.custom_address;
        settings.microphone = self.microphone;
        settings.speaker = self.speaker;
        settings.mute_phone_mic = self.mute_phone_mic;
        settings.mute_phone_sound = self.mute_phone_sound;
        settings.ringtone = self.ringtone;
        settings.ringer_device = self.ringer_device;
        settings.remote_calls = self.remote_calls;
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum AudioState {
    #[default]
    Off,
    Connecting {
        step: String,
    },
    /// Connected to the phone, waiting for the call's audio.
    Ready {
        via: String,
    },
    Live {
        via: String,
    },
    Failed {
        message: String,
    },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CallAudioView {
    pub enabled: bool,
    pub state: AudioState,
    pub warning: Option<String>,
    /// The call screen's Mute button is on.
    pub mic_muted: bool,
}

pub fn locate_adb() -> Result<Adb, String> {
    Adb::locate(None).ok_or_else(|| ADB_MISSING.to_owned())
}

pub fn connection_prefs(settings: &Settings) -> ConnectionPrefs {
    ConnectionPrefs {
        mode: settings.connection_mode,
        wifi_address: settings.wifi_address.clone(),
        custom_address: settings.custom_address.clone(),
    }
}

pub fn paired_link(settings: &Settings, key_file: &Path) -> Option<PairedLink> {
    let phone = settings.paired_phone.clone()?;
    (settings.connection_mode == ConnectionMode::Automatic)
        .then(|| PairedLink { phone, key_file: key_file.to_owned() })
}

/// A line for the window's log, and whether it is a problem.
pub struct Note {
    pub message: String,
    pub problem: bool,
}

/// How long to wait before each try at reconnecting call audio that dropped.
const RECONNECT_DELAYS: [Duration; 5] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
    Duration::from_secs(15),
];

/// Call audio that dropped is worth reconnecting while it is turned on and
/// either was started by hand or the call it was started for is still going.
pub fn worth_reconnecting(enabled: bool, started_by_call: bool, call_in_progress: bool) -> bool {
    enabled && (!started_by_call || call_in_progress)
}

#[derive(Default)]
pub struct CallAudio {
    session: Option<Session>,
    /// Bumped on every start and stop, so late events from an old session are ignored.
    generation: u64,
    state: AudioState,
    warning: Option<String>,
    started_by_call: bool,
    /// Tries since call audio last reached the phone.
    reconnects: usize,
}

impl CallAudio {
    pub fn view(&self, enabled: bool) -> CallAudioView {
        CallAudioView {
            enabled,
            state: self.state.clone(),
            warning: self.warning.clone(),
            mic_muted: self.session.as_ref().is_some_and(Session::is_muted),
        }
    }

    /// The Mute button; it applies only while a call's audio is on this Mac.
    pub fn set_microphone_muted(&mut self, muted: bool) -> Result<(), String> {
        match (&self.session, &self.state) {
            (Some(session), AudioState::Live { .. }) => {
                session.set_muted(muted);
                Ok(())
            }
            _ => Err("Mute works while the call's audio is on this Mac.".to_owned()),
        }
    }

    pub fn is_running(&self) -> bool {
        self.session.is_some()
    }

    /// A call's audio is going through the Mac right now.
    pub fn is_live(&self) -> bool {
        matches!(self.state, AudioState::Live { .. })
    }

    /// The phone's helper is reachable: ready for a call, or carrying one.
    pub fn is_connected(&self) -> bool {
        self.session.is_some() && matches!(self.state, AudioState::Ready { .. } | AudioState::Live { .. })
    }

    /// How the Mac reaches the phone right now, such as "Tailscale (same network)".
    pub fn route(&self) -> Option<&str> {
        match &self.state {
            AudioState::Ready { via } | AudioState::Live { via } if self.session.is_some() => Some(via),
            _ => None,
        }
    }

    /// Hands a call command to the phone's helper, when one is connected.
    pub fn send(&self, command: PhoneCommand) -> Result<(), String> {
        match &self.session {
            Some(session) if self.is_connected() => session.send(command),
            _ => Err("The phone isn't connected.".to_owned()),
        }
    }

    /// A reconnect is scheduled and hasn't run yet.
    pub fn is_reconnecting(&self) -> bool {
        self.session.is_none() && self.reconnects > 0 && matches!(self.state, AudioState::Connecting { .. })
    }

    /// Started because of a call (rather than by hand), so it ends with the call.
    pub fn follows_call(&self) -> bool {
        self.session.is_some() && self.started_by_call
    }

    /// Whether the last session was started for a call, even after it stopped.
    pub fn started_by_call(&self) -> bool {
        self.started_by_call
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The wait before the next reconnect, shown in the window, or `None`
    /// once the tries are used up and it stays off until started again.
    pub fn next_reconnect(&mut self) -> Option<Duration> {
        let delay = RECONNECT_DELAYS.get(self.reconnects).copied()?;
        self.reconnects += 1;
        if let AudioState::Failed { message } = &self.state {
            self.warning = Some(message.clone());
        }
        self.state = AudioState::Connecting {
            step: format!("Call audio dropped; reconnecting in {} s…", delay.as_secs()),
        };
        Some(delay)
    }

    /// A fresh start, by hand or for a new call, gets all its tries back.
    pub fn reset_reconnects(&mut self) {
        self.reconnects = 0;
    }

    /// `on_event` must hand the events to the main thread; each carries the
    /// generation it belongs to.
    pub fn start(
        &mut self,
        settings: &Settings,
        key_file: &Path,
        by_call: bool,
        on_event: impl Fn(u64, SessionEvent) + Send + Sync + 'static,
    ) -> Result<(), String> {
        if self.session.is_some() {
            return Ok(());
        }
        let adb = locate_adb();
        let paired = paired_link(settings, key_file);
        if let (Err(message), None) = (&adb, &paired) {
            self.state = AudioState::Failed { message: message.clone() };
            return Err(message.clone());
        }
        self.generation += 1;
        let generation = self.generation;
        self.state = AudioState::Connecting { step: "Starting call audio…".to_owned() };
        self.warning = None;
        self.started_by_call = by_call;
        let config = SessionConfig {
            adb,
            paired,
            prefs: connection_prefs(settings),
            microphone: settings.microphone.clone(),
            speaker: settings.speaker.clone(),
            mute_phone_mic: settings.mute_phone_mic,
            mute_phone_sound: settings.mute_phone_sound,
        };
        self.session = Some(Session::start(config, move |event| on_event(generation, event)));
        Ok(())
    }

    /// Stops without blocking: the phone helper can take a moment to exit.
    pub fn stop(&mut self) {
        self.generation += 1;
        self.state = AudioState::Off;
        self.warning = None;
        if let Some(session) = self.session.take() {
            let spawned = std::thread::Builder::new()
                .name("call-audio-stop".into())
                .spawn(move || session.stop());
            if let Err(error) = spawned {
                log::error!("logName=callAudioStopThreadFailed, error={error}");
            }
        }
    }

    pub fn apply(&mut self, generation: u64, event: SessionEvent) -> Option<Note> {
        if generation != self.generation {
            return None;
        }
        let note = |message: String, problem: bool| Some(Note { message, problem });
        match event {
            SessionEvent::Connecting { step } => {
                self.state = AudioState::Connecting { step: step.clone() };
                note(step, false)
            }
            SessionEvent::Ready { via } => {
                self.reconnects = 0;
                self.state = AudioState::Ready { via: via.label().to_owned() };
                note(format!("Call audio is ready over {}", via.label()), false)
            }
            SessionEvent::Live { via } => {
                self.reconnects = 0;
                self.state = AudioState::Live { via: via.label().to_owned() };
                note(format!("Call audio is on this Mac, over {}", via.label()), false)
            }
            SessionEvent::Warning { message } => {
                self.warning = Some(message.clone());
                note(message, true)
            }
            SessionEvent::Notice { message } => note(message, false),
            // The service follows these itself, as calls rather than audio.
            SessionEvent::Calls(_) => None,
            SessionEvent::Stopped { error } => {
                // The session thread has finished, so dropping it doesn't wait.
                self.session = None;
                match error {
                    Some(message) => {
                        self.state = AudioState::Failed { message: message.clone() };
                        note(message, true)
                    }
                    None => {
                        self.state = AudioState::Off;
                        note("Call audio stopped".to_owned(), false)
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use callaudio::Via;

    #[test]
    fn ignores_events_from_old_sessions() {
        let mut audio = CallAudio { generation: 3, ..CallAudio::default() };
        assert!(audio.apply(2, SessionEvent::Ready { via: Via::Usb }).is_none());
        assert_eq!(audio.state, AudioState::Off);
    }

    #[test]
    fn follows_session_events() {
        let mut audio = CallAudio { generation: 1, ..CallAudio::default() };
        audio.apply(1, SessionEvent::Ready { via: Via::TailscaleLocal });
        assert_eq!(audio.state, AudioState::Ready { via: "Tailscale (same network)".into() });
        let live = audio.apply(1, SessionEvent::Live { via: Via::TailscaleRelay }).unwrap();
        assert!(live.message.contains("Tailscale (relayed)") && !live.problem);
        assert_eq!(audio.state, AudioState::Live { via: "Tailscale (relayed)".into() });

        let warning = audio
            .apply(1, SessionEvent::Warning { message: "Speaker problem".into() })
            .unwrap();
        assert!(warning.problem);
        assert_eq!(audio.view(true).warning.as_deref(), Some("Speaker problem"));

        audio.apply(1, SessionEvent::Stopped { error: Some("No phone on USB".into()) });
        assert_eq!(audio.state, AudioState::Failed { message: "No phone on USB".into() });
        assert!(!audio.is_running());
    }

    #[test]
    fn ringtone_settings_save_without_reconnecting_call_audio() {
        let mut settings = Settings::default();
        let change = AudioSettings { ringtone: false, ringer_device: Some("speakers".into()), ..chosen() };
        assert!(!change.differs_for_session(&settings), "the ringer has nothing to do with the link");
        change.apply_to(&mut settings);
        assert!(!settings.ringtone);
        assert_eq!(settings.ringer_device.as_deref(), Some("speakers"));
        let blank = AudioSettings { ringer_device: Some(String::new()), ..chosen() }.validated().unwrap();
        assert_eq!(blank.ringer_device, None, "an empty id means the system default");
    }

    #[test]
    fn older_windows_leave_newer_settings_on() {
        let sent = r#"{"enabled": true, "connectionMode": "automatic", "customAddress": null,
                       "microphone": null, "speaker": null, "mutePhoneMic": false}"#;
        let settings: AudioSettings = serde_json::from_str(sent).unwrap();
        assert!(settings.ringtone);
        assert!(settings.mute_phone_sound);
        assert_eq!(settings.ringer_device, None);
    }

    #[test]
    fn call_commands_need_a_connected_helper() {
        let mut audio = CallAudio { generation: 1, ..CallAudio::default() };
        assert!(audio.send(PhoneCommand::Answer).unwrap_err().contains("isn't connected"));
        audio.apply(1, SessionEvent::Ready { via: Via::TailscaleLocal });
        assert!(!audio.is_connected(), "a state without a running session isn't a connection");
        assert_eq!(audio.route(), None);
        assert!(audio.send(PhoneCommand::Dial("+919812345678".into())).is_err());
    }

    #[test]
    fn a_scheduled_reconnect_counts_as_reconnecting() {
        let mut audio = CallAudio { generation: 1, ..CallAudio::default() };
        assert!(!audio.is_reconnecting());
        audio.apply(1, SessionEvent::Stopped { error: Some("The audio link broke".into()) });
        audio.next_reconnect();
        assert!(audio.is_reconnecting());
        audio.stop();
        assert!(!audio.is_reconnecting(), "stopping by hand cancels it");
    }

    #[test]
    fn live_only_while_a_call_is_on_the_mac() {
        let mut audio = CallAudio { generation: 1, ..CallAudio::default() };
        assert!(!audio.is_live());
        audio.apply(1, SessionEvent::Live { via: Via::Usb });
        assert!(audio.is_live());
        audio.apply(1, SessionEvent::Ready { via: Via::Usb });
        assert!(!audio.is_live());
    }

    #[test]
    fn reconnects_back_off_and_then_stop() {
        let mut audio = CallAudio::default();
        let waits: Vec<u64> = std::iter::from_fn(|| audio.next_reconnect().map(|d| d.as_secs())).collect();
        assert_eq!(waits, vec![1, 2, 4, 8, 15]);
        assert!(audio.next_reconnect().is_none(), "gives up after the last try");
        audio.reset_reconnects();
        assert_eq!(audio.next_reconnect(), Some(Duration::from_secs(1)), "a fresh start gets its tries back");
    }

    #[test]
    fn reaching_the_phone_again_resets_the_tries() {
        let mut audio = CallAudio { generation: 1, ..CallAudio::default() };
        audio.next_reconnect();
        audio.next_reconnect();
        audio.apply(1, SessionEvent::Ready { via: Via::TailscaleLocal });
        assert_eq!(audio.next_reconnect(), Some(Duration::from_secs(1)));
    }

    #[test]
    fn a_drop_keeps_its_reason_while_reconnecting() {
        let mut audio = CallAudio { generation: 1, ..CallAudio::default() };
        audio.apply(1, SessionEvent::Stopped { error: Some("The audio link broke".into()) });
        audio.next_reconnect();
        let view = audio.view(true);
        assert!(matches!(&view.state, AudioState::Connecting { step } if step.contains("reconnecting in 1 s")));
        assert_eq!(view.warning.as_deref(), Some("The audio link broke"));
    }

    #[test]
    fn reconnects_only_while_still_wanted() {
        assert!(worth_reconnecting(true, false, false), "started by hand: keep it ready");
        assert!(worth_reconnecting(true, true, true), "the call is still going");
        assert!(!worth_reconnecting(true, true, false), "the call it was for has ended");
        assert!(!worth_reconnecting(false, false, true), "call audio was turned off");
    }

    #[test]
    fn helper_notes_go_to_the_log_without_warning() {
        let mut audio = CallAudio { generation: 1, ..CallAudio::default() };
        let note = audio.apply(1, SessionEvent::Notice { message: "uplink reopened".into() }).unwrap();
        assert!(!note.problem);
        assert_eq!(audio.view(true).warning, None);
    }

    #[test]
    fn mute_needs_live_call_audio() {
        let mut audio = CallAudio { generation: 1, ..CallAudio::default() };
        assert!(audio.set_microphone_muted(true).unwrap_err().contains("call's audio"));
        audio.apply(1, SessionEvent::Live { via: Via::Usb });
        assert!(audio.set_microphone_muted(true).is_err(), "no session is running");
        assert!(!audio.view(true).mic_muted);
    }

    fn chosen() -> AudioSettings {
        AudioSettings::from_settings(&Settings::default())
    }

    #[test]
    fn validates_typed_addresses_and_devices() {
        let typed = AudioSettings { custom_address: Some(" 100.101.102.103 ".into()), ..chosen() };
        assert_eq!(typed.validated().unwrap().custom_address.as_deref(), Some("100.101.102.103:5555"));
        let blank = AudioSettings { custom_address: Some("  ".into()), microphone: Some(String::new()), ..chosen() };
        let blank = blank.validated().unwrap();
        assert_eq!((blank.custom_address, blank.microphone), (None, None));
        assert!(AudioSettings { custom_address: Some("a b".into()), ..chosen() }.validated().is_err());
        assert!(AudioSettings { speaker: Some("x".repeat(600)), ..chosen() }.validated().is_err());
    }

    #[test]
    fn applying_keeps_the_saved_wifi_address() {
        let mut settings = Settings { wifi_address: Some("192.168.1.20:5555".into()), ..Settings::default() };
        let change = AudioSettings {
            enabled: false,
            connection_mode: ConnectionMode::Tailscale,
            wifi_address: None,
            ..chosen()
        };
        assert!(change.differs_for_session(&settings));
        change.apply_to(&mut settings);
        assert!(!settings.call_audio);
        assert_eq!(settings.connection_mode, ConnectionMode::Tailscale);
        assert_eq!(settings.wifi_address.as_deref(), Some("192.168.1.20:5555"));
        assert!(!AudioSettings::from_settings(&settings).differs_for_session(&settings));
    }

    #[test]
    fn connection_prefs_come_from_settings() {
        let settings = Settings {
            connection_mode: callaudio::ConnectionMode::Hotspot,
            wifi_address: Some("192.168.1.20:5555".into()),
            ..Settings::default()
        };
        let prefs = connection_prefs(&settings);
        assert_eq!(prefs.mode, callaudio::ConnectionMode::Hotspot);
        assert_eq!(prefs.wifi_address.as_deref(), Some("192.168.1.20:5555"));
    }
}
