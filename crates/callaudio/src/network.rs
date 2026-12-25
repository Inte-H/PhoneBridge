//! Finds the phone the way the user chose: USB cable, the same Wi-Fi or wired
//! network, the phone's hotspot, Tailscale, or an address they typed. Nothing
//! here is tied to one phone or Mac; every address is discovered or entered.

use std::net::{IpAddr, Ipv4Addr, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::adb::{Adb, AdbDevice, AdvertisedPhone, ConnectFailure, WIRELESS_DEBUGGING_SERVICE};

/// The port `adb tcpip` makes the phone listen on.
pub const ADB_PORT: u16 = 5555;
const PROBE_TIMEOUT: Duration = Duration::from_millis(1500);
/// A freshly started adb server takes up to about three seconds to list a phone.
const DISCOVERY_WAIT: Duration = Duration::from_millis(3500);
const NOTHING_ANSWERED: &str = "nothing answered at";
const AUTHORIZE_WAIT: Duration = Duration::from_secs(4);
const TAILSCALE_CLIS: [&str; 3] = [
    "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
    "/opt/homebrew/bin/tailscale",
    "/usr/local/bin/tailscale",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConnectionMode {
    /// USB when plugged in, otherwise the first wireless route that answers.
    #[default]
    Automatic,
    Usb,
    /// Same Wi-Fi or wired network: the address saved during wireless
    /// set-up, or a phone advertising Android's wireless debugging.
    Wifi,
    /// The Mac's Wi-Fi joined to the phone's hotspot.
    Hotspot,
    Tailscale,
    /// An address the user typed: `host` or `host:port`.
    Address,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Via {
    Usb,
    Wifi,
    Hotspot,
    /// Tailscale, directly across the internet (or a path not yet known).
    Tailscale,
    /// Tailscale, directly over the network both are on: a LAN or the phone's hotspot.
    TailscaleLocal,
    /// Tailscale, through one of its relay servers: works anywhere, with more delay.
    TailscaleRelay,
    Address,
    /// Straight to a paired phone's companion app, without adb.
    Paired,
}

impl Via {
    pub fn label(self) -> &'static str {
        match self {
            Self::Usb => "USB cable",
            Self::Wifi => "Wi-Fi",
            Self::Hotspot => "the phone's hotspot",
            Self::Tailscale => "Tailscale (direct)",
            Self::TailscaleLocal => "Tailscale (same network)",
            Self::TailscaleRelay => "Tailscale (relayed)",
            Self::Address => "a custom address",
            Self::Paired => "Wi-Fi (paired, without adb)",
        }
    }

    /// Audio held back to ride out the link's jitter, in milliseconds.
    pub fn buffer_ms(self) -> u32 {
        match self {
            Self::Usb => 60,
            Self::Wifi | Self::Hotspot | Self::Address | Self::TailscaleLocal | Self::Paired => 100,
            Self::Tailscale | Self::TailscaleRelay => 150,
        }
    }

    fn is_tailscale(self) -> bool {
        matches!(self, Self::Tailscale | Self::TailscaleLocal | Self::TailscaleRelay)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConnectionPrefs {
    pub mode: ConnectionMode,
    /// `ip:port` saved by [`set_up_wireless`].
    pub wifi_address: Option<String>,
    pub custom_address: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// The adb serial: a USB serial number or `ip:port`.
    pub serial: String,
    pub via: Via,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TailscalePeer {
    pub name: String,
    pub address: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WirelessSetup {
    /// `ip:port` on each of the phone's Wi-Fi interfaces, the Wi-Fi client first.
    pub addresses: Vec<String>,
}

pub fn find_phone(adb: &Adb, prefs: &ConnectionPrefs) -> Result<Target, String> {
    let devices = adb.devices().map_err(|error| error.to_string())?;
    match prefs.mode {
        ConnectionMode::Usb => usb(&devices),
        ConnectionMode::Wifi => wifi(adb, &devices, prefs.wifi_address.as_deref()),
        ConnectionMode::Hotspot => hotspot(adb, &devices),
        ConnectionMode::Tailscale => tailscale(adb, &devices),
        ConnectionMode::Address => {
            let typed = prefs
                .custom_address
                .as_deref()
                .ok_or("Type the phone's address in Settings first.")?;
            connect_checked(adb, &devices, &normalize_address(typed)?, Via::Address)
        }
        ConnectionMode::Automatic => automatic(adb, &devices, prefs),
    }
}

/// How Tailscale reaches `ip` right now. `tailscale ping` keeps trying until
/// a direct path forms, so its last answer is the most current one.
pub fn tailscale_route(ip: &str) -> Option<Via> {
    let output = Command::new(tailscale_cli()?)
        .args(["ping", "--c", "4", "--timeout", "2s", ip])
        .output()
        .ok()?;
    parse_tailscale_ping(&String::from_utf8_lossy(&output.stdout))
}

fn tailscale_cli() -> Option<PathBuf> {
    TAILSCALE_CLIS.iter().map(PathBuf::from).find(|path| path.exists())
}

/// With the phone on USB: turns on adb over Wi-Fi (until the phone restarts)
/// and returns the addresses to reach it at.
pub fn set_up_wireless(adb: &Adb) -> Result<WirelessSetup, String> {
    let devices = adb.devices().map_err(|error| error.to_string())?;
    let target = usb(&devices)?;
    let interfaces = adb
        .shell(&target.serial, "ip -f inet addr")
        .map_err(|error| error.to_string())?;
    let addresses = parse_phone_addresses(&interfaces)
        .into_iter()
        .map(|ip| format!("{ip}:{ADB_PORT}"))
        .collect();
    adb.tcpip(&target.serial, ADB_PORT).map_err(|error| error.to_string())?;
    Ok(WirelessSetup { addresses })
}

/// The router of the Mac's Wi-Fi network. On the phone's hotspot that is the phone.
pub fn wifi_router() -> Option<String> {
    let ports = Command::new("/usr/sbin/networksetup")
        .arg("-listallhardwareports")
        .output()
        .ok()?;
    let interface = parse_wifi_interface(&String::from_utf8_lossy(&ports.stdout))?;
    let router = Command::new("/usr/sbin/ipconfig")
        .args(["getoption", &interface, "router"])
        .output()
        .ok()?;
    let router = String::from_utf8_lossy(&router.stdout).trim().to_owned();
    router.parse::<Ipv4Addr>().ok().map(|_| router)
}

pub fn tailscale_android_peers() -> Result<Vec<TailscalePeer>, String> {
    let cli = tailscale_cli().ok_or("Tailscale isn't installed on this Mac (tailscale.com/download).")?;
    let output = Command::new(cli)
        .args(["status", "--json"])
        .output()
        .map_err(|error| format!("Couldn't run Tailscale: {error}"))?;
    if !output.status.success() {
        return Err("Tailscale isn't running or signed in on this Mac.".to_owned());
    }
    parse_tailscale_status(&String::from_utf8_lossy(&output.stdout))
}

fn usb(devices: &[AdbDevice]) -> Result<Target, String> {
    if let Some(device) = devices.iter().find(|d| d.usb && d.is_ready()) {
        return Ok(Target { serial: device.serial.clone(), via: Via::Usb });
    }
    if devices.iter().any(|d| d.usb && d.state == "unauthorized") {
        return Err("The phone is plugged in but hasn't allowed this Mac. \
                    Unlock it and tap Allow on the USB debugging prompt."
            .to_owned());
    }
    Err("No phone on USB. Plug it in with a cable and turn on USB debugging \
         (Settings › Developer options)."
        .to_owned())
}

fn wifi(adb: &Adb, devices: &[AdbDevice], saved: Option<&str>) -> Result<Target, String> {
    let mut last_error = None;
    if let Some(address) = saved {
        match connect_checked(adb, devices, address, Via::Wifi) {
            Ok(target) => return Ok(target),
            Err(error) => last_error = Some(error),
        }
    }
    match advertised(adb, devices) {
        Ok(target) => return Ok(target),
        Err(error) => last_error = error.or(last_error),
    }
    Err(last_error.unwrap_or_else(|| {
        "No Wi-Fi address for the phone yet. Plug it in with the USB cable once \
         and use “Set up wireless”."
            .to_owned()
    }))
}

/// A phone on this network advertising Android's wireless debugging. The
/// error is `None` when no phone advertises it.
fn advertised(adb: &Adb, devices: &[AdbDevice]) -> Result<Target, Option<String>> {
    let deadline = Instant::now() + DISCOVERY_WAIT;
    let mut tried = Vec::new();
    let mut last_error = None;
    loop {
        for phone in lookup(adb) {
            if tried.contains(&phone.address) {
                continue;
            }
            match connect_checked(adb, devices, &phone.address, Via::Wifi) {
                Ok(target) => return Ok(target),
                Err(error) => last_error = Some(error),
            }
            tried.push(phone.address);
        }
        if Instant::now() >= deadline {
            return Err(last_error);
        }
        thread::sleep(Duration::from_millis(250));
    }
}

/// The phone behind `relayed`, reached directly because it advertises itself
/// on this network. Other phones are left alone, and nothing waits for one to
/// appear: the relay already works.
fn advertised_directly(adb: &Adb, devices: &[AdbDevice], relayed: &Target) -> Option<Target> {
    let phones = lookup(adb);
    if phones.is_empty() {
        return None;
    }
    let number = adb.shell(&relayed.serial, "getprop ro.serialno").ok()?;
    let phone = phones.iter().find(|phone| phone.has_serial_number(number.trim()))?;
    connect_checked(adb, devices, &phone.address, Via::Wifi).ok()
}

fn lookup(adb: &Adb) -> Vec<AdvertisedPhone> {
    adb.mdns_phones().unwrap_or_else(|error| {
        log::warn!("logName=mdnsLookupFailed, error={error}");
        Vec::new()
    })
}

fn hotspot(adb: &Adb, devices: &[AdbDevice]) -> Result<Target, String> {
    let router = wifi_router().ok_or(
        "The Mac's Wi-Fi isn't connected. Turn on the phone's hotspot and join it from the Mac's Wi-Fi menu.",
    )?;
    let address = format!("{router}:{ADB_PORT}");
    if !answers(&address) {
        return Err(format!(
            "The Mac's Wi-Fi router ({router}) isn't the phone. Join the phone's hotspot \
             from the Mac's Wi-Fi menu; if you have, set up wireless with the cable again \
             (the phone forgets it when it restarts)."
        ));
    }
    connect_checked(adb, devices, &address, Via::Hotspot)
}

fn tailscale(adb: &Adb, devices: &[AdbDevice]) -> Result<Target, String> {
    let peers = tailscale_android_peers()?;
    if peers.is_empty() {
        return Err("No Android phone is online in Tailscale. Open Tailscale on the phone \
                    and sign in with the same account."
            .to_owned());
    }
    let mut last_error = String::new();
    for peer in peers {
        match connect_checked(adb, devices, &format!("{}:{ADB_PORT}", peer.address), Via::Tailscale) {
            Ok(target) => return Ok(target),
            Err(error) => last_error = error,
        }
    }
    Err(last_error)
}

fn automatic(adb: &Adb, devices: &[AdbDevice], prefs: &ConnectionPrefs) -> Result<Target, String> {
    if let Ok(target) = usb(devices) {
        return Ok(target);
    }
    let peers = tailscale_android_peers().unwrap_or_else(|reason| {
        log::debug!("logName=tailscaleSkipped, reason={reason:?}");
        Vec::new()
    });
    let router = wifi_router();
    let candidates = wireless_candidates(&peers, router.as_deref(), prefs.wifi_address.as_deref(), devices);
    wireless(adb, devices, candidates)
}

/// The first direct route that works: `candidates` in order, then a phone
/// advertising itself on this network. A relayed one is the last resort.
fn wireless(adb: &Adb, devices: &[AdbDevice], candidates: Vec<(String, Via)>) -> Result<Target, String> {
    let mut relayed: Option<Target> = None;
    let mut last_error = None;
    let mut router_error = None;
    for (address, via) in candidates {
        // adb connects to every paired device it discovers; with a relay in
        // hand, `advertised_directly` picks the right one.
        if relayed.is_some() && address.contains(WIRELESS_DEBUGGING_SERVICE) {
            continue;
        }
        match connect_checked(adb, devices, &address, via) {
            // Kept in case nothing direct answers: relays work anywhere, but add delay.
            Ok(target) if target.via == Via::TailscaleRelay => {
                relayed.get_or_insert(target);
            }
            Ok(target) => return Ok(target),
            // On most networks the router isn't the phone, so this explains nothing.
            Err(error) if via == Via::Hotspot && error.starts_with(NOTHING_ANSWERED) => router_error = Some(error),
            Err(error) => last_error = Some(error),
        }
    }
    // Looked up last, so a phone found any other way connects without the wait.
    if let Some(relayed) = relayed {
        return Ok(advertised_directly(adb, devices, &relayed).unwrap_or(relayed));
    }
    advertised(adb, devices).map_err(|error| {
        // The user's own phone explains more than a stranger's on the same network.
        let last_error = last_error.or(error).or(router_error);
        let tried = last_error.map(|error| format!(" ({error})")).unwrap_or_default();
        format!(
            "Couldn't find the phone{tried}. Plug it in with a USB cable, or set up a wireless \
             connection in Settings."
        )
    })
}

/// The order Automatic tries wireless routes in. Tailscale comes first: it is
/// one address on every network, so the link survives the Mac changing
/// networks, and it goes direct whenever both are on the same one. Then the
/// phone's hotspot, the saved Wi-Fi address, and any other connection adb has.
fn wireless_candidates(
    peers: &[TailscalePeer],
    router: Option<&str>,
    saved_wifi: Option<&str>,
    devices: &[AdbDevice],
) -> Vec<(String, Via)> {
    let mut candidates: Vec<(String, Via)> = peers
        .iter()
        .map(|peer| (format!("{}:{ADB_PORT}", peer.address), Via::Tailscale))
        .collect();
    if let Some(router) = router {
        candidates.push((format!("{router}:{ADB_PORT}"), Via::Hotspot));
    }
    if let Some(saved) = saved_wifi {
        candidates.push((saved.to_owned(), Via::Wifi));
    }
    for device in devices.iter().filter(|d| !d.usb && d.is_ready()) {
        candidates.push((device.serial.clone(), classify(&device.serial, router)));
    }
    let mut seen = std::collections::HashSet::new();
    candidates.retain(|(address, _)| seen.insert(address.clone()));
    candidates
}

/// Connects to `address`, first checking that a connection adb already lists
/// still works: one left over from another network can look ready for
/// minutes. Tailscale routes come back labelled with the path they take.
fn connect_checked(adb: &Adb, devices: &[AdbDevice], address: &str, via: Via) -> Result<Target, String> {
    let listed = devices.iter().any(|d| d.serial == address && d.is_ready());
    let target = if listed && adb.responds(address) {
        Target { serial: address.to_owned(), via }
    } else {
        if listed {
            log::debug!("logName=staleAdbConnection, via={}", via.label());
            if let Err(error) = adb.disconnect(address) {
                log::debug!("logName=staleAdbDisconnectFailed, error={error}");
            }
        }
        if !answers(address) {
            return Err(format!("{NOTHING_ANSWERED} {address}"));
        }
        reach(adb, address, via)?
    };
    Ok(with_tailscale_route(target))
}

fn with_tailscale_route(target: Target) -> Target {
    if !target.via.is_tailscale() {
        return target;
    }
    let host = target.serial.rsplit_once(':').map_or(target.serial.as_str(), |(host, _)| host);
    match tailscale_route(host) {
        Some(via) => Target { via, ..target },
        None => target,
    }
}

/// Connects adb to `address` and waits for the phone to accept this Mac.
fn reach(adb: &Adb, address: &str, via: Via) -> Result<Target, String> {
    let target = || Target { serial: address.to_owned(), via };
    match adb.connect(address).map_err(|error| error.to_string())? {
        Ok(()) => {}
        Err(failure) => return Err(failure.explain(address)),
    }
    let deadline = Instant::now() + AUTHORIZE_WAIT;
    loop {
        let state = adb
            .devices()
            .map_err(|error| error.to_string())?
            .into_iter()
            .find(|d| d.serial == address)
            .map(|d| d.state);
        match state.as_deref() {
            Some("device") => return Ok(target()),
            Some("unauthorized") if Instant::now() >= deadline => {
                return Err(ConnectFailure::Unauthorized.explain(address))
            }
            Some(other) if Instant::now() >= deadline => {
                return Err(format!("{address} is {other}. Unlock the phone and try again."))
            }
            None => return Err(format!("adb lost the connection to {address}.")),
            Some(_) => thread::sleep(Duration::from_millis(250)),
        }
    }
}

fn answers(address: &str) -> bool {
    address
        .to_socket_addrs()
        .ok()
        .and_then(|mut addresses| addresses.next())
        .is_some_and(|socket| TcpStream::connect_timeout(&socket, PROBE_TIMEOUT).is_ok())
}

fn classify(serial: &str, router: Option<&str>) -> Via {
    let host = serial.rsplit_once(':').map_or(serial, |(host, _)| host);
    match host.parse::<Ipv4Addr>() {
        Ok(ip) if is_tailscale(ip) => Via::Tailscale,
        _ if router == Some(host) => Via::Hotspot,
        _ => Via::Wifi,
    }
}

/// Tailscale hands out addresses from the 100.64.0.0/10 shared range.
fn is_tailscale(ip: Ipv4Addr) -> bool {
    let [first, second, ..] = ip.octets();
    first == 100 && (64..=127).contains(&second)
}

/// Accepts `host` or `host:port` (port defaults to 5555).
pub fn normalize_address(typed: &str) -> Result<String, String> {
    let typed = typed.trim();
    let (host, port) = match typed.rsplit_once(':') {
        Some((host, port)) => {
            let port: u16 = port
                .parse()
                .ok()
                .filter(|port| *port > 0)
                .ok_or_else(|| format!("“{port}” isn't a port number."))?;
            (host, port)
        }
        None => (typed, ADB_PORT),
    };
    let valid_host = !host.is_empty()
        && host.len() <= 253
        && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
    if !valid_host {
        return Err(format!("“{typed}” isn't an IP address or host name."));
    }
    Ok(format!("{host}:{port}"))
}

/// IPv4 addresses on the phone's Wi-Fi interfaces from `ip -f inet addr`.
pub fn parse_phone_addresses(output: &str) -> Vec<String> {
    let mut found: Vec<(String, String)> = output
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("inet "))
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let ip = fields.get(1)?.split('/').next()?.to_owned();
            let interface = (*fields.last()?).to_owned();
            interface.starts_with("wlan").then_some((interface, ip))
        })
        .collect();
    // wlan0 is the Wi-Fi client; higher numbers are usually the hotspot.
    found.sort();
    found.into_iter().map(|(_, ip)| ip).collect()
}

pub fn parse_wifi_interface(ports: &str) -> Option<String> {
    let mut lines = ports.lines().map(str::trim);
    while let Some(line) = lines.next() {
        if line == "Hardware Port: Wi-Fi" {
            return lines.next()?.strip_prefix("Device: ").map(str::to_owned);
        }
    }
    None
}

/// The route in `tailscale ping` output, from its last `pong ... via X in Nms`.
pub fn parse_tailscale_ping(output: &str) -> Option<Via> {
    let via = output
        .lines()
        .filter(|line| line.trim_start().starts_with("pong from"))
        .filter_map(|line| line.split(" via ").nth(1)?.split(" in ").next())
        .next_back()?
        .trim();
    if via.starts_with("DERP(") {
        return Some(Via::TailscaleRelay);
    }
    let host = endpoint_host(via)?;
    Some(if is_local(host) { Via::TailscaleLocal } else { Via::Tailscale })
}

/// The host of `1.2.3.4:41641` or `[2001:db8::1]:41641`.
fn endpoint_host(endpoint: &str) -> Option<IpAddr> {
    let host = match endpoint.strip_prefix('[') {
        Some(rest) => rest.split_once(']')?.0,
        None => endpoint.rsplit_once(':')?.0,
    };
    host.parse().ok()
}

/// An address on the network the Mac itself is on: a LAN or the phone's hotspot.
fn is_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_private() || ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_unique_local() || ip.is_unicast_link_local(),
    }
}

pub fn parse_tailscale_status(json: &str) -> Result<Vec<TailscalePeer>, String> {
    let status: serde_json::Value =
        serde_json::from_str(json).map_err(|error| format!("Unreadable Tailscale status: {error}"))?;
    let Some(peers) = status.get("Peer").and_then(|peers| peers.as_object()) else {
        return Ok(Vec::new());
    };
    Ok(peers
        .values()
        .filter(|peer| peer.get("OS").and_then(|os| os.as_str()) == Some("android"))
        .filter(|peer| peer.get("Online").and_then(|online| online.as_bool()) == Some(true))
        .filter_map(|peer| {
            let address = peer
                .get("TailscaleIPs")?
                .as_array()?
                .iter()
                .filter_map(|ip| ip.as_str())
                .find(|ip| ip.parse::<Ipv4Addr>().is_ok())?
                .to_owned();
            let name = peer.get("HostName").and_then(|n| n.as_str()).unwrap_or("phone").to_owned();
            Some(TailscalePeer { name, address })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_typed_addresses() {
        assert_eq!(normalize_address(" 192.168.1.20 ").as_deref(), Ok("192.168.1.20:5555"));
        assert_eq!(normalize_address("100.101.102.103:5555").as_deref(), Ok("100.101.102.103:5555"));
        assert_eq!(normalize_address("pixel.lan:6000").as_deref(), Ok("pixel.lan:6000"));
        assert!(normalize_address("").is_err());
        assert!(normalize_address("10.0.0.2:0").is_err());
        assert!(normalize_address("10.0.0.2:http").is_err());
        assert!(normalize_address("evil;rm -rf").is_err());
    }

    #[test]
    fn finds_wifi_addresses_on_the_phone() {
        let output = "1: lo: <LOOPBACK,UP>\n    inet 127.0.0.1/8 scope host lo\n\
            31: rmnet_data6@rmnet_ipa0: <UP>\n    inet 192.0.0.2/27 scope global rmnet_data6\n\
            40: wlan2: <BROADCAST>\n    inet 10.20.30.1/24 brd 10.20.30.255 scope global wlan2\n\
            38: wlan0: <BROADCAST>\n    inet 192.168.1.20/24 brd 192.168.1.255 scope global dynamic wlan0\n";
        assert_eq!(parse_phone_addresses(output), vec!["192.168.1.20", "10.20.30.1"]);
    }

    #[test]
    fn finds_the_macs_wifi_interface() {
        let ports = "Hardware Port: USB 10/100/1000 LAN\nDevice: en7\nEthernet Address: 00:11\n\n\
                     Hardware Port: Wi-Fi\nDevice: en0\nEthernet Address: 00:22\n";
        assert_eq!(parse_wifi_interface(ports).as_deref(), Some("en0"));
        assert_eq!(parse_wifi_interface("Hardware Port: Ethernet\nDevice: en1\n"), None);
    }

    #[test]
    fn reads_online_android_tailscale_peers() {
        let json = r#"{"Peer": {
            "a": {"HostName": "pixel-9", "OS": "android", "Online": true, "TailscaleIPs": ["fd7a::1", "100.101.102.103"]},
            "b": {"HostName": "old-phone", "OS": "android", "Online": false, "TailscaleIPs": ["100.70.0.1"]},
            "c": {"HostName": "laptop", "OS": "linux", "Online": true, "TailscaleIPs": ["100.71.0.1"]}
        }}"#;
        let peers = parse_tailscale_status(json).unwrap();
        assert_eq!(peers, vec![TailscalePeer { name: "pixel-9".into(), address: "100.101.102.103".into() }]);
        assert!(parse_tailscale_status("{}").unwrap().is_empty());
        assert!(parse_tailscale_status("not json").is_err());
    }

    #[test]
    fn classifies_network_serials() {
        assert_eq!(classify("100.101.102.103:5555", None), Via::Tailscale);
        assert_eq!(classify("10.20.30.1:5555", Some("10.20.30.1")), Via::Hotspot);
        assert_eq!(classify("192.168.1.20:5555", Some("192.168.1.1")), Via::Wifi);
    }

    #[test]
    fn buffers_more_on_slower_links() {
        assert!(Via::Usb.buffer_ms() < Via::Wifi.buffer_ms());
        assert_eq!(Via::TailscaleLocal.buffer_ms(), Via::Hotspot.buffer_ms());
        assert!(Via::Wifi.buffer_ms() < Via::Tailscale.buffer_ms());
        assert!(Via::Tailscale.buffer_ms() <= Via::TailscaleRelay.buffer_ms());
    }

    #[test]
    fn reads_the_route_tailscale_ping_found() {
        let relayed = "pong from pixel-9 (100.101.102.103) via DERP(sin) in 187ms\n";
        assert_eq!(parse_tailscale_ping(relayed), Some(Via::TailscaleRelay));

        let same_network = "pong from pixel-9 (100.101.102.103) via 192.168.1.20:41641 in 12ms\n";
        assert_eq!(parse_tailscale_ping(same_network), Some(Via::TailscaleLocal));
        let hotspot = "pong from pixel-9 (100.101.102.103) via 10.20.30.1:41641 in 9ms\n";
        assert_eq!(parse_tailscale_ping(hotspot), Some(Via::TailscaleLocal));

        let internet = "pong from pixel-9 (100.101.102.103) via 203.0.113.7:41641 in 48ms\n";
        assert_eq!(parse_tailscale_ping(internet), Some(Via::Tailscale));
        let ipv6 = "pong from pixel-9 (100.101.102.103) via [2001:db8::7]:41641 in 40ms\n";
        assert_eq!(parse_tailscale_ping(ipv6), Some(Via::Tailscale));
        let ipv6_local = "pong from pixel-9 (100.101.102.103) via [fd00::7]:41641 in 8ms\n";
        assert_eq!(parse_tailscale_ping(ipv6_local), Some(Via::TailscaleLocal));
    }

    #[test]
    fn the_last_pong_wins_and_silence_means_unknown() {
        let upgraded = "pong from pixel-9 (100.101.102.103) via DERP(sin) in 190ms\n\
                        pong from pixel-9 (100.101.102.103) via DERP(sin) in 170ms\n\
                        pong from pixel-9 (100.101.102.103) via 10.20.30.1:41641 in 11ms\n";
        assert_eq!(parse_tailscale_ping(upgraded), Some(Via::TailscaleLocal));
        assert_eq!(parse_tailscale_ping("ping \"100.101.102.103\" timed out\n"), None);
        assert_eq!(parse_tailscale_ping(""), None);
    }

    #[test]
    fn automatic_tries_tailscale_first_then_hotspot_then_wifi() {
        let peers = [TailscalePeer { name: "pixel-9".into(), address: "100.101.102.103".into() }];
        let devices = [
            AdbDevice { serial: "192.168.1.20:5555".into(), state: "device".into(), model: None, usb: false },
            AdbDevice { serial: "10.0.0.9:5555".into(), state: "device".into(), model: None, usb: false },
            AdbDevice { serial: "10.0.0.8:5555".into(), state: "offline".into(), model: None, usb: false },
            AdbDevice { serial: "R58".into(), state: "device".into(), model: None, usb: true },
        ];
        let order = wireless_candidates(&peers, Some("10.20.30.1"), Some("192.168.1.20:5555"), &devices);
        assert_eq!(
            order,
            vec![
                ("100.101.102.103:5555".to_owned(), Via::Tailscale),
                ("10.20.30.1:5555".to_owned(), Via::Hotspot),
                ("192.168.1.20:5555".to_owned(), Via::Wifi),
                ("10.0.0.9:5555".to_owned(), Via::Wifi),
            ],
            "each address once; offline and USB devices left out"
        );
    }

    /// An adb whose `mdns services` advertises `phone` (serial number, address),
    /// if given. Every address it connects to is a ready phone, numbered R58.
    fn advertising_adb(label: &str, phone: Option<(&str, &str)>) -> (Adb, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("phonebridge-mdns-{label}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let service = phone.map_or(String::new(), |(number, address)| {
            format!("adb-{number}-AbCdEf\t_adb-tls-connect._tcp\t{address}\n")
        });
        std::fs::write(dir.join("services"), format!("List of discovered mdns services\n{service}")).unwrap();
        let script = format!(
            "#!/bin/sh\ncd '{}'\ncase \"$1\" in\n\
             mdns) echo asked >> lookups; cat services ;;\n\
             connect) echo \"$2 device\" >> connected; echo \"connected to $2\" ;;\n\
             devices) cat connected ;;\n\
             -s) case \"$2\" in *TAB9*) [ \"$4\" = echo ] && echo ok || echo TAB9 ;; *) echo R58 ;; esac ;;\n\
             esac\n",
            dir.display()
        );
        let path = dir.join("adb");
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        (Adb::locate(Some(&path)).unwrap(), dir)
    }

    fn listening() -> (std::net::TcpListener, String) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        (listener, address)
    }

    #[test]
    fn automatic_finds_an_advertised_phone_when_nothing_else_answers() {
        let (_phone, address) = listening();
        let (closed, router) = listening();
        drop(closed);
        let (adb, dir) = advertising_adb("found", Some(("R58", &address)));
        let target = wireless(&adb, &[], vec![(router, Via::Hotspot)]);
        assert_eq!(target, Ok(Target { serial: address, via: Via::Wifi }));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn automatic_keeps_the_usual_routes_ahead_of_advertised_phones() {
        let (_hotspot, usual) = listening();
        let (_phone, address) = listening();
        let (adb, dir) = advertising_adb("usual", Some(("R58", &address)));
        let target = wireless(&adb, &[], vec![(usual.clone(), Via::Hotspot)]);
        assert_eq!(target, Ok(Target { serial: usual, via: Via::Hotspot }));
        assert!(!dir.join("lookups").exists(), "no lookup when a usual route works");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn automatic_leaves_a_relay_only_for_the_same_phone() {
        let (_relay, relay) = listening();
        let (_phone, address) = listening();
        let relayed = || vec![(relay.clone(), Via::TailscaleRelay)];

        let (adb, dir) = advertising_adb("direct", Some(("R58", &address)));
        assert_eq!(wireless(&adb, &[], relayed()), Ok(Target { serial: address.clone(), via: Via::Wifi }));
        std::fs::remove_dir_all(dir).unwrap();

        let (adb, dir) = advertising_adb("tablet", Some(("TAB9", &address)));
        assert_eq!(wireless(&adb, &[], relayed()).map(|t| t.via), Ok(Via::TailscaleRelay));
        std::fs::remove_dir_all(dir).unwrap();

        let (adb, dir) = advertising_adb("relayed", None);
        assert_eq!(wireless(&adb, &[], relayed()).map(|t| t.via), Ok(Via::TailscaleRelay));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn automatic_keeps_the_relay_when_adb_lists_another_device() {
        let (_relay, relay) = listening();
        let tablet = "adb-TAB9-xyz._adb-tls-connect._tcp".to_owned();
        let listed = AdbDevice { serial: tablet.clone(), state: "device".into(), model: None, usb: false };
        let (adb, dir) = advertising_adb("listed", None);
        let candidates = vec![(relay, Via::TailscaleRelay), (tablet.clone(), Via::Wifi)];
        assert_eq!(wireless(&adb, std::slice::from_ref(&listed), candidates).map(|t| t.via), Ok(Via::TailscaleRelay));
        let alone = wireless(&adb, &[listed], vec![(tablet.clone(), Via::Wifi)]);
        assert_eq!(alone, Ok(Target { serial: tablet, via: Via::Wifi }));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn automatic_prefers_a_direct_usual_route_to_a_relay() {
        let (_relay, relay) = listening();
        let (_phone, saved) = listening();
        let (adb, dir) = advertising_adb("saved", None);
        let candidates = vec![(relay, Via::TailscaleRelay), (saved.clone(), Via::Wifi)];
        assert_eq!(wireless(&adb, &[], candidates), Ok(Target { serial: saved, via: Via::Wifi }));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn automatic_waits_for_adb_to_discover_the_phone() {
        let (_phone, address) = listening();
        let (closed, stranger) = listening();
        drop(closed);
        let (adb, dir) = advertising_adb("late", Some(("X1", &stranger)));
        let services = dir.join("services");
        let late = address.clone();
        let discovery = thread::spawn(move || {
            thread::sleep(Duration::from_millis(600));
            std::fs::write(services, format!("adb-R58-AbCdEf\t_adb-tls-connect._tcp\t{late}\n")).unwrap();
        });
        assert_eq!(wireless(&adb, &[], Vec::new()), Ok(Target { serial: address, via: Via::Wifi }));
        discovery.join().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn automatic_explains_the_users_phone_before_a_strangers() {
        let (closed, own) = listening();
        let (also_closed, stranger) = listening();
        drop((closed, also_closed));
        let (adb, dir) = advertising_adb("stranger", Some(("X1", &stranger)));
        let error = wireless(&adb, &[], vec![(own.clone(), Via::Wifi)]).unwrap_err();
        assert!(error.contains(&own) && !error.contains(&stranger), "{error}");

        let error = wireless(&adb, &[], vec![(own.clone(), Via::Hotspot)]).unwrap_err();
        assert!(error.contains(&stranger) && !error.contains(&own), "a router that isn't the phone: {error}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn automatic_explains_when_no_phone_is_found() {
        let (adb, dir) = advertising_adb("none", None);
        assert!(wireless(&adb, &[], Vec::new()).unwrap_err().contains("Couldn't find the phone"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn automatic_works_without_tailscale_or_wifi() {
        assert_eq!(
            wireless_candidates(&[], Some("10.20.30.1"), None, &[]),
            vec![("10.20.30.1:5555".to_owned(), Via::Hotspot)]
        );
        assert!(wireless_candidates(&[], None, None, &[]).is_empty());
    }

    #[test]
    fn usb_mode_explains_missing_and_unauthorized_phones() {
        let unauthorized = AdbDevice {
            serial: "R58".into(),
            state: "unauthorized".into(),
            model: None,
            usb: true,
        };
        assert!(usb(&[]).unwrap_err().contains("No phone on USB"));
        assert!(usb(&[unauthorized]).unwrap_err().contains("Allow"));
        let ready = AdbDevice { serial: "10BF".into(), state: "device".into(), model: None, usb: true };
        assert_eq!(usb(&[ready]).unwrap(), Target { serial: "10BF".into(), via: Via::Usb });
    }
}
