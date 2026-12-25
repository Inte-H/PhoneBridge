//! The phone-side helper (android/helper): pushed over adb and run as the
//! shell user with app_process, so nothing is installed on the phone.

use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::Child;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;

use crate::adb::Adb;

const HELPER_JAR: &[u8] = include_bytes!("../../../android/helper/phonebridge-helper.jar");
const REMOTE_JAR: &str = "/data/local/tmp/phonebridge-helper.jar";
const MAIN_CLASS: &str = "dev.abin.phonebridge.Main";
const READY_TIMEOUT: Duration = Duration::from_secs(15);
const EXIT_GRACE: Duration = Duration::from_secs(2);

/// What `Main info` reports about the phone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PhoneSupport {
    pub model: String,
    pub android: String,
    /// The phone exposes a call-uplink output and lets the shell user use it.
    pub call_audio: bool,
}

pub fn check_support(adb: &Adb, serial: &str) -> Result<PhoneSupport, String> {
    install(adb, serial)?;
    let output = adb
        .shell(serial, &format!("CLASSPATH={REMOTE_JAR} app_process / {MAIN_CLASS} info"))
        .map_err(|error| error.to_string())?;
    parse_info(&output)
}

/// A running `Main serve`, reachable on `port` through `adb forward`.
pub(crate) struct HelperProcess {
    adb: Adb,
    serial: String,
    child: Child,
    pub(crate) port: u16,
}

impl HelperProcess {
    pub(crate) fn start(adb: &Adb, serial: &str, prebuffer_ms: u32, mute_phone_mic: bool) -> Result<Self, String> {
        install(adb, serial)?;
        let socket = socket_name();
        let mut child = adb
            .spawn_shell(serial, &serve_command(&socket, prebuffer_ms, mute_phone_mic))
            .map_err(|error| format!("Couldn't start the phone helper: {error}"))?;
        let ready = watch_output(&mut child);
        let outcome = match ready.recv_timeout(READY_TIMEOUT) {
            Ok(Ok(())) => adb
                .forward(serial, &socket)
                .map_err(|error| error.to_string()),
            Ok(Err(reason)) => Err(format!("The phone helper failed to start: {reason}")),
            Err(_) => Err("The phone helper didn't start in time.".to_owned()),
        };
        match outcome {
            Ok(port) => Ok(Self { adb: adb.clone(), serial: serial.to_owned(), child, port }),
            Err(error) => {
                stop_child(&mut child);
                Err(error)
            }
        }
    }
}

impl Drop for HelperProcess {
    fn drop(&mut self) {
        // The helper exits by itself once the connection closes.
        let deadline = Instant::now() + EXIT_GRACE;
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        stop_child(&mut self.child);
        if let Err(error) = self.adb.remove_forward(&self.serial, self.port) {
            log::warn!("logName=forwardRemoveFailed, port={}, error={error}", self.port);
        }
    }
}

/// adbd hangs up on the helper when the adb connection drops. Ignoring that
/// lets the helper notice the link closing and give a muted phone microphone
/// back to the call before it exits.
fn serve_command(socket: &str, prebuffer_ms: u32, mute_phone_mic: bool) -> String {
    let mut command =
        format!("trap '' HUP; CLASSPATH={REMOTE_JAR} app_process / {MAIN_CLASS} serve {socket} {prebuffer_ms}");
    if mute_phone_mic {
        command.push_str(" mute-mic");
    }
    command
}

fn stop_child(child: &mut Child) {
    if matches!(child.try_wait(), Ok(None)) {
        if let Err(error) = child.kill() {
            log::warn!("logName=helperKillFailed, error={error}");
        }
    }
    if let Err(error) = child.wait() {
        log::warn!("logName=helperWaitFailed, error={error}");
    }
}

/// Forwards the helper's first READY or ERROR line; keeps draining after
/// that so a chatty helper can't block on a full pipe.
fn watch_output(child: &mut Child) -> mpsc::Receiver<Result<(), String>> {
    let (sender, receiver) = mpsc::channel();
    if let Some(stdout) = child.stdout.take() {
        thread::spawn(move || {
            let mut reported = false;
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let line = line.trim().to_owned();
                if reported {
                    log::debug!("logName=helperOutput, line={line:?}");
                } else if line.starts_with("READY") {
                    reported = sender.send(Ok(())).is_ok();
                } else if let Some(reason) = line.strip_prefix("ERROR") {
                    reported = sender.send(Err(reason.trim().to_owned())).is_ok();
                }
            }
            if !reported && sender.send(Err("it exited right away".to_owned())).is_err() {
                log::debug!("logName=helperWatcherOrphaned");
            }
        });
    }
    if let Some(mut stderr) = child.stderr.take() {
        thread::spawn(move || {
            let mut text = String::new();
            if stderr.read_to_string(&mut text).is_ok() && !text.trim().is_empty() {
                log::debug!("logName=helperStderr, text={:?}", text.trim());
            }
        });
    }
    receiver
}

fn install(adb: &Adb, serial: &str) -> Result<(), String> {
    adb.push(serial, &local_jar()?, REMOTE_JAR)
        .map_err(|error| error.to_string())
}

/// The embedded jar written to a temporary file adb can push. The name
/// carries a hash of the contents, so different builds never share a file.
fn local_jar() -> Result<PathBuf, String> {
    let path = std::env::temp_dir().join(format!("phonebridge-helper-{:016x}.jar", fnv1a(HELPER_JAR)));
    if fs::read(&path).map_or(true, |bytes| bytes != HELPER_JAR) {
        fs::write(&path, HELPER_JAR).map_err(|error| format!("Couldn't write the phone helper: {error}"))?;
    }
    Ok(path)
}

fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn socket_name() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.subsec_nanos());
    format!("phonebridge-{}-{nanos}", std::process::id())
}

pub(crate) fn parse_info(output: &str) -> Result<PhoneSupport, String> {
    let value = |key: &str| {
        output
            .lines()
            .find_map(|line| line.trim().strip_prefix(key)?.strip_prefix('='))
            .map(str::to_owned)
    };
    if let Some(error) = output.lines().find_map(|line| line.trim().strip_prefix("ERROR")) {
        return Err(format!("The phone helper failed: {}", error.trim()));
    }
    let model = value("model").ok_or("The phone helper gave no answer.")?;
    Ok(PhoneSupport {
        model,
        android: value("android").unwrap_or_default(),
        call_audio: value("telephony_tx").as_deref() == Some("true")
            && value("interceptable").as_deref() == Some("true"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_phone_support() {
        let output = "model=Google Pixel 9\nandroid=16\nsdk=36\ntelephony_tx=true\ninterceptable=true\n";
        assert_eq!(
            parse_info(output),
            Ok(PhoneSupport { model: "Google Pixel 9".into(), android: "16".into(), call_audio: true })
        );
        let older = "model=Pixel 4\nandroid=12\nsdk=31\ntelephony_tx=true\ninterceptable=false\n";
        assert!(!parse_info(older).unwrap().call_audio);
        assert!(parse_info("ERROR java.lang.Boom").unwrap_err().contains("Boom"));
        assert!(parse_info("").is_err());
    }

    #[test]
    fn helper_jar_is_embedded() {
        // A dex jar is a zip file.
        assert_eq!(&HELPER_JAR[..2], b"PK");
        assert_ne!(fnv1a(b"a"), fnv1a(b"b"));
    }

    #[test]
    fn serves_through_hang_ups() {
        let command = serve_command("phonebridge-1-2", 100, true);
        assert!(command.starts_with("trap '' HUP; "), "{command}");
        assert!(command.ends_with(&format!("{MAIN_CLASS} serve phonebridge-1-2 100 mute-mic")), "{command}");
        assert!(serve_command("phonebridge-1-2", 60, false).ends_with("serve phonebridge-1-2 60"));
    }

    #[test]
    fn socket_names_are_unique_per_process() {
        assert!(socket_name().starts_with(&format!("phonebridge-{}-", std::process::id())));
    }
}
