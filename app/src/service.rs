//! Owns the hands-free link to the phone: connects and reconnects, turns
//! Bluetooth events into call state, and carries out the window's commands.

use std::collections::VecDeque;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use callaudio::{CallReport, PhoneCommand, Ringer, Tone};
use hfp::CallDirection;
use hfp::{io_return_hex, CallSetup, HandsFree, HfpError, HfpEvent, PhoneInfo, IO_RETURN_UNSUPPORTED};
use objc2::MainThreadMarker;
use phonebook::{Contact, PullResult};
use tauri::{AppHandle, Emitter, Manager, UserAttentionType};
use tauri_plugin_notification::NotificationExt;

use crate::audio::{self, AudioSettings, CallAudio};
use crate::calls::{CallOutcome, CallPhase, CallRecord, CallTracker};
use crate::contacts::{Contacts, Synced};
use crate::main_thread;
use crate::remote;
use crate::state::{LinkStatus, LogLevel, LogLine, Snapshot};
use crate::store::{Settings, Store, MAX_HISTORY};
use crate::window::show_main_window;

/// bluetoothd accepts connections only once its "powered on" state has
/// reached this process, which takes a moment after the first IOBluetooth call.
const STARTUP_DELAY: Duration = Duration::from_secs(2);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const FIRST_RETRY: Duration = Duration::from_secs(5);
const MAX_RETRY: Duration = Duration::from_secs(60);
/// Caller ID arrives just after the ring starts; wait for it before notifying.
const CALLER_ID_GRACE: Duration = Duration::from_millis(1500);
const MAX_LOG_LINES: usize = 400;
/// Contacts sync a moment after connecting, once the hands-free link has settled.
const CONTACTS_DELAY: Duration = Duration::from_secs(3);
/// Long enough to answer the phone's "share contacts?" prompt.
const CONTACTS_TIMEOUT: Duration = Duration::from_secs(120);
const CONTACTS_TIMEOUT_MESSAGE: &str =
    "The phone didn't send its contacts in time. If it asked whether to share them, allow it, then sync again.";
/// Settings' "Play ringtone" plays about one round of the ring.
const PREVIEW_LENGTH: Duration = Duration::from_millis(3200);
/// macOS's own notification sound.
const NOTIFICATION_SOUND: &str = "NSUserNotificationDefaultSoundName";

pub const STATE_EVENT: &str = "phone-state";
pub const LOG_EVENT: &str = "phone-log";
pub const HISTORY_EVENT: &str = "history-changed";
pub const CONTACTS_EVENT: &str = "contacts-changed";

const NO_PHONE_MESSAGE: &str =
    "No paired phone. Pair your phone with this Mac in System Settings > Bluetooth.";

pub struct PhoneService {
    app: AppHandle,
    mtm: MainThreadMarker,
    store: Store,
    settings: Settings,
    history: Vec<CallRecord>,
    phones: Vec<PhoneInfo>,
    link: Option<HandsFree>,
    status: LinkStatus,
    /// Bumped for every connection attempt, so timers and callbacks that
    /// belong to an older link are ignored.
    attempt: u64,
    wants_link: bool,
    retry_delay: Duration,
    retry_at_ms: Option<u64>,
    operator: Option<String>,
    own_number: Option<String>,
    tracker: CallTracker,
    audio_on_mac: bool,
    audio_supported: Option<bool>,
    log: VecDeque<LogLine>,
    started: bool,
    call_audio: CallAudio,
    /// The call (by start time) call audio was last started for, so a call
    /// whose audio failed to start isn't retried on every Bluetooth update.
    call_audio_for: Option<u64>,
    contacts: Contacts,
    /// The ring or call-waiting tone playing now.
    ringer: Option<(Tone, Ringer)>,
    /// The call (by start time) the user answered or declined from the Mac,
    /// so the ring doesn't start again before the phone catches up.
    ring_silenced_for: Option<u64>,
    /// A ringtone played from Settings, and which press it belongs to.
    preview: Option<Ringer>,
    preview_generation: u64,
    /// The phone helper's latest report on the calls.
    remote: CallReport,
    /// Call audio was started because Bluetooth is down, to carry calls; it
    /// stops again when Bluetooth is back.
    remote_session: bool,
}

impl PhoneService {
    pub fn new(app: AppHandle, mtm: MainThreadMarker, store: Store) -> Self {
        let mut service = Self {
            app,
            mtm,
            store,
            settings: Settings::default(),
            history: Vec::new(),
            phones: Vec::new(),
            link: None,
            status: LinkStatus::Disconnected,
            attempt: 0,
            wants_link: false,
            retry_delay: FIRST_RETRY,
            retry_at_ms: None,
            operator: None,
            own_number: None,
            tracker: CallTracker::default(),
            audio_on_mac: false,
            audio_supported: None,
            log: VecDeque::new(),
            started: false,
            call_audio: CallAudio::default(),
            call_audio_for: None,
            contacts: Contacts::default(),
            ringer: None,
            ring_silenced_for: None,
            preview: None,
            preview_generation: 0,
            remote: CallReport::default(),
            remote_session: false,
        };
        match service.store.load_settings() {
            Ok(settings) => service.settings = settings,
            Err(error) => service.report(
                LogLevel::Error,
                "settingsLoadFailed",
                format!("Couldn't read settings, using defaults: {error}"),
            ),
        }
        match service.store.load_history() {
            Ok(history) => service.history = history,
            Err(error) => service.report(
                LogLevel::Error,
                "historyLoadFailed",
                format!("Couldn't read the call history: {error}"),
            ),
        }
        match service.store.load_contacts() {
            Ok(saved) => service.contacts = Contacts::from_saved(saved),
            Err(error) => service.report(
                LogLevel::Error,
                "contactsLoadFailed",
                format!("Couldn't read the saved contacts; they'll sync again: {error}"),
            ),
        }
        service
    }

    /// Connects to the phone if the user wants that. Called once the window
    /// is up, because the first IOBluetooth call waits for the user to answer
    /// macOS's Bluetooth permission prompt; later calls do nothing.
    pub fn start(&mut self) {
        if self.started {
            return;
        }
        self.started = true;
        self.report(
            LogLevel::Info,
            "appStarted",
            format!("PhoneBridge {} started", env!("CARGO_PKG_VERSION")),
        );
        self.phones = hfp::paired_phones(self.mtm);
        if self.selected_phone().is_none() {
            self.status = LinkStatus::NoPhone;
            self.report(LogLevel::Warn, "noPairedPhone", NO_PHONE_MESSAGE.to_owned());
        } else if self.settings.auto_connect {
            self.wants_link = true;
            let attempt = self.attempt;
            main_thread::after(STARTUP_DELAY, move |service| {
                if service.attempt == attempt && service.wants_link {
                    service.begin_attempt();
                }
            });
        }
        if !self.wants_link {
            self.follow_link_for_remote_calls();
        }
        self.emit_state();
    }

    /// Calls go over call audio's connection while Bluetooth isn't connected.
    fn remote_ready(&self) -> bool {
        self.status != LinkStatus::Connected && self.call_audio.is_connected()
    }

    /// While Bluetooth isn't connected, keeps call audio's connection to the
    /// phone open, so its helper can report calls and place them.
    fn follow_link_for_remote_calls(&mut self) {
        let bluetooth_down = matches!(self.status, LinkStatus::Disconnected | LinkStatus::NoPhone);
        if self.settings.call_audio && self.settings.remote_calls && bluetooth_down {
            if !self.call_audio.is_running() && !self.call_audio.is_reconnecting() {
                self.remote_session = true;
                self.call_audio.reset_reconnects();
                if let Err(message) = self.start_call_audio_session(false) {
                    self.ui_log(LogLevel::Warn, message);
                }
            }
        } else if self.remote_session && self.status != LinkStatus::Connecting {
            // Bluetooth reports the calls again, or this was turned off; a
            // call in progress keeps its audio.
            self.remote_session = false;
            if self.tracker.call().is_none() {
                self.call_audio.stop();
            }
        }
    }

    /// While Bluetooth is down, the helper's reports drive the calls.
    fn on_call_report(&mut self, report: CallReport) {
        let previous = std::mem::replace(&mut self.remote, report);
        if self.status == LinkStatus::Connected {
            return;
        }
        for event in remote::hfp_events(&previous, &self.remote) {
            self.apply_call_event(&event);
        }
        self.emit_state();
    }

    /// After Bluetooth drops mid-call, picks the call up again from the helper.
    fn replay_remote_calls(&mut self) {
        if !self.remote_ready() {
            return;
        }
        let current = self.remote.clone();
        for event in remote::hfp_events(&CallReport::default(), &current) {
            self.apply_call_event(&event);
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        let phone = self.selected_phone();
        Snapshot {
            phones: self.phones.clone(),
            phone_address: phone.map(|p| p.address.clone()),
            phone_name: phone.map(|p| p.name.clone()),
            link: self.status,
            retry_at_ms: self.retry_at_ms,
            indicators: self.connected_link().ok().map(|link| link.indicators()),
            operator: self.operator.clone(),
            own_number: self.own_number.clone(),
            call: self.tracker.call().cloned().map(|mut call| {
                call.name = self.caller_name(call.number.as_deref(), call.name.as_deref());
                call
            }),
            waiting: self.tracker.waiting().cloned().map(|mut waiting| {
                waiting.name = self.caller_name(waiting.number.as_deref(), None);
                waiting
            }),
            audio_on_mac: self.audio_on_mac,
            audio_supported: self.audio_supported,
            auto_connect: self.settings.auto_connect,
            call_audio: self.call_audio.view(self.settings.call_audio),
            contacts: self.contacts.view(self.settings.contacts),
            remote_calls: self.remote_ready().then(|| self.call_audio.route().unwrap_or("Wi-Fi").to_owned()),
        }
    }

    /// Sorted by name; empty while contacts are turned off.
    pub fn contacts(&self) -> Vec<Contact> {
        if self.settings.contacts {
            self.contacts.list()
        } else {
            Vec::new()
        }
    }

    /// A contact added through the phone's New Contact screen was saved there.
    pub fn contact_saved_on_phone(&mut self) {
        self.ui_log(LogLevel::Info, "New contact saved on the phone".to_owned());
        if !self.settings.contacts {
            return;
        }
        if let Ok(address) = self.connected_phone_address() {
            // Failures are reported and shown in Settings by start_contacts_sync.
            self.start_contacts_sync(&address).ok();
        }
    }

    pub fn sync_contacts(&mut self) -> Result<(), String> {
        if !self.settings.contacts {
            return Err("Turn on contacts in Settings first.".to_owned());
        }
        let address = self.connected_phone_address()?;
        self.start_contacts_sync(&address)
    }

    /// Turning contacts off also deletes the copy on this Mac.
    pub fn set_contacts_enabled(&mut self, enabled: bool) -> Result<(), String> {
        self.settings.contacts = enabled;
        self.save_settings()?;
        let mut outcome = Ok(());
        if enabled {
            if let Ok(address) = self.connected_phone_address() {
                // Failures are reported and shown in Settings by start_contacts_sync.
                self.start_contacts_sync(&address).ok();
            }
        } else {
            self.contacts.forget();
            if let Err(error) = self.store.remove_contacts() {
                let message = format!("Couldn't delete the saved contacts: {error}");
                self.report(LogLevel::Error, "contactsRemoveFailed", message.clone());
                outcome = Err(message);
            }
        }
        self.emit(CONTACTS_EVENT, ());
        self.emit(HISTORY_EVENT, ());
        self.emit_state();
        outcome
    }

    pub fn audio_settings(&self) -> AudioSettings {
        AudioSettings::from_settings(&self.settings)
    }

    pub fn connection_prefs(&self) -> callaudio::ConnectionPrefs {
        audio::connection_prefs(&self.settings)
    }

    pub fn paired_link(&self) -> Option<callaudio::PairedLink> {
        audio::paired_link(&self.settings, &self.store.link_key_file())
    }

    pub fn link_key_file(&self) -> std::path::PathBuf {
        self.store.link_key_file()
    }

    pub fn set_paired_phone(&mut self, phone: Option<callaudio::PairedPhone>) -> Result<(), String> {
        self.settings.paired_phone = phone;
        self.save_settings()?;
        // A live call keeps the connection it has.
        if self.call_audio.is_running() && !self.call_audio.is_live() {
            let follows_call = self.call_audio.follows_call();
            self.call_audio.stop();
            if let Err(message) = self.start_call_audio_session(follows_call) {
                log::info!("logName=noRouteAfterPairingChange, message={message:?}");
            }
        }
        self.follow_link_for_remote_calls();
        self.emit_state();
        Ok(())
    }

    pub fn save_audio_settings(&mut self, chosen: AudioSettings) -> Result<(), String> {
        let chosen = chosen.validated()?;
        let reconnect = self.call_audio.is_running() && chosen.differs_for_session(&self.settings);
        chosen.apply_to(&mut self.settings);
        self.save_settings()?;
        self.follow_call_for_ringer();
        if !self.settings.call_audio {
            self.call_audio.stop();
        } else if reconnect {
            let follows_call = self.call_audio.follows_call();
            self.call_audio.stop();
            self.start_call_audio_session(follows_call)?;
        }
        self.follow_link_for_remote_calls();
        self.emit_state();
        Ok(())
    }

    /// Keeps the address `set_up_wireless` found, for the Wi-Fi connection.
    pub fn remember_wifi_address(&mut self, address: Option<String>) -> Result<(), String> {
        self.settings.wifi_address = address;
        self.save_settings()
    }

    /// From the window. Started during a call, it ends with the call;
    /// otherwise it stays ready for every call until stopped.
    pub fn start_call_audio(&mut self) -> Result<(), String> {
        self.call_audio.reset_reconnects();
        self.start_call_audio_session(self.tracker.call().is_some())
    }

    pub fn stop_call_audio(&mut self) {
        self.call_audio.stop();
        self.emit_state();
    }

    pub fn set_microphone_muted(&mut self, muted: bool) -> Result<(), String> {
        self.call_audio.set_microphone_muted(muted)?;
        self.ui_log(LogLevel::Info, if muted { "Microphone muted" } else { "Microphone on" }.to_owned());
        self.emit_state();
        Ok(())
    }

    pub fn on_audio_event(&mut self, generation: u64, event: callaudio::SessionEvent) {
        if let callaudio::SessionEvent::Calls(report) = event {
            if generation == self.call_audio.generation() {
                self.on_call_report(report);
            }
            return;
        }
        let call_over = matches!(event, callaudio::SessionEvent::Ready { .. }) && self.tracker.call().is_none();
        let dropped = matches!(event, callaudio::SessionEvent::Stopped { error: Some(_) });
        let Some(note) = self.call_audio.apply(generation, event) else {
            return;
        };
        let level = if note.problem { LogLevel::Warn } else { LogLevel::Info };
        self.report_about_phone(level, "callAudioEvent", note.message);
        if call_over && self.call_audio.follows_call() {
            self.call_audio.stop();
        }
        if dropped {
            self.reconnect_call_audio_later();
        }
        // The call-waiting beep plays only while a call's audio is on the Mac.
        self.follow_call_for_ringer();
        self.emit_state();
    }

    /// Call audio that dropped (the Mac changed networks, say) tries again a
    /// few times, finding the phone afresh each time, while still wanted.
    fn reconnect_call_audio_later(&mut self) {
        let wanted = audio::worth_reconnecting(
            self.settings.call_audio,
            self.call_audio.started_by_call(),
            self.tracker.call().is_some(),
        );
        if !wanted {
            return;
        }
        let Some(delay) = self.call_audio.next_reconnect() else {
            self.ui_log(LogLevel::Warn, "Call audio gave up reconnecting; press Start to try again.".to_owned());
            return;
        };
        let generation = self.call_audio.generation();
        main_thread::after(delay, move |service| service.reconnect_call_audio(generation));
    }

    fn reconnect_call_audio(&mut self, generation: u64) {
        let wanted = audio::worth_reconnecting(
            self.settings.call_audio,
            self.call_audio.started_by_call(),
            self.tracker.call().is_some(),
        );
        // Started or stopped by hand meanwhile: that choice stands.
        if self.call_audio.generation() != generation || self.call_audio.is_running() || !wanted {
            return;
        }
        let by_call = self.call_audio.started_by_call();
        if let Err(message) = self.start_call_audio_session(by_call) {
            self.ui_log(LogLevel::Warn, message);
        }
    }

    fn start_call_audio_session(&mut self, follows_call: bool) -> Result<(), String> {
        let started = self.call_audio.start(&self.settings, &self.store.link_key_file(), follows_call, |generation, event| {
            main_thread::post(move |service| service.on_audio_event(generation, event));
        });
        self.emit_state();
        started
    }

    /// Starts call audio when the phone reports a call and stops it when the
    /// call is over.
    fn follow_call_for_audio(&mut self) {
        match self.tracker.call().map(|call| call.started_at_ms) {
            Some(call) if self.settings.call_audio && self.call_audio_for != Some(call) => {
                self.call_audio_for = Some(call);
                self.call_audio.reset_reconnects();
                if !self.call_audio.is_running() {
                    if let Err(message) = self.start_call_audio_session(true) {
                        self.ui_log(LogLevel::Warn, message);
                    }
                }
            }
            None => {
                if self.call_audio_for.take().is_some() && self.call_audio.started_by_call() {
                    // Ends the call's audio, and any reconnect still waiting to run.
                    self.call_audio.stop();
                }
            }
            Some(_) => {}
        }
    }

    /// Newest first, with names from the phone's contacts.
    pub fn history(&self) -> Vec<CallRecord> {
        self.history
            .iter()
            .map(|record| CallRecord {
                name: self.caller_name(record.number.as_deref(), record.name.as_deref()),
                ..record.clone()
            })
            .collect()
    }

    pub fn clear_history(&mut self) -> Result<(), String> {
        self.history.clear();
        self.store
            .save_history(&self.history)
            .map_err(|error| format!("Couldn't clear the call history: {error}"))?;
        self.emit(HISTORY_EVENT, ());
        Ok(())
    }

    pub fn log_lines(&self) -> Vec<LogLine> {
        self.log.iter().cloned().collect()
    }

    pub fn refresh_phones(&mut self) -> Vec<PhoneInfo> {
        self.phones = hfp::paired_phones(self.mtm);
        if self.status == LinkStatus::NoPhone && self.selected_phone().is_some() {
            self.status = LinkStatus::Disconnected;
        }
        self.emit_state();
        self.phones.clone()
    }

    pub fn select_phone(&mut self, address: &str) -> Result<(), String> {
        self.phones = hfp::paired_phones(self.mtm);
        let phone = self
            .phones
            .iter()
            .find(|p| p.address.eq_ignore_ascii_case(address))
            .ok_or("That phone isn't paired with this Mac.")?;
        self.settings.phone_address = Some(phone.address.clone());
        self.save_settings()?;
        self.drop_link();
        self.contacts.cancel();
        self.operator = None;
        self.own_number = None;
        self.connect()
    }

    pub fn set_auto_connect(&mut self, enabled: bool) -> Result<(), String> {
        self.settings.auto_connect = enabled;
        self.save_settings()?;
        self.emit_state();
        Ok(())
    }

    pub fn connect(&mut self) -> Result<(), String> {
        if self.selected_phone().is_none() {
            return Err(NO_PHONE_MESSAGE.to_owned());
        }
        self.wants_link = true;
        self.retry_delay = FIRST_RETRY;
        self.begin_attempt();
        Ok(())
    }

    pub fn disconnect(&mut self) {
        self.wants_link = false;
        self.drop_link();
        self.report(LogLevel::Info, "userDisconnected", "Disconnected from the phone".to_owned());
        self.follow_link_for_remote_calls();
        self.emit_state();
    }

    /// Over Bluetooth when it's connected, otherwise through the phone's helper.
    pub fn dial(&mut self, number: &str) -> Result<String, String> {
        let dialled = if self.remote_ready() {
            let dialled = hfp::normalize_dial_string(number).map_err(|e| e.to_string())?;
            self.call_audio.send(PhoneCommand::Dial(dialled.clone()))?;
            dialled
        } else {
            self.connected_link()?.dial(number).map_err(|e| e.to_string())?
        };
        self.tracker.dialled(&dialled);
        self.ui_log(LogLevel::Info, format!("Dialling {dialled}"));
        Ok(dialled)
    }

    pub fn redial(&mut self) -> Result<(), String> {
        if !self.remote_ready() {
            return self.with_link(HandsFree::redial);
        }
        let last = self
            .history
            .iter()
            .find(|record| record.direction == CallDirection::Outgoing)
            .and_then(|record| record.number.clone())
            .ok_or("There's no number to redial yet.")?;
        self.dial(&last).map(drop)
    }

    /// While macOS refuses call audio, answering keeps the audio on the phone
    /// instead of letting the phone try (and fail) to send it to the Mac.
    pub fn answer(&mut self) -> Result<(), String> {
        self.silence_ring();
        if self.remote_ready() {
            self.call_audio.send(PhoneCommand::Answer)
        } else if self.audio_supported == Some(true) {
            self.with_link(HandsFree::answer)
        } else {
            self.with_link(HandsFree::answer_on_phone)
        }
    }

    pub fn decline(&mut self) -> Result<(), String> {
        self.silence_ring();
        self.tracker.declined_by_user();
        self.end_call()
    }

    fn end_call(&mut self) -> Result<(), String> {
        if self.remote_ready() {
            self.call_audio.send(PhoneCommand::End)
        } else {
            self.with_link(HandsFree::end_call)
        }
    }

    /// Stops the ring for the ringing call, right away and for good.
    fn silence_ring(&mut self) {
        self.ring_silenced_for = self.tracker.call().map(|call| call.started_at_ms);
        self.ringer = None;
    }

    /// Rings for an incoming call, and beeps softly for a call waiting while
    /// this one's audio is on the Mac, until the phone moves on.
    fn follow_call_for_ringer(&mut self) {
        let wanted = match self.tracker.call() {
            _ if !self.settings.ringtone => None,
            Some(call) if call.phase == CallPhase::Ringing => {
                (self.ring_silenced_for != Some(call.started_at_ms)).then_some(Tone::Ring)
            }
            Some(_) if self.tracker.waiting().is_some() && self.call_audio.is_live() => Some(Tone::Waiting),
            _ => None,
        };
        if self.ringer.as_ref().map(|(tone, _)| *tone) == wanted {
            return;
        }
        self.ringer = wanted.map(|tone| {
            let speaker = match tone {
                Tone::Ring => self.settings.ringer_device.clone(),
                Tone::Waiting => self.settings.speaker.clone(),
            };
            (tone, Ringer::start(tone, speaker, report_ringer_problem))
        });
    }

    /// Settings' "Play ringtone": about one round, on the chosen speaker.
    pub fn preview_ringtone(&mut self) {
        self.preview_generation += 1;
        let generation = self.preview_generation;
        let speaker = self.settings.ringer_device.clone();
        self.preview = Some(Ringer::start(Tone::Ring, speaker, report_ringer_problem));
        main_thread::after(PREVIEW_LENGTH, move |service| {
            if service.preview_generation == generation {
                service.preview = None;
            }
        });
    }

    fn ringer_failed(&mut self, message: String) {
        self.ui_log(LogLevel::Warn, format!("Couldn't play the ringtone: {message}"));
    }

    pub fn hang_up(&mut self) -> Result<(), String> {
        self.end_call()
    }

    pub fn send_dtmf(&mut self, key: char) -> Result<(), String> {
        self.connected_link()?.send_dtmf(key).map_err(|e| e.to_string())
    }

    pub fn swap_calls(&mut self) -> Result<(), String> {
        self.with_link(HandsFree::swap_calls)
    }

    pub fn end_and_accept_waiting(&mut self) -> Result<(), String> {
        self.with_link(HandsFree::end_and_accept_waiting)
    }

    pub fn decline_waiting(&mut self) -> Result<(), String> {
        self.with_link(HandsFree::decline_waiting)
    }

    /// Asks for the call-audio link; the result shows up in the log.
    pub fn test_mac_audio(&mut self) -> Result<(), String> {
        self.with_link(HandsFree::connect_audio)?;
        self.ui_log(
            LogLevel::Info,
            "Asking for the call-audio link to the Mac…".to_owned(),
        );
        Ok(())
    }

    fn begin_attempt(&mut self) {
        self.attempt += 1;
        self.retry_at_ms = None;
        self.link = None;
        let attempt = self.attempt;
        let Some(address) = self.selected_phone().map(|p| p.address.clone()) else {
            self.status = LinkStatus::NoPhone;
            self.report(LogLevel::Warn, "noPairedPhone", NO_PHONE_MESSAGE.to_owned());
            self.emit_state();
            return;
        };
        let on_event = move |event: HfpEvent| {
            main_thread::post(move |service| service.on_event(attempt, event));
        };
        match HandsFree::new(self.mtm, &address, on_event) {
            Ok(link) => {
                link.connect();
                self.link = Some(link);
                self.status = LinkStatus::Connecting;
                self.report_about_phone(
                    LogLevel::Info,
                    "connectStarted",
                    format!("Connecting to {}…", self.phone_label()),
                );
                main_thread::after(CONNECT_TIMEOUT, move |service| {
                    service.connect_timed_out(attempt);
                });
            }
            Err(error) => {
                self.status = LinkStatus::Disconnected;
                self.report_about_phone(
                    LogLevel::Error,
                    "linkSetupFailed",
                    format!("Couldn't set up the Bluetooth link: {error}"),
                );
                self.schedule_retry();
                self.follow_link_for_remote_calls();
            }
        }
        self.emit_state();
    }

    fn connect_timed_out(&mut self, attempt: u64) {
        if attempt != self.attempt || self.status != LinkStatus::Connecting {
            return;
        }
        let reason = "The phone didn't answer. Check that Bluetooth is on and the phone is nearby.";
        self.on_link_lost("connectTimedOut", reason.to_owned());
        self.emit_state();
    }

    fn on_event(&mut self, attempt: u64, event: HfpEvent) {
        if attempt != self.attempt {
            log::debug!("logName=staleHfpEvent");
            return;
        }
        log::debug!("logName=hfpEvent, kind={}", event_kind(&event));
        self.ui_log(event_level(&event), describe(&event));
        match &event {
            HfpEvent::Connected { status: 0 } => self.on_connected(),
            HfpEvent::Connected { status } => self.on_link_lost(
                "connectRefused",
                format!(
                    "The phone refused the hands-free connection ({})",
                    io_return_hex(*status)
                ),
            ),
            HfpEvent::Disconnected { .. } => {
                self.on_link_lost("linkLost", "The phone disconnected".to_owned());
            }
            HfpEvent::AudioOpened { status: 0 } => {
                self.audio_on_mac = true;
                self.audio_supported = Some(true);
            }
            HfpEvent::AudioOpened { status } => {
                self.audio_on_mac = false;
                if *status == IO_RETURN_UNSUPPORTED {
                    self.audio_supported = Some(false);
                }
            }
            HfpEvent::AudioClosed { .. } => self.audio_on_mac = false,
            HfpEvent::Operator { name } => self.operator = Some(name.clone()),
            HfpEvent::SubscriberNumber { number } if !number.is_empty() => {
                self.own_number = Some(number.clone());
            }
            HfpEvent::CallSetup { .. } | HfpEvent::CallActive { .. } | HfpEvent::CallHeld { .. } => {
                self.refresh_call_list();
            }
            _ => {}
        }
        self.apply_call_event(&event);
        self.emit_state();
    }

    /// Follows a call event, from Bluetooth or from the phone's helper.
    fn apply_call_event(&mut self, event: &HfpEvent) {
        let update = self.tracker.apply(event, now_ms());
        self.follow_call_for_audio();
        self.follow_call_for_ringer();
        if update.ringing {
            self.on_ringing();
        }
        if let Some(record) = update.finished {
            self.record_call(record);
        }
    }

    fn on_connected(&mut self) {
        self.status = LinkStatus::Connected;
        self.retry_delay = FIRST_RETRY;
        self.retry_at_ms = None;
        self.report_about_phone(
            LogLevel::Info,
            "connected",
            format!("Connected to {}", self.phone_label()),
        );
        let failures: Vec<HfpError> = match &self.link {
            Some(link) => [
                link.request_operator_name(),
                link.request_subscriber_number(),
                link.request_call_list(),
            ]
            .into_iter()
            .filter_map(Result::err)
            .collect(),
            None => Vec::new(),
        };
        for failure in failures {
            self.report(
                LogLevel::Warn,
                "detailsRequestFailed",
                format!("Couldn't ask the phone for its details: {failure}"),
            );
        }
        self.schedule_contacts_sync();
        self.follow_link_for_remote_calls();
    }

    /// Syncs contacts shortly after connecting, if they're due.
    fn schedule_contacts_sync(&mut self) {
        let attempt = self.attempt;
        main_thread::after(CONTACTS_DELAY, move |service| {
            if service.attempt != attempt || !service.settings.contacts {
                return;
            }
            let Ok(address) = service.connected_phone_address() else {
                return;
            };
            if service.contacts.due(&address, now_ms()) {
                // Failures are reported and shown in Settings by start_contacts_sync.
                service.start_contacts_sync(&address).ok();
            }
        });
    }

    fn start_contacts_sync(&mut self, address: &str) -> Result<(), String> {
        let started = self.contacts.start(address, |generation, result| {
            main_thread::post(move |service| service.on_contacts_synced(generation, result));
        });
        match &started {
            Ok(()) => {
                let generation = self.contacts.generation();
                main_thread::after(CONTACTS_TIMEOUT, move |service| {
                    service.contacts_timed_out(generation);
                });
            }
            Err(message) => self.report(LogLevel::Warn, "contactsSyncFailed", message.clone()),
        }
        self.emit_state();
        started
    }

    fn on_contacts_synced(&mut self, generation: u64, result: PullResult) {
        let Some(outcome) = self.contacts.finish(generation, result, now_ms()) else {
            return;
        };
        match outcome {
            Synced::Contacts(count) => {
                self.report(LogLevel::Info, "contactsSynced", format!("Got {count} contacts from the phone"));
                if let Err(error) = self.store.save_contacts(&self.contacts.to_saved()) {
                    self.report(
                        LogLevel::Error,
                        "contactsSaveFailed",
                        format!("Couldn't save the contacts: {error}"),
                    );
                }
                self.emit(CONTACTS_EVENT, ());
                self.emit(HISTORY_EVENT, ());
            }
            Synced::Failed(error) => self.report(LogLevel::Warn, "contactsSyncFailed", error.to_string()),
        }
        self.emit_state();
    }

    fn contacts_timed_out(&mut self, generation: u64) {
        if self.contacts.time_out(generation, CONTACTS_TIMEOUT_MESSAGE) {
            self.report(LogLevel::Warn, "contactsSyncTimedOut", CONTACTS_TIMEOUT_MESSAGE.to_owned());
            self.emit_state();
        }
    }

    fn connected_phone_address(&self) -> Result<String, String> {
        self.connected_link()?;
        self.selected_phone()
            .map(|phone| phone.address.clone())
            .ok_or_else(|| NO_PHONE_MESSAGE.to_owned())
    }

    /// The contact's name for a number, else the name the phone gave, if any.
    fn caller_name(&self, number: Option<&str>, given: Option<&str>) -> Option<String> {
        let saved = if self.settings.contacts { self.contacts.name_for(number) } else { None };
        saved.or_else(|| given.map(str::to_owned))
    }

    fn on_link_lost(&mut self, log_name: &str, reason: String) {
        self.drop_link();
        self.report(LogLevel::Warn, log_name, reason);
        self.schedule_retry();
        self.follow_link_for_remote_calls();
    }

    fn drop_link(&mut self) {
        self.attempt += 1;
        self.retry_at_ms = None;
        self.link = None;
        self.status = if self.selected_phone().is_some() {
            LinkStatus::Disconnected
        } else {
            LinkStatus::NoPhone
        };
        self.audio_on_mac = false;
        if let Some(record) = self.tracker.reset(now_ms()) {
            self.record_call(record);
        }
        self.replay_remote_calls();
        self.follow_call_for_ringer();
    }

    fn schedule_retry(&mut self) {
        if !self.wants_link {
            return;
        }
        let delay = self.retry_delay;
        self.retry_delay = (delay * 2).min(MAX_RETRY);
        self.retry_at_ms = Some(now_ms() + delay.as_millis() as u64);
        let attempt = self.attempt;
        main_thread::after(delay, move |service| {
            if service.attempt == attempt && service.wants_link {
                service.begin_attempt();
            }
        });
    }

    fn refresh_call_list(&self) {
        if let Ok(link) = self.connected_link() {
            if let Err(error) = link.request_call_list() {
                log::warn!("logName=callListRequestFailed, error={error}");
            }
        }
    }

    fn on_ringing(&mut self) {
        show_main_window(&self.app);
        if let Some(window) = self.app.get_webview_window("main") {
            if let Err(error) = window.request_user_attention(Some(UserAttentionType::Critical)) {
                log::warn!("logName=userAttentionFailed, error={error}");
            }
        }
        let started_at_ms = self.tracker.call().map(|call| call.started_at_ms);
        main_thread::after(CALLER_ID_GRACE, move |service| {
            service.notify_ringing(started_at_ms);
        });
    }

    fn notify_ringing(&mut self, started_at_ms: Option<u64>) {
        let Some(call) = self.tracker.call() else {
            return;
        };
        if call.phase != CallPhase::Ringing || Some(call.started_at_ms) != started_at_ms {
            return;
        }
        let name = self.caller_name(call.number.as_deref(), call.name.as_deref());
        let caller = caller_label(name.as_deref(), call.number.as_deref());
        // The ringtone does the ringing; the banner only sounds when it's off.
        let sound = !self.settings.ringtone;
        self.notify("Incoming call", &caller, sound);
    }

    fn record_call(&mut self, record: CallRecord) {
        if record.outcome == CallOutcome::Missed {
            let name = self.caller_name(record.number.as_deref(), record.name.as_deref());
            let caller = caller_label(name.as_deref(), record.number.as_deref());
            self.notify("Missed call", &caller, true);
        }
        self.history.insert(0, record);
        self.history.truncate(MAX_HISTORY);
        if let Err(error) = self.store.save_history(&self.history) {
            self.report(
                LogLevel::Error,
                "historySaveFailed",
                format!("Couldn't save the call history: {error}"),
            );
        }
        self.emit(HISTORY_EVENT, ());
    }

    /// macOS lets the user turn banners and their sounds off per app, in
    /// System Settings › Notifications.
    fn notify(&mut self, title: &str, body: &str, sound: bool) {
        let mut builder = self.app.notification().builder().title(title).body(body);
        if sound {
            builder = builder.sound(NOTIFICATION_SOUND);
        }
        let shown = builder.show();
        if let Err(error) = shown {
            self.report(
                LogLevel::Warn,
                "notificationFailed",
                format!("Couldn't show a notification: {error}"),
            );
        }
    }

    fn with_link(&self, action: impl FnOnce(&HandsFree) -> Result<(), HfpError>) -> Result<(), String> {
        action(self.connected_link()?).map_err(|e| e.to_string())
    }

    fn connected_link(&self) -> Result<&HandsFree, String> {
        match (&self.link, self.status) {
            (Some(link), LinkStatus::Connected) => Ok(link),
            _ if self.remote_ready() => Err(
                "That needs Bluetooth. Without it, PhoneBridge can dial, answer and hang up; \
                 use the phone for the rest."
                    .to_owned(),
            ),
            _ => Err("The phone isn't connected.".to_owned()),
        }
    }

    fn selected_phone(&self) -> Option<&PhoneInfo> {
        let saved = self.settings.phone_address.as_deref();
        saved
            .and_then(|address| self.phones.iter().find(|p| p.address.eq_ignore_ascii_case(address)))
            .or_else(|| self.phones.iter().find(|p| p.hands_free_gateway))
            .or_else(|| self.phones.first())
    }

    fn phone_label(&self) -> String {
        self.selected_phone()
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "The phone".to_owned())
    }

    fn save_settings(&mut self) -> Result<(), String> {
        self.store.save_settings(&self.settings).map_err(|error| {
            let message = format!("Couldn't save settings: {error}");
            self.report(LogLevel::Error, "settingsSaveFailed", message.clone());
            message
        })
    }

    /// Writes to the app's log file and the window's log. Messages passed
    /// here must not contain phone numbers, names or addresses.
    fn report(&mut self, level: LogLevel, log_name: &str, message: String) {
        log::log!(file_level(level), "logName={log_name}, message={message:?}");
        self.ui_log(level, message);
    }

    /// For messages that name the phone or quote an address: the log file
    /// gets only the event, the window's log the whole message.
    fn report_about_phone(&mut self, level: LogLevel, log_name: &str, message: String) {
        log::log!(file_level(level), "logName={log_name}");
        self.ui_log(level, message);
    }

    /// Shows a line in the window's log only; it is kept in memory.
    fn ui_log(&mut self, level: LogLevel, message: String) {
        let line = LogLine {
            at_ms: now_ms(),
            level,
            message,
        };
        self.log.push_back(line.clone());
        if self.log.len() > MAX_LOG_LINES {
            self.log.pop_front();
        }
        self.emit(LOG_EVENT, line);
    }

    fn emit_state(&self) {
        self.emit(STATE_EVENT, self.snapshot());
    }

    fn emit<S: serde::Serialize + Clone>(&self, event: &str, payload: S) {
        if let Err(error) = self.app.emit(event, payload) {
            log::warn!("logName=uiEmitFailed, event={event}, error={error}");
        }
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

fn caller_label(name: Option<&str>, number: Option<&str>) -> String {
    name.or(number)
        .filter(|label| !label.is_empty())
        .unwrap_or("Unknown number")
        .to_owned()
}

/// Ringers run on their own threads; their problems come back to the main one.
fn report_ringer_problem(message: String) {
    main_thread::post(move |service| service.ringer_failed(message));
}

fn file_level(level: LogLevel) -> log::Level {
    match level {
        LogLevel::Info => log::Level::Info,
        LogLevel::Warn => log::Level::Warn,
        LogLevel::Error => log::Level::Error,
    }
}

fn event_level(event: &HfpEvent) -> LogLevel {
    match event {
        HfpEvent::Connected { status } if *status != 0 => LogLevel::Error,
        HfpEvent::AudioOpened { status } if *status != 0 => LogLevel::Warn,
        HfpEvent::Disconnected { .. } => LogLevel::Warn,
        _ => LogLevel::Info,
    }
}

fn event_kind(event: &HfpEvent) -> &'static str {
    match event {
        HfpEvent::Connected { .. } => "connected",
        HfpEvent::Disconnected { .. } => "disconnected",
        HfpEvent::AudioOpened { .. } => "audioOpened",
        HfpEvent::AudioClosed { .. } => "audioClosed",
        HfpEvent::Service { .. } => "service",
        HfpEvent::CallActive { .. } => "callActive",
        HfpEvent::CallSetup { .. } => "callSetup",
        HfpEvent::CallHeld { .. } => "callHeld",
        HfpEvent::Signal { .. } => "signal",
        HfpEvent::Roaming { .. } => "roaming",
        HfpEvent::Battery { .. } => "battery",
        HfpEvent::IncomingCall { .. } => "incomingCall",
        HfpEvent::CallWaiting { .. } => "callWaiting",
        HfpEvent::Ring { .. } => "ring",
        HfpEvent::CurrentCall { .. } => "currentCall",
        HfpEvent::SubscriberNumber { .. } => "subscriberNumber",
        HfpEvent::Operator { .. } => "operator",
        HfpEvent::UnhandledResult { .. } => "unhandledResult",
    }
}

fn describe(event: &HfpEvent) -> String {
    let yes_no = |value: bool| if value { "yes" } else { "no" };
    match event {
        HfpEvent::Connected { status: 0 } => "Hands-free link is up".to_owned(),
        HfpEvent::Connected { status } => format!("Hands-free link failed ({})", io_return_hex(*status)),
        HfpEvent::Disconnected { status } => format!("Hands-free link closed ({})", io_return_hex(*status)),
        HfpEvent::AudioOpened { status: 0 } => "Call audio is on the Mac".to_owned(),
        HfpEvent::AudioOpened { status } if *status == IO_RETURN_UNSUPPORTED => {
            "macOS refused the call-audio link (kIOReturnUnsupported)".to_owned()
        }
        HfpEvent::AudioOpened { status } => format!("Call-audio link failed ({})", io_return_hex(*status)),
        HfpEvent::AudioClosed { .. } => "Call-audio link closed".to_owned(),
        HfpEvent::Service { available } => format!("Network service: {}", yes_no(*available)),
        HfpEvent::CallActive { active } => format!("Call in progress: {}", yes_no(*active)),
        HfpEvent::CallSetup { setup } => format!(
            "Call setup: {}",
            match setup {
                CallSetup::None => "none",
                CallSetup::Incoming => "incoming",
                CallSetup::Outgoing => "dialling",
                CallSetup::Alerting => "ringing at the other end",
            }
        ),
        HfpEvent::CallHeld { state } => format!("Held calls: {state}"),
        HfpEvent::Signal { bars } => format!("Signal: {bars}/5"),
        HfpEvent::Roaming { roaming } => format!("Roaming: {}", yes_no(*roaming)),
        HfpEvent::Battery { level } => format!("Phone battery: {level}/5"),
        HfpEvent::IncomingCall { number } => format!("Caller ID: {number}"),
        HfpEvent::CallWaiting { number } => format!("Call waiting from {number}"),
        HfpEvent::Ring { attempt } => format!("Ring {attempt}"),
        HfpEvent::CurrentCall { call } => format!(
            "Call #{}: {:?}, {:?}, {}",
            call.index,
            call.direction,
            call.status,
            call.number.as_deref().unwrap_or("no number")
        ),
        HfpEvent::SubscriberNumber { number } => format!("This phone's number: {number}"),
        HfpEvent::Operator { name } => format!("Carrier: {name}"),
        HfpEvent::UnhandledResult { code } => format!("Phone says: {code}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caller_label_prefers_name_then_number() {
        assert_eq!(caller_label(Some("Asha"), Some("+911")), "Asha");
        assert_eq!(caller_label(None, Some("+911")), "+911");
        assert_eq!(caller_label(Some(""), None), "Unknown number");
        assert_eq!(caller_label(None, None), "Unknown number");
    }

    #[test]
    fn describes_audio_refusal_plainly() {
        let text = describe(&HfpEvent::AudioOpened {
            status: IO_RETURN_UNSUPPORTED,
        });
        assert!(text.contains("refused"), "{text}");
        assert_eq!(
            event_level(&HfpEvent::AudioOpened {
                status: IO_RETURN_UNSUPPORTED
            }),
            LogLevel::Warn
        );
        assert_eq!(event_level(&HfpEvent::Signal { bars: 3 }), LogLevel::Info);
    }

    #[test]
    fn now_is_after_2025() {
        assert!(now_ms() > 1_735_689_600_000);
    }
}
