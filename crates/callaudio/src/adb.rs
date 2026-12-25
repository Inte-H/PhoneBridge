//! Runs Google's adb, which reaches the phone the same way over USB, Wi-Fi,
//! the phone's hotspot or a VPN.

use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;

/// The mDNS service of phones with Android's wireless debugging on. Also part
/// of the serial adb gives the ones it connects to by itself.
pub const WIRELESS_DEBUGGING_SERVICE: &str = "_adb-tls-connect._tcp";
const QUICK: Duration = Duration::from_secs(8);
const CONNECT: Duration = Duration::from_secs(12);
const TRANSFER: Duration = Duration::from_secs(30);
/// A live connection answers a trivial command well within this.
const ALIVE: Duration = Duration::from_secs(3);

#[derive(Debug, Clone)]
pub struct Adb {
    path: PathBuf,
}

/// One line of `adb devices -l`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdbDevice {
    pub serial: String,
    /// `device` when usable; `unauthorized` until the phone allows this Mac.
    pub state: String,
    pub model: Option<String>,
    pub usb: bool,
}

/// A phone advertising Android's wireless debugging on this network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdvertisedPhone {
    /// `adb-<serial number>-<random>`.
    pub name: String,
    pub address: String,
}

impl AdvertisedPhone {
    pub fn has_serial_number(&self, serial_number: &str) -> bool {
        self.name
            .strip_prefix("adb-")
            .and_then(|rest| rest.strip_prefix(serial_number))
            .is_some_and(|rest| rest.starts_with('-'))
    }
}

impl AdbDevice {
    pub fn is_ready(&self) -> bool {
        self.state == "device"
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdbError {
    Failed { action: &'static str, detail: String },
    TimedOut { action: &'static str },
}

impl fmt::Display for AdbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Failed { action, detail } => write!(f, "adb couldn't {action}: {detail}"),
            Self::TimedOut { action } => write!(f, "adb took too long to {action}"),
        }
    }
}

impl std::error::Error for AdbError {}

/// Why `adb connect` didn't work, in terms a user can act on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectFailure {
    /// macOS refused before any packet left: usually Local Network permission.
    NoRoute,
    /// The phone answered but nothing listens: Wi-Fi debugging is off.
    Refused,
    /// No answer: asleep, another network, or the router isolates devices.
    NoAnswer,
    Unauthorized,
    Other(String),
}

impl ConnectFailure {
    pub fn explain(&self, address: &str) -> String {
        match self {
            Self::NoRoute => format!(
                "Can't reach {address}. macOS may be blocking adb from your local network \
                 (System Settings › Privacy & Security › Local Network), or the phone is on another network."
            ),
            Self::Refused => format!(
                "{address} refused the connection: Wi-Fi debugging is off on the phone. \
                 Connect the USB cable once and use “Set up wireless”."
            ),
            Self::NoAnswer => format!(
                "{address} didn't answer. The phone may be asleep or on another network, \
                 or the router blocks devices from reaching each other."
            ),
            Self::Unauthorized => {
                "The phone hasn't allowed this Mac yet. Unlock it and accept the debugging prompt.".to_owned()
            }
            Self::Other(detail) => format!("Couldn't connect to {address}: {detail}"),
        }
    }
}

impl Adb {
    /// Finds adb: `PHONEBRIDGE_ADB`, a copy bundled with the app, `PATH`, then
    /// the usual install locations. Apps opened from Finder get a minimal
    /// `PATH`, so the explicit locations matter.
    pub fn locate(bundled: Option<&Path>) -> Option<Adb> {
        candidates(bundled)
            .into_iter()
            .find(|path| is_executable(path))
            .map(|path| Adb { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn devices(&self) -> Result<Vec<AdbDevice>, AdbError> {
        self.run("list devices", &["devices", "-l"], QUICK).map(|out| parse_devices(&out))
    }

    pub fn connect(&self, address: &str) -> Result<Result<(), ConnectFailure>, AdbError> {
        self.run("connect", &["connect", address], CONNECT).map(|out| parse_connect(&out))
    }

    pub fn shell(&self, serial: &str, command: &str) -> Result<String, AdbError> {
        self.run("run a command on the phone", &["-s", serial, "shell", command], QUICK)
    }

    /// Whether the phone answers over this connection right now. One left
    /// over from another network can stay listed as ready for minutes.
    pub fn responds(&self, serial: &str) -> bool {
        self.run("check the connection", &["-s", serial, "shell", "echo", "ok"], ALIVE)
            .is_ok_and(|out| out.trim() == "ok")
    }

    pub fn disconnect(&self, serial: &str) -> Result<(), AdbError> {
        self.run("drop a connection", &["disconnect", serial], QUICK).map(drop)
    }

    pub fn push(&self, serial: &str, local: &Path, remote: &str) -> Result<(), AdbError> {
        let local = local.to_string_lossy();
        self.run("copy the helper to the phone", &["-s", serial, "push", &local, remote], TRANSFER)
            .map(drop)
    }

    /// Forwards a free local TCP port to an abstract socket on the phone.
    pub fn forward(&self, serial: &str, socket: &str) -> Result<u16, AdbError> {
        let remote = format!("localabstract:{socket}");
        let out = self.run("forward a port", &["-s", serial, "forward", "tcp:0", &remote], QUICK)?;
        out.trim().parse().map_err(|_| AdbError::Failed {
            action: "forward a port",
            detail: format!("unexpected reply {:?}", out.trim()),
        })
    }

    pub fn remove_forward(&self, serial: &str, port: u16) -> Result<(), AdbError> {
        let local = format!("tcp:{port}");
        self.run("remove a forward", &["-s", serial, "forward", "--remove", &local], QUICK)
            .map(drop)
    }

    /// Makes the phone also listen for adb on Wi-Fi, until it restarts.
    pub fn tcpip(&self, serial: &str, port: u16) -> Result<(), AdbError> {
        let port = port.to_string();
        self.run("turn on Wi-Fi debugging", &["-s", serial, "tcpip", &port], QUICK)
            .map(drop)
    }

    /// Restarts the adb server from this process, so it gets this app's
    /// Local Network permission rather than whichever app started it.
    pub fn restart_server(&self) -> Result<(), AdbError> {
        self.run("stop the adb server", &["kill-server"], QUICK)?;
        self.run("start the adb server", &["start-server"], QUICK).map(drop)
    }

    /// `adb mdns services`: phones advertising Android's wireless debugging.
    pub fn mdns_phones(&self) -> Result<Vec<AdvertisedPhone>, AdbError> {
        self.run("look for wireless-debugging phones", &["mdns", "services"], QUICK)
            .map(|out| parse_mdns(&out))
    }

    pub fn spawn_shell(&self, serial: &str, command: &str) -> std::io::Result<Child> {
        Command::new(&self.path)
            .args(["-s", serial, "shell", command])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
    }

    fn run(&self, action: &'static str, args: &[&str], timeout: Duration) -> Result<String, AdbError> {
        let mut child = Command::new(&self.path)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| AdbError::Failed { action, detail: error.to_string() })?;
        let stdout = drain(child.stdout.take());
        let stderr = drain(child.stderr.take());
        let deadline = Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(25)),
                Ok(None) => {
                    if let Err(error) = child.kill() {
                        log::warn!("logName=adbKillFailed, action={action}, error={error}");
                    }
                    return Err(AdbError::TimedOut { action });
                }
                Err(error) => return Err(AdbError::Failed { action, detail: error.to_string() }),
            }
        };
        let out = stdout.join().unwrap_or_default();
        let err = stderr.join().unwrap_or_default();
        if status.success() {
            Ok(if out.trim().is_empty() { err } else { out })
        } else {
            let detail = if err.trim().is_empty() { out } else { err };
            Err(AdbError::Failed { action, detail: detail.trim().to_owned() })
        }
    }
}

fn drain(pipe: Option<impl Read + Send + 'static>) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let mut text = String::new();
        if let Some(mut pipe) = pipe {
            let mut bytes = Vec::new();
            if pipe.read_to_end(&mut bytes).is_ok() {
                text = String::from_utf8_lossy(&bytes).into_owned();
            }
        }
        text
    })
}

fn candidates(bundled: Option<&Path>) -> Vec<PathBuf> {
    let mut list = Vec::new();
    if let Some(path) = std::env::var_os("PHONEBRIDGE_ADB") {
        list.push(PathBuf::from(path));
    }
    if let Some(path) = bundled {
        list.push(path.to_path_buf());
    }
    if let Some(path) = std::env::var_os("PATH") {
        list.extend(std::env::split_paths(&path).map(|dir| dir.join("adb")));
    }
    for variable in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Some(sdk) = std::env::var_os(variable) {
            list.push(PathBuf::from(sdk).join("platform-tools/adb"));
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        list.push(PathBuf::from(home).join("Library/Android/sdk/platform-tools/adb"));
    }
    list.extend(
        [
            "/opt/homebrew/bin/adb",
            "/usr/local/bin/adb",
            "/opt/homebrew/share/android-commandlinetools/platform-tools/adb",
            "/usr/local/share/android-commandlinetools/platform-tools/adb",
        ]
        .map(PathBuf::from),
    );
    list
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

pub fn parse_devices(output: &str) -> Vec<AdbDevice> {
    output
        .lines()
        .filter(|line| !line.starts_with("List of devices") && !line.starts_with('*'))
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let serial = fields.next()?.to_owned();
            let state = fields.next()?.to_owned();
            let mut device = AdbDevice { serial, state, model: None, usb: false };
            for field in fields {
                if let Some(model) = field.strip_prefix("model:") {
                    device.model = Some(model.replace('_', " "));
                } else if field.starts_with("usb:") {
                    device.usb = true;
                }
            }
            Some(device)
        })
        .collect()
}

pub fn parse_connect(output: &str) -> Result<(), ConnectFailure> {
    let text = output.trim();
    let lower = text.to_ascii_lowercase();
    if lower.starts_with("connected to") || lower.starts_with("already connected to") {
        Ok(())
    } else if lower.contains("no route to host") {
        Err(ConnectFailure::NoRoute)
    } else if lower.contains("connection refused") {
        Err(ConnectFailure::Refused)
    } else if lower.contains("timed out") {
        Err(ConnectFailure::NoAnswer)
    } else if lower.contains("authenticate") || lower.contains("unauthorized") {
        Err(ConnectFailure::Unauthorized)
    } else {
        Err(ConnectFailure::Other(text.to_owned()))
    }
}

/// Quotes `text` as one word for the phone's shell, which runs every
/// `adb shell` command line: nothing inside can end the word or run code.
pub fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// The `_adb-tls-connect._tcp` services from `adb mdns services`.
pub fn parse_mdns(output: &str) -> Vec<AdvertisedPhone> {
    output
        .lines()
        .filter(|line| line.contains(WIRELESS_DEBUGGING_SERVICE))
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let name = fields.next()?.to_owned();
            let address = fields.last()?.to_owned();
            address.contains(':').then_some(AdvertisedPhone { name, address })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An `adb` that prints `answer` for every command, or hangs when it's empty.
    fn fake_adb(label: &str, answer: &str) -> (Adb, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("phonebridge-adb-{label}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("adb");
        let body = if answer.is_empty() { "sleep 10".to_owned() } else { format!("echo '{answer}'") };
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        (Adb { path }, dir)
    }

    #[test]
    fn tells_live_connections_from_dead_ones() {
        let (live, dir) = fake_adb("live", "ok");
        assert!(live.responds("100.101.102.103:5555"));
        assert!(live.disconnect("100.101.102.103:5555").is_ok());
        std::fs::remove_dir_all(dir).unwrap();

        let (stale, dir) = fake_adb("stale", "");
        let started = Instant::now();
        assert!(!stale.responds("192.168.1.20:5555"));
        assert!(started.elapsed() < Duration::from_secs(6), "gives up quickly");
        std::fs::remove_dir_all(dir).unwrap();

        let (confused, dir) = fake_adb("confused", "error: device offline");
        assert!(!confused.responds("192.168.1.20:5555"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn quotes_shell_words() {
        assert_eq!(shell_quote("Asha Kumar"), "'Asha Kumar'");
        assert_eq!(shell_quote("D'Souza"), r"'D'\''Souza'");
        assert_eq!(shell_quote("x; rm -rf / $(id) `id`"), "'x; rm -rf / $(id) `id`'");
        assert_eq!(shell_quote(""), "''");
    }

    #[test]
    fn parses_device_list() {
        let output = "List of devices attached\n\
            ABCD1234EFGH        device usb:1048576X product:panther model:Pixel_9 device:panther transport_id:3\n\
            100.101.102.103:5555     device product:panther model:Pixel_9 device:panther transport_id:4\n\
            192.168.1.20:5555       offline\n\
            R58N123ABC             unauthorized usb:1-1 transport_id:5\n\n";
        let devices = parse_devices(output);
        assert_eq!(devices.len(), 4);
        assert!(devices[0].usb && devices[0].is_ready());
        assert_eq!(devices[0].model.as_deref(), Some("Pixel 9"));
        assert!(!devices[1].usb && devices[1].is_ready());
        assert!(!devices[2].is_ready());
        assert_eq!(devices[3].state, "unauthorized");
        assert!(parse_devices("* daemon started successfully\nList of devices attached\n").is_empty());
    }

    #[test]
    fn classifies_connect_replies() {
        assert_eq!(parse_connect("connected to 192.168.1.20:5555\n"), Ok(()));
        assert_eq!(parse_connect("already connected to 100.101.102.103:5555"), Ok(()));
        assert_eq!(
            parse_connect("failed to connect to '192.168.1.20:5555': No route to host"),
            Err(ConnectFailure::NoRoute)
        );
        assert_eq!(
            parse_connect("failed to connect to '10.0.0.2:5555': Connection refused"),
            Err(ConnectFailure::Refused)
        );
        assert_eq!(
            parse_connect("failed to connect to '10.0.0.2:5555': Operation timed out"),
            Err(ConnectFailure::NoAnswer)
        );
        assert_eq!(
            parse_connect("failed to authenticate to 10.0.0.2:5555"),
            Err(ConnectFailure::Unauthorized)
        );
    }

    #[test]
    fn explains_failures_with_the_address() {
        let text = ConnectFailure::Refused.explain("10.0.0.2:5555");
        assert!(text.contains("10.0.0.2:5555") && text.contains("Set up wireless"), "{text}");
    }

    #[test]
    fn parses_mdns_services() {
        let output = "List of discovered mdns services\n\
            adb-ABCD1234EFGH-AbCdEf\t_adb-tls-connect._tcp\t192.168.1.20:37123\n\
            adb-ABCD1234EFGH-AbCdEf\t_adb-tls-pairing._tcp\t192.168.1.20:41000\n";
        let phones = parse_mdns(output);
        assert_eq!(
            phones,
            vec![AdvertisedPhone { name: "adb-ABCD1234EFGH-AbCdEf".into(), address: "192.168.1.20:37123".into() }]
        );
        assert!(phones[0].has_serial_number("ABCD1234EFGH"));
        assert!(!phones[0].has_serial_number("ABCD"));
    }

    #[test]
    fn candidates_include_homebrew_and_sdk() {
        let list = candidates(Some(Path::new("/Applications/PhoneBridge.app/Contents/Resources/adb")));
        assert!(list.iter().any(|p| p.ends_with("Resources/adb")));
        assert!(list.iter().any(|p| p == Path::new("/opt/homebrew/bin/adb")));
        assert!(list.iter().any(|p| p.ends_with("Library/Android/sdk/platform-tools/adb")));
    }
}
