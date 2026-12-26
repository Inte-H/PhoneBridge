//! Runs call audio for a while and prints what happens, to check a phone and
//! connection without the app. Audio flows only while a call is live.
//!
//! ```text
//! cargo run -p callaudio --example session -- [automatic|usb|wifi|hotspot|tailscale|ADDRESS] [SECONDS]
//! ```

use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use callaudio::{Adb, ConnectionMode, ConnectionPrefs, Session, SessionConfig};

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let choice = args.next().unwrap_or_else(|| "automatic".to_owned());
    let seconds: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(6);
    let mut prefs = ConnectionPrefs::default();
    prefs.mode = match choice.as_str() {
        "automatic" => ConnectionMode::Automatic,
        "usb" => ConnectionMode::Usb,
        "wifi" => ConnectionMode::Wifi,
        "hotspot" => ConnectionMode::Hotspot,
        "tailscale" => ConnectionMode::Tailscale,
        address => {
            prefs.custom_address = Some(address.to_owned());
            ConnectionMode::Address
        }
    };
    let Some(adb) = Adb::locate(None) else {
        eprintln!("adb not found; install it with: brew install android-platform-tools");
        return ExitCode::FAILURE;
    };
    println!("adb: {}", adb.path().display());
    let config = SessionConfig { adb: Ok(adb), paired: None, prefs, microphone: None, speaker: None, mute_phone_mic: false, mute_phone_sound: false };
    let started = std::time::Instant::now();
    let session = Session::start(config, move |event| {
        println!("[{:>5.2}s] {event:?}", started.elapsed().as_secs_f32());
    });
    thread::sleep(Duration::from_secs(seconds));
    println!("stopping");
    session.stop();
    ExitCode::SUCCESS
}
