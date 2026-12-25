//! What the window can ask for. Each command runs on the main thread, where
//! the phone service lives.

use callaudio::{SoundDevice, Via};
use hfp::PhoneInfo;
use phonebook::Contact;
use serde::Serialize;

use crate::audio::{self, AudioSettings};
use crate::calls::CallRecord;
use crate::main_thread::{self, call};
use crate::phone_contacts::{self, NewContact};
use crate::state::{LogLine, Snapshot};

/// What the call-audio settings need to show.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioOptions {
    settings: AudioSettings,
    /// Where adb was found, if it was.
    adb_path: Option<String>,
    microphones: Vec<SoundDevice>,
    speakers: Vec<SoundDevice>,
}

#[tauri::command]
pub async fn get_state() -> Result<Snapshot, String> {
    call(|service| service.snapshot()).await
}

#[tauri::command]
pub async fn get_history() -> Result<Vec<CallRecord>, String> {
    call(|service| service.history()).await
}

#[tauri::command]
pub async fn clear_history() -> Result<(), String> {
    call(|service| service.clear_history()).await?
}

#[tauri::command]
pub async fn get_contacts() -> Result<Vec<Contact>, String> {
    call(|service| service.contacts()).await
}

#[tauri::command]
pub async fn sync_contacts() -> Result<(), String> {
    call(|service| service.sync_contacts()).await?
}

#[tauri::command]
pub async fn set_contacts_enabled(enabled: bool) -> Result<(), String> {
    call(move |service| service.set_contacts_enabled(enabled)).await?
}

#[tauri::command]
pub async fn get_log() -> Result<Vec<LogLine>, String> {
    call(|service| service.log_lines()).await
}

#[tauri::command]
pub async fn refresh_phones() -> Result<Vec<PhoneInfo>, String> {
    call(|service| service.refresh_phones()).await
}

#[tauri::command]
pub async fn select_phone(address: String) -> Result<(), String> {
    call(move |service| service.select_phone(&address)).await?
}

#[tauri::command]
pub async fn set_auto_connect(enabled: bool) -> Result<(), String> {
    call(move |service| service.set_auto_connect(enabled)).await?
}

#[tauri::command]
pub async fn connect() -> Result<(), String> {
    call(|service| service.connect()).await?
}

#[tauri::command]
pub async fn disconnect() -> Result<(), String> {
    call(|service| service.disconnect()).await
}

#[tauri::command]
pub async fn dial(number: String) -> Result<String, String> {
    call(move |service| service.dial(&number)).await?
}

#[tauri::command]
pub async fn redial() -> Result<(), String> {
    call(|service| service.redial()).await?
}

#[tauri::command]
pub async fn answer() -> Result<(), String> {
    call(|service| service.answer()).await?
}

#[tauri::command]
pub async fn decline() -> Result<(), String> {
    call(|service| service.decline()).await?
}

#[tauri::command]
pub async fn hang_up() -> Result<(), String> {
    call(|service| service.hang_up()).await?
}

#[tauri::command]
pub async fn send_dtmf(key: String) -> Result<(), String> {
    let key = single_char(&key).ok_or("Send one keypad key at a time.")?;
    call(move |service| service.send_dtmf(key)).await?
}

#[tauri::command]
pub async fn swap_calls() -> Result<(), String> {
    call(|service| service.swap_calls()).await?
}

#[tauri::command]
pub async fn end_and_accept_waiting() -> Result<(), String> {
    call(|service| service.end_and_accept_waiting()).await?
}

#[tauri::command]
pub async fn decline_waiting() -> Result<(), String> {
    call(|service| service.decline_waiting()).await?
}

#[tauri::command]
pub async fn test_mac_audio() -> Result<(), String> {
    call(|service| service.test_mac_audio()).await?
}

#[tauri::command]
pub async fn get_audio_options() -> Result<AudioOptions, String> {
    let settings = call(|service| service.audio_settings()).await?;
    let (adb_path, microphones, speakers) = blocking(|| {
        let adb = audio::locate_adb().ok().map(|adb| adb.path().display().to_string());
        Ok((adb, callaudio::input_devices(), callaudio::output_devices()))
    })
    .await?;
    Ok(AudioOptions { settings, adb_path, microphones, speakers })
}

#[tauri::command]
pub async fn save_audio_settings(settings: AudioSettings) -> Result<(), String> {
    call(move |service| service.save_audio_settings(settings)).await?
}

#[tauri::command]
pub async fn start_call_audio() -> Result<(), String> {
    call(|service| service.start_call_audio()).await?
}

#[tauri::command]
pub async fn stop_call_audio() -> Result<(), String> {
    call(|service| service.stop_call_audio()).await
}

#[tauri::command]
pub async fn set_microphone_muted(muted: bool) -> Result<(), String> {
    call(move |service| service.set_microphone_muted(muted)).await?
}

/// Plays about one round of the ringtone on the chosen speaker.
#[tauri::command]
pub async fn preview_ringtone() -> Result<(), String> {
    call(|service| service.preview_ringtone()).await
}

/// With the phone on the cable: turns on adb over Wi-Fi until the phone restarts.
#[tauri::command]
pub async fn set_up_wireless() -> Result<String, String> {
    let setup = blocking(|| callaudio::set_up_wireless(&audio::locate_adb()?)).await?;
    let address = setup.addresses.first().cloned();
    let remembered = address.clone();
    call(move |service| service.remember_wifi_address(remembered)).await??;
    Ok(match address {
        Some(address) => format!(
            "Wireless is on until the phone restarts. Its Wi-Fi address is {address}; you can unplug the cable."
        ),
        None => "Wireless is on until the phone restarts, but the phone isn't on Wi-Fi. \
                 Use its hotspot or Tailscale, or join Wi-Fi and set up again."
            .to_owned(),
    })
}

/// Opens New Contact on the phone with these details, over the call-audio
/// connection; the copy here refreshes once the user saves it on the phone.
#[tauri::command]
pub async fn add_contact(contact: NewContact) -> Result<String, String> {
    let contact = contact.validated()?;
    let prefs = call(|service| service.connection_prefs()).await?;
    blocking(move || {
        let adb = audio::locate_adb()?;
        let target = callaudio::find_phone(&adb, &prefs)?;
        let before = phone_contacts::open_editor(&adb, &target.serial, &contact)?;
        phone_contacts::watch_for_contact(adb, target.serial, contact.number, before, || {
            main_thread::post(|service| service.contact_saved_on_phone());
        });
        Ok("New Contact is open on your phone, filled in. Unlock it if needed and tap Save; \
            PhoneBridge picks the contact up once it's saved."
            .to_owned())
    })
    .await
}

/// Finds the phone the chosen way and asks it whether call audio can work.
#[tauri::command]
pub async fn check_phone() -> Result<String, String> {
    let (paired, prefs) = call(|service| (service.paired_link(), service.connection_prefs())).await?;
    blocking(move || {
        // As a session would: the paired phone first, then the ways that need adb.
        let over_adb = || {
            let adb = audio::locate_adb()?;
            let target = callaudio::find_phone(&adb, &prefs)?;
            Ok((callaudio::check_support(&adb, &target.serial)?, target.via))
        };
        let (support, via) = match paired.map(|link| link.check_support()) {
            Some(Ok(support)) => (support, Via::Paired),
            Some(Err(problem)) => over_adb().map_err(|error| problem.with_adb(audio::locate_adb().ok().map(|_| error)))?,
            None => over_adb()?,
        };
        let found = format!("{} (Android {}) over {}", support.model, support.android, via.label());
        Ok(if support.call_audio {
            format!("{found}: call audio works with this phone.")
        } else {
            format!("{found}: this phone doesn't let call audio reach the Mac (it needs Android 13 or later).")
        })
    })
    .await
}

#[tauri::command]
pub async fn pair_phone(code: String) -> Result<String, String> {
    let key_file = call(|service| service.link_key_file()).await?;
    let phone = blocking(move || callaudio::pair_phone(&key_file, &code, "PhoneBridge on a Mac")).await?;
    let name = phone.name.clone();
    call(move |service| service.set_paired_phone(Some(phone))).await??;
    Ok(format!("Paired with {name}. Automatic now connects to it without adb on the same Wi-Fi."))
}

#[tauri::command]
pub async fn forget_paired_phone() -> Result<String, String> {
    call(|service| service.set_paired_phone(None)).await??;
    Ok("Forgotten here. To stop this Mac on the phone too, remove it in PhoneBridge Companion.".to_owned())
}

/// Restarts adb from PhoneBridge so it gets PhoneBridge's Local Network permission.
#[tauri::command]
pub async fn restart_adb() -> Result<String, String> {
    blocking(|| {
        let adb = audio::locate_adb()?;
        adb.restart_server().map_err(|error| error.to_string())?;
        Ok("adb restarted from PhoneBridge.".to_owned())
    })
    .await
}

/// Runs slow work (adb, device lists) off both the main thread and the async runtime.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|error| format!("The background task failed: {error}"))?
}

/// The window calls this once it has loaded; the phone service starts then.
#[tauri::command]
pub async fn window_ready() -> Result<(), String> {
    log::info!("logName=windowReady");
    call(|service| service.start()).await
}

/// Lets the window's script errors reach the app log file.
#[tauri::command]
pub fn report_ui_error(message: String) {
    let message: String = message.chars().take(MAX_UI_ERROR_CHARS).collect();
    log::error!("logName=uiError, message={message:?}");
}

const MAX_UI_ERROR_CHARS: usize = 500;

fn single_char(text: &str) -> Option<char> {
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => Some(c),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_ui_error_accepts_long_messages() {
        report_ui_error("x".repeat(MAX_UI_ERROR_CHARS * 4));
    }

    #[test]
    fn single_char_accepts_exactly_one() {
        assert_eq!(single_char("5"), Some('5'));
        assert_eq!(single_char("#"), Some('#'));
        assert_eq!(single_char(""), None);
        assert_eq!(single_char("12"), None);
    }
}
