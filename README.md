# PhoneBridge

Make and take your Android phone's calls on your Mac. Dial, answer and hang up
from the Mac, and talk through its microphone and speakers or a headset. Your
calls still go through the phone's own SIM and carrier.

<p align="center">
  <img src="docs/images/main.png" width="250" alt="The main window: phone status, call audio status and the keypad">
  <img src="docs/images/call.png" width="250" alt="A call in progress with its audio on the Mac">
  <img src="docs/images/settings.png" width="250" alt="Settings, including how call audio reaches the phone">
</p>

## What it does

- **Controls calls over Bluetooth**, with nothing to install on the phone: dial
  from the keypad or your keyboard, redial, answer, decline, hang up, send
  keypad tones, hold, and handle a waiting call. It shows caller ID, signal and
  battery, notifies you about incoming and missed calls, and keeps a call
  history.
- **Puts the call's audio on the Mac**: you hear the caller on the Mac, and the
  Mac's microphone goes into the call. The audio reaches the phone over a USB
  cable, the same Wi-Fi network, the phone's hotspot, or Tailscale, picks the
  best of those by itself, and starts when a call connects. If the link drops,
  say when the Mac changes networks, it reconnects. **Mute** stops the Mac
  sending your voice.
- **Shows who's calling**: it copies the phone's contacts over Bluetooth, so
  calls, notifications and Recents show names, and the **Contacts** tab lets
  you search and call. **Add to contacts** opens the phone's New Contact
  screen, filled in, for you to save.
- **Works without Bluetooth too**: when Bluetooth isn't connected (the phone in
  another room, say), PhoneBridge still shows who's calling, rings, and can
  dial, answer and hang up, over the call-audio connection: USB, Wi-Fi, the
  hotspot or Tailscale.
- **Stays out of the way**: closing the window keeps PhoneBridge in the menu
  bar, so calls still come through.

## How it works

PhoneBridge connects to the phone as a Bluetooth hands-free device, the way a
car kit does. That carries all the call controls. macOS refuses the Bluetooth
voice link for this role (it answers `kIOReturnUnsupported`), so the audio takes
a different route.

For audio, PhoneBridge uses adb, Android's debugging connection. When a call
starts, it copies a small helper to the phone and runs it with the permissions
adb has, which is how scrcpy runs its server. The helper captures the caller's
voice and plays the Mac's microphone into the call through Android's
call-redirection audio path (Android 13 and later). adb carries this the same
way over a cable, Wi-Fi, a hotspot or a VPN. Nothing is installed on the phone.

That path adds the Mac's audio to what the phone's own microphone picks up.
Android's microphone mute can't take the phone's microphone out, because
Telecom passes it on to the modem, which then mutes the whole call, the Mac
included. So on Qualcomm phones the helper asks the audio driver to mute just
the microphone (its uplink "device mute"), and only while the Mac's audio
keeps arriving. It silences the phone's earpiece or speaker the same way (the
downlink "device mute"), which leaves the sound captured for the Mac alone.

When Bluetooth isn't connected, the same helper stands in for it: it reports
the phone's calls (Android's call states and the other party's number) in the
terms Bluetooth hands-free uses, and places, answers and ends calls through
Android's own call manager, all with the permissions adb has.

Contacts come over Bluetooth too, with the Phone Book Access Profile that car
kits use to show caller names. That profile only reads, so adding a contact
goes through adb instead: PhoneBridge opens the phone's own New Contact screen
with the details filled in, and syncs again once you've saved it.

## What you need

- **A Mac** with Bluetooth and macOS 13 or later. Developed and tested on macOS 26.
- **An Android phone.** Any phone with Bluetooth calling works for call control.
  For call audio on the Mac, the phone needs Android 13 or later and an audio
  system that supports call redirection. So far this is tested on an iQOO 15
  (Snapdragon, Android 16); **Check phone** in Settings tells you about yours.
- **For call audio:** USB debugging turned on, and adb on the Mac
  (`brew install android-platform-tools`).
- **Optional:** [Tailscale](https://tailscale.com) on both, to use call audio
  from any network.

## Install

Download the latest macOS build from the [GitHub Releases
page](https://github.com/AbinMadathil07/PhoneBridge/releases/latest), open the
`.dmg`, and drag `PhoneBridge.app` to Applications. The app is currently a beta:
check the supported-device notes before relying on call audio.

If there is no release yet, [build it from source](#building-from-source).

## Set up

### 1. Pair the phone

1. Pair the phone in **System Settings › Bluetooth**.
2. Open PhoneBridge and allow Bluetooth when macOS asks. It connects to the
   phone as a hands-free device.
3. If calls don't show up on the Mac, open the Mac's entry in the phone's
   Bluetooth settings and make sure **Calls** (or **Phone calls**) is on.
4. For callers' names, turn on **Contacts** (or **Contact sharing**) there
   too. PhoneBridge copies the contacts each time it connects; if the phone
   asks whether to share them, allow it.

That's enough to control calls; the conversation itself stays on the phone.

### 2. Turn on call audio

1. On the phone, turn on USB debugging: **Settings › About phone**, tap the
   build number seven times, then **Developer options › USB debugging**.
2. On the Mac, install adb: `brew install android-platform-tools`.
3. Connect the phone with a USB cable. When it asks **Allow USB debugging?**,
   tick **Always allow from this computer** and tap **Allow**.
4. In PhoneBridge, open **Settings › Call audio on this Mac**, switch it on,
   choose how to reach the phone, and press **Check phone**.
5. On the first call, macOS asks for microphone access, and for local network
   access if you use a wireless connection. Allow both.

### Choosing a connection

| Option | Use it when | Good to know |
|---|---|---|
| **Automatic** | You want PhoneBridge to choose | Tries a [phone paired without adb](#rooted-phones-without-adb) first. Otherwise uses the cable when it's plugged in, otherwise Tailscale, then the phone's hotspot or a saved Wi-Fi address, then a phone on the same network with **Wireless debugging** on (Android 11 or later, [paired once](#pairing-over-wi-fi) with this Mac). It checks each connection before using it, prefers a direct route over a relayed one, and reconnects by itself if call audio drops. |
| **USB cable** | You're at your desk | Most reliable, lowest delay, and it charges the phone. |
| **Same Wi-Fi network** | The phone and Mac share a network | Press **Set up wireless** once with the cable plugged in, and again whenever the phone restarts. Some routers keep devices apart ("AP" or "client isolation"); use the hotspot or Tailscale there. |
| **The phone's hotspot** | You have no shared Wi-Fi | Join the phone's hotspot from the Mac's Wi-Fi menu. A Mac on wired internet keeps using it. Set up wireless with the cable after each phone restart. |
| **Tailscale** | Any network: the same Wi-Fi, the phone's hotspot, or different networks | Install Tailscale on both and sign in to the same account. It goes direct when both are on the same network, keeps the same address everywhere so call audio survives the Mac changing networks, and relays (with a little more delay) only when nothing else gets through. Set up wireless with the cable after each phone restart. |
| **An address I type** | Anything else that reaches the phone's adb port | For example another VPN's address, with port 5555 unless you changed it. |

#### Pairing over Wi-Fi

With the phone and the Mac on the same network, no cable is needed:

1. On the phone, turn on **Developer options › Wireless debugging**, and allow
   it on this network.
2. Open **Wireless debugging** and tap **Pair device with pairing code**.
3. On the Mac, run `adb pair <address shown there>` and type the code.

After that, **Automatic** finds the phone by itself on any network where
Wireless debugging is on, even when its address changes. Android turns
Wireless debugging off when the phone restarts or leaves the network.

**Set up wireless** makes the phone's adb also listen on Wi-Fi (port 5555)
until the phone restarts. The phone still has to approve each computer, but only
use this on networks you trust.

## Using it

- Dial with the keypad or by typing, and press Enter to call. In **Recents**,
  click a call to put its number on the keypad, or its phone button to call
  straight back.
- **Contacts** lists the phone's contacts. Type to search by name or number;
  click one to put its number on the keypad, or its phone button to call.
  **Settings › Contacts** shows when they last synced and has **Sync now**.
- To save a number, use the add-person button beside an unknown caller in
  **Recents**, or beside the search box in **Contacts**. PhoneBridge opens New
  Contact on the phone with the name and number filled in; tap **Save** there,
  and the name shows up in PhoneBridge a few seconds later. This uses the
  call-audio connection, so USB debugging must be on.
- For an incoming call, the window comes forward and macOS shows a
  notification. Answer or decline from the Mac or the phone.
- During a call: **Mute** stops the Mac sending your voice, **Keypad** sends
  tones, **Hold** holds and resumes, **Mac audio** turns call audio on or off,
  and **End** hangs up. Mute works while the call's audio is on the Mac, and
  each call starts unmuted.
- While the Mac carries a call, PhoneBridge mutes the phone's own microphone,
  so the caller hears only the Mac. The phone gets its microphone back as soon
  as the Mac's audio stops: when you turn **Mac audio** off, when the call
  ends, or when the Mac sleeps or loses the connection. This relies on the
  audio driver of Qualcomm (Snapdragon) phones; other phones keep their
  microphone on, and so does the Galaxy S26 Ultra, whose driver refuses this
  part, so keep the phone away from you. Turn it off with **Mute the
  phone's own microphone while this Mac carries the call** in **Settings ›
  Call audio on this Mac**.
- The phone itself stays silent while the Mac carries a call, and gets its
  sound back in the same cases. This too relies on Qualcomm's audio driver.
  Turn it off with **Silence the phone while this Mac carries the call** in the
  same place. If USB or Wireless debugging is switched off in the middle of
  such a call, the phone can stay silent in later calls until PhoneBridge
  connects to it again or it restarts.
- **Sounds:** PhoneBridge rings on the Mac for incoming calls until you answer,
  decline or miss them, and plays a soft double beep during a call through the
  Mac when another call is waiting. Choose the speaker it rings on, play the
  ringtone or turn it off in **Settings › Sounds**. Missed-call banners play
  the macOS notification sound; banners and their sound are switched on or off
  in **System Settings › Notifications › PhoneBridge**.
- When Bluetooth isn't connected, the phone card says **Bluetooth is off ·
  calls over …** and calls still work: PhoneBridge keeps the call-audio
  connection open to follow them. Keypad tones and hold need Bluetooth. Turn
  this off with **When Bluetooth isn't connected, make and answer calls over
  this connection** in **Settings › Call audio on this Mac**.
- **Start** on the main screen connects call audio ahead of time and keeps it
  ready for every call until you press **Stop**. The helper notices calls on
  the phone by itself, so this works even while Bluetooth is disconnected.
- **Use a headset.** PhoneBridge doesn't cancel echo yet, so with the Mac's own
  speakers the caller may hear themselves.

## Troubleshooting

| Problem | What to do |
|---|---|
| “No route to host” on a wireless connection | macOS is blocking local network access for whichever app started adb. Allow PhoneBridge in **System Settings › Privacy & Security › Local Network**, then press **Restart adb**. |
| “refused the connection” | Wi-Fi debugging switched off when the phone restarted. Plug in the cable and press **Set up wireless**. |
| “didn't answer” on Wi-Fi | The router may keep devices apart. Use the phone's hotspot or Tailscale. |
| “hasn't allowed this Mac” | Unlock the phone and accept the USB debugging prompt. |
| The caller can't hear you | The phone may not accept audio into calls. **Check phone** tells you. If it happens only while the phone's own microphone is muted, turn off **Mute the phone's own microphone…** and open an issue with your phone model. |
| You can't hear the caller | Check the speaker setting, and that the call screen says “Talking through this Mac”. |
| The caller hears you twice, or hears you while you're muted | The phone's own mic is picking you up. Turn on **Mute the phone's own microphone…**; if your phone doesn't support that, keep it away from you. |
| Calls show numbers, not names | In the phone's Bluetooth settings for this Mac, turn on contact sharing, then press **Sync now** in **Settings › Contacts**. |
| “couldn't open New Contact” | Unlock the phone and try again. Adding contacts also needs the call-audio connection (USB debugging). |
| Bluetooth won't connect | Turn Bluetooth off and on, on both devices. If that doesn't help, remove the phone and pair again. |

The **Log** tab shows what the phone reports over Bluetooth and every call-audio
step, which helps with anything not listed here.

## Privacy

- No accounts and no servers: everything stays on your Mac and phone. If you
  use Tailscale, it carries traffic between your own devices.
- Call history, settings and the copy of your contacts are in
  `~/Library/Application Support/dev.abin.phonebridge/`, and logs are in
  `~/Library/Logs/dev.abin.phonebridge/`. The log files leave out names, phone
  numbers and addresses. Turning off **Show names from the phone's contacts**
  deletes the copy.
- PhoneBridge doesn't record calls. On the phone it leaves only its helper file,
  which you can delete with `adb shell rm /data/local/tmp/phonebridge-helper.jar`.

## Building from source

You need Xcode Command Line Tools (`xcode-select --install`), Rust (via
[rustup](https://rustup.rs)), and Node.js 18 or later for the Tauri CLI.

```sh
git clone https://github.com/AbinMadathil07/PhoneBridge.git
cd PhoneBridge
npm install                  # the Tauri CLI
npm run build                # creates an app and DMG under target/release/bundle/
cargo test --workspace
cargo clippy --workspace --all-targets
scripts/test-android-helper.sh   # the phone helper's plain-Java tests, on the Mac's JDK
```

During development, `cargo run -p phonebridge` starts the app straight from the
terminal. macOS then asks your terminal app, rather than PhoneBridge, for
Bluetooth and microphone access.

### The phone-side helper

The helper's Java source is in `android/helper/`. A prebuilt
`android/helper/phonebridge-helper.jar` is committed and embedded into the app
at build time, so building the Mac app needs no Java. After changing the Java
code, run `scripts/build-android-helper.sh`. It needs JDK 17 or later and the
Android SDK's platform and build-tools; set `JAVA_HOME` and `ANDROID_HOME` if
the script can't find them.

### The companion app (optional)

Android turns **Wireless debugging** off when the phone restarts or leaves the
Wi-Fi network. The app in `android/companion/` turns it back on each time the
phone joins Wi-Fi (Android 11 or later, no root). Build it with
`scripts/build-android-companion.sh`, which needs the same tools as the helper.
Then, with the phone connected to adb:

```sh
adb install android/companion/build/phonebridge-companion.apk
adb shell pm grant dev.abin.phonebridge.companion android.permission.WRITE_SECURE_SETTINGS
```

Open the app and switch it on. On each new network, Android asks once whether
to allow Wireless debugging there; choose **Always allow** on networks you trust.
To turn Wireless debugging off while on Wi-Fi, switch the app off first.

### Rooted phones: without adb

On a rooted phone the companion app can carry call audio with USB and Wireless
debugging off, and with Samsung's Auto Blocker on, which blocks both. It runs
the same helper as the shell user through `su`, and accepts Macs on the same
Wi-Fi only.

1. Install the companion app and allow it in your root manager (KernelSU,
   Magisk). The `pm grant` above isn't needed for this.
2. In the app, switch on **Connect without adb** and tap **Pair a Mac**.
3. Within three minutes, type the code in PhoneBridge under **Settings › Call
   audio on this Mac** and press **Pair without adb**. **Automatic** then tries
   this phone first, and works without adb installed.

The connection uses TLS 1.3 with a certificate on each side. The code holds the
start of the phone's certificate fingerprint and a one-time secret, so the Mac
recognises the phone before it sends the secret; afterwards each side accepts
only the other's certificate. Remove a Mac in the companion app to lock it out.
Adding contacts from the Mac still needs adb.

### Checking a phone without the app

```sh
# Bluetooth hands-free: connect, read the phone's status, try the voice link.
cargo run -p hfp --example probe -- --audio --listen 60

# Call audio: connect the chosen way and report each step (audio flows during a call).
cargo run -p callaudio --example session -- automatic 30

# Contacts over Bluetooth: download them and print how many arrived (no names).
cargo run -p phonebook --example pull
```

### Project layout

| Path | What's there |
|---|---|
| `app/` | The Tauri app: the Bluetooth link and call state (`service.rs`), call audio (`audio.rs`), contacts (`contacts.rs`, `phone_contacts.rs`), window commands, menu bar, settings and history |
| `ui/` | The window (HTML, CSS, JavaScript) |
| `crates/hfp/` | Bluetooth Hands-Free Profile, hands-free role, for macOS (IOBluetooth through objc2) |
| `crates/phonebook/` | Bluetooth Phone Book Access Profile: downloads the phone's contacts and matches numbers to names |
| `crates/callaudio/` | adb, the paired connection without it (`paired.rs`), finding the phone, call-audio sessions, resampling and buffering |
| `android/helper/` | The phone-side helper, run with `app_process` |
| `android/companion/` | The optional app that keeps Wireless debugging on while on Wi-Fi, or connects paired Macs on a rooted phone |
| `scripts/` | Icon and helper build scripts |

### Shipping your own builds

- `npm run build` creates both `PhoneBridge.app` and a `.dmg`.
- The GitHub Actions workflow at `.github/workflows/ci.yml` runs Rust tests on
  pushes to `main` and pull requests.
- The GitHub Actions workflow at `.github/workflows/release.yml` builds signed
  and notarized bundles, creates SHA-256 checksums, and attaches them to a
  GitHub Release when you push a `vX.Y.Z` tag.
- The GitHub Actions workflow at `.github/workflows/dev-preview.yml` builds an
  prerelease for trusted testers when you push a
  `preview-vX.Y.Z` tag. It is marked as prerelease and should not be used as a
  normal public release.
- Public downloads should be Developer ID signed and notarized. The workflow
  requires these repository secrets, and fails before building if any are
  missing:
  - `APPLE_CERTIFICATE_P12_BASE64`: base64 of the exported Developer ID
    Application `.p12` certificate.
  - `APPLE_CERTIFICATE_PASSWORD`: password used when exporting that `.p12`.
  - `APPLE_SIGNING_IDENTITY`: full signing identity, for example
    `Developer ID Application: Your Name (TEAMID)`.
  - `APPLE_ID`: Apple Account email used for notarization.
  - `APPLE_PASSWORD`: app-specific password for that Apple Account.
  - `APPLE_TEAM_ID`: Apple Developer Team ID.
- The release workflow imports the certificate on the GitHub macOS runner,
  signs the app and DMG, notarizes them, and staples the notarization ticket.
  Do not publish an unsigned build as a normal release.
- Unsigned preview install notes (tester machines only):
  - Download the preview `.dmg`, copy `PhoneBridge.app` into Applications.
  - If Gatekeeper blocks it, right-click `PhoneBridge.app` and choose **Open**.
  - If needed on a tester machine they control, run
    `xattr -dr com.apple.quarantine /Applications/PhoneBridge.app`.
- Clean-Mac validation for each beta/public release:
  - Download the release `.dmg` on a Mac that has never run PhoneBridge.
  - Run `spctl -a -t open --context context:primary-signature -v PhoneBridge.dmg`
    and confirm it is accepted for Developer ID.
  - Mount the DMG, then run
    `spctl -a -t exec -v /Volumes/PhoneBridge/PhoneBridge.app` and
    `codesign --verify --deep --strict --verbose=2 /Volumes/PhoneBridge/PhoneBridge.app`.
  - Run `xcrun stapler validate /Volumes/PhoneBridge/PhoneBridge.app` and
    `xcrun stapler validate PhoneBridge.dmg`.
  - Copy the app into `/Applications`, launch it once, and confirm Gatekeeper
    does not show an unidentified-developer warning.
- If you distribute a fork, change `identifier` in `app/tauri.conf.json`.
- adb isn't bundled. PhoneBridge looks for it in Homebrew, the Android SDK and
  your `PATH`, or wherever `PHONEBRIDGE_ADB` points.

### Website and support

The static landing page is in [`docs/index.html`](docs/index.html). It can be
served with GitHub Pages from the `docs/` folder and links users to downloads,
setup instructions, troubleshooting, issues, and discussions. Support guidance
is in [`SUPPORT.md`](SUPPORT.md); security reports should follow
[`SECURITY.md`](SECURITY.md).

## Known limits

- Call audio needs USB debugging: macOS won't carry it over Bluetooth for this role.
- Tested on one phone so far. Phones whose audio system lacks call redirection
  get call control only, or audio in one direction.
- No echo cancellation yet, so use a headset.
- The audio link is 16 kHz, about the quality of a normal phone call.
- Wireless adb switches off whenever the phone restarts.
- Bluetooth only reads contacts, so adding one needs the call-audio (adb)
  connection, and you finish it on the phone.
- Without Bluetooth, keypad tones, hold and swapping calls aren't available;
  use the phone's screen for those.

## Roadmap

- The phone's call log over Bluetooth (PBAP)
- Reading and sending SMS over Bluetooth (MAP)
- Echo cancellation, so the Mac's built-in speakers work well
- An Android companion app for notifications, clipboard and files

## Contributing

Issues and pull requests are welcome. Please run the tests and Clippy first,
and say which phone and macOS version you tried.

## Licence

PhoneBridge is licensed under either of

- the [Apache License, Version 2.0](LICENSE-APACHE), or
- the [MIT License](LICENSE-MIT)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in PhoneBridge by you, as defined in the Apache-2.0 license, shall
be dual licensed as above, without any additional terms or conditions.

## Acknowledgements

- [jensb1/handsfree](https://github.com/jensb1/handsfree) documented that
  macOS 26 refuses the Bluetooth voice link for the hands-free role.
- [scrcpy](https://github.com/Genymobile/scrcpy) showed how to run code on the
  phone with adb's permissions, and its community explored putting audio into
  calls.
- Icons are [Material Design icons](https://fonts.google.com/icons) by Google,
  under the Apache License 2.0.
- Built with [Tauri](https://tauri.app), [objc2](https://github.com/madsmtm/objc2)
  and [cpal](https://github.com/RustAudio/cpal).
