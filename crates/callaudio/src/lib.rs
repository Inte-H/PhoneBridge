//! Carries a phone's cellular call audio to and from the Mac.
//!
//! macOS won't carry Bluetooth call audio for the hands-free role, so the
//! audio travels over adb instead: a small helper pushed to the phone captures
//! the caller's voice and plays the Mac's microphone into the call through
//! Android's call-redirection audio path (Android 13+, adb shell user). adb
//! runs the same over a USB cable, Wi-Fi, the phone's hotspot or Tailscale.
//! A rooted phone with the companion app needs no adb: see `paired`.

#![cfg(target_os = "macos")]

mod adb;
mod bonjour;
mod helper;
mod network;
mod paired;
mod phone;
mod playout;
mod protocol;
mod resample;
mod ringer;
mod session;
mod sound;

pub use adb::{shell_quote, Adb, AdbDevice, AdbError, ConnectFailure};
pub use helper::{check_support, PhoneSupport};
pub use network::{
    find_phone, normalize_address, set_up_wireless, tailscale_android_peers, wifi_router, ConnectionMode,
    ConnectionPrefs, TailscalePeer, Target, Via, WirelessSetup,
};
pub use paired::{pair_phone, PairedError, PairedLink, PairedPhone};
pub use phone::{parse_call_report, CallReport, CallSetupState, PhoneCommand};
pub use ringer::{Ringer, Tone};
pub use session::{Session, SessionConfig, SessionEvent};
pub use sound::{input_devices, output_devices, SoundDevice};
