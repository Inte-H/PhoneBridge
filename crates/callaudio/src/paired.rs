//! The connection to a rooted phone's companion app (android/companion),
//! which runs the helper without adb. TLS 1.3 with a certificate on both
//! sides, each pinned when the two were paired; no certificate authority.
//!
//! The pairing code is the start of the phone's certificate fingerprint and a
//! one-time secret: the Mac checks the certificate before it sends the secret.

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use aws_lc_rs::digest;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::Resumption;
use rustls::crypto::{aws_lc_rs as provider, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{AlertDescription, ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme};
use serde::{Deserialize, Serialize};

use crate::bonjour;
use crate::helper::{parse_info, PhoneSupport};
use crate::protocol::{self, Frame};

const SERVICE: &str = "_phonebridge._tcp";
const NAME_PREFIX: &str = "PhoneBridge-";
/// How much of the fingerprint the phone advertises.
const NAME_CHARS: usize = 16;
const CODE_FINGERPRINT_CHARS: usize = 20;
const CODE_SECRET_CHARS: usize = 8;
const FIND_WAIT: Duration = Duration::from_secs(4);
const CONNECT_TIMEOUT: Duration = Duration::from_millis(1500);
/// Starting the helper on the phone takes about a second.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);
/// How often the phone is asked for a word, which also shows it that this Mac
/// is still here. Silent for this long after being asked, it is gone.
const SILENCE_LIMIT: Duration = Duration::from_secs(10);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST: u8 = b'R';
const ANSWER: u8 = b'A';
const BASE32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairedPhone {
    pub name: String,
    /// Of the phone's certificate: SHA-256 in base32.
    pub fingerprint: String,
}

#[derive(Debug, Clone)]
pub struct PairedLink {
    pub phone: PairedPhone,
    /// Where this Mac's own key is kept.
    pub key_file: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairedError {
    message: String,
    /// The phone wasn't on this network, so whatever adb ran into may matter more.
    away: bool,
}

impl PairedError {
    /// What to tell the user once adb has failed as well, or isn't there (`None`).
    pub fn with_adb(self, adb_error: Option<String>) -> String {
        match adb_error {
            Some(adb_error) if self.away => format!("{} Trying adb: {adb_error}", self.message),
            _ => self.message,
        }
    }
}

impl fmt::Display for PairedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<String> for PairedError {
    fn from(message: String) -> Self {
        Self { message, away: false }
    }
}

impl PairedLink {
    /// Whether call audio can work with this phone.
    pub fn check_support(&self) -> Result<PhoneSupport, PairedError> {
        let mut link = self.request("info")?;
        Ok(parse_info(&read_answer(&mut link)?)?)
    }

    /// Has the phone start its helper; the helper's frames follow.
    pub(crate) fn serve(&self, buffer_ms: u32, mute_phone_mic: bool) -> Result<TlsLink, PairedError> {
        self.request(&format!("serve {buffer_ms}{}", if mute_phone_mic { " mute-mic" } else { "" }))
    }

    fn request(&self, text: &str) -> Result<TlsLink, PairedError> {
        let identity = Identity::load_or_create(&self.key_file)?;
        let link = connect(&identity, &self.phone.fingerprint)?.ok_or_else(|| PairedError {
            message: format!(
                "Couldn't find {} on this Wi-Fi. Check that both are on the same network, and that PhoneBridge \
                 Companion on the phone says it's ready for paired Macs.",
                self.phone.name
            ),
            away: true,
        })?;
        Ok(send_request(link, text)?)
    }
}

/// Pairs with the phone showing `code`, and returns it to be remembered.
pub fn pair_phone(key_file: &Path, code: &str, mac_name: &str) -> Result<PairedPhone, String> {
    let (fingerprint, secret) = split_code(code)?;
    let identity = Identity::load_or_create(key_file)?;
    let link = connect(&identity, &fingerprint)?.ok_or(
        "No phone with that code is on this Wi-Fi. Check the code, and that both are on the same network.",
    )?;
    let fingerprint = link.phone_fingerprint()?;
    let mut link = send_request(link, &format!("pair {secret} {mac_name}"))?;
    let name = read_answer(&mut link)?;
    Ok(PairedPhone { name, fingerprint })
}

fn split_code(code: &str) -> Result<(String, String), String> {
    let letters: String = code
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| match c.to_ascii_uppercase() {
            '0' => 'O',
            '1' => 'I',
            '8' => 'B',
            other => other,
        })
        .collect();
    if letters.len() != CODE_FINGERPRINT_CHARS + CODE_SECRET_CHARS || !letters.bytes().all(|c| BASE32.contains(&c)) {
        return Err("That isn't a pairing code. Type all seven groups the phone shows.".to_owned());
    }
    let (fingerprint, secret) = letters.split_at(CODE_FINGERPRINT_CHARS);
    Ok((fingerprint.to_owned(), secret.to_owned()))
}

/// Connects to the phone whose fingerprint starts with `fingerprint`; `None` if it isn't on this network.
fn connect(identity: &Identity, fingerprint: &str) -> Result<Option<TlsLink>, String> {
    let config = client_config(identity, fingerprint)?;
    let name = format!("{NAME_PREFIX}{}", &fingerprint[..NAME_CHARS]);
    let mut last_error = None;
    // A phone that joined again may still be listed at its old address as well.
    let found = bonjour::find(
        SERVICE,
        FIND_WAIT,
        |found| found.starts_with(&name),
        |address| match TlsLink::open(address, Arc::clone(&config)) {
            Ok(link) => Some(link),
            Err(error) => {
                log::debug!("logName=pairedPhoneAddressFailed, error={error}");
                last_error = Some(explain(&error));
                None
            }
        },
    )?;
    match (found, last_error) {
        (None, Some(error)) => Err(error),
        (found, _) => Ok(found),
    }
}

fn send_request(mut link: TlsLink, text: &str) -> Result<TlsLink, String> {
    protocol::write_frame(&mut link, REQUEST, text.as_bytes()).map_err(|error| explain(&error))?;
    Ok(link)
}

fn read_answer(link: &mut TlsLink) -> Result<String, String> {
    match protocol::read_frame(link) {
        Ok(Some(Frame::Other(ANSWER, text))) => Ok(String::from_utf8_lossy(&text).into_owned()),
        Ok(Some(Frame::Error(reason))) => Err(explain_refusal(&reason)),
        Ok(_) => Err("The phone gave no answer.".to_owned()),
        Err(error) => Err(explain(&error)),
    }
}

const NOT_PAIRED: &str = "The phone doesn't know this Mac. Pair it again in Settings.";

pub(crate) fn explain_refusal(reason: &str) -> String {
    match reason {
        "not paired" => NOT_PAIRED.to_owned(),
        "wrong code" => "The phone didn't accept the code. Tap Pair a Mac there again for a new one.".to_owned(),
        "no root" => "PhoneBridge Companion has no root on the phone. Allow it in the root manager.".to_owned(),
        other => format!("The phone refused: {other}"),
    }
}

fn explain(error: &io::Error) -> String {
    explain_tls(error).unwrap_or_else(|| format!("The connection to the phone failed: {error}"))
}

/// `None` unless the encryption layer itself gave the reason.
pub(crate) fn explain_tls(error: &io::Error) -> Option<String> {
    match error.get_ref().and_then(|inner| inner.downcast_ref::<rustls::Error>()) {
        // Before the phone has seen a certificate it knows, these all mean the same.
        Some(rustls::Error::AlertReceived(
            AlertDescription::CertificateUnknown
            | AlertDescription::BadCertificate
            | AlertDescription::AccessDenied
            | AlertDescription::CertificateRequired,
        )) => Some(NOT_PAIRED.to_owned()),
        Some(rustls::Error::InvalidCertificate(_)) => {
            Some("Another device answered in the phone's place, so nothing was sent to it.".to_owned())
        }
        _ => None,
    }
}

/// This Mac's key and self-signed certificate.
struct Identity {
    certificate: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
}

impl Identity {
    fn load_or_create(path: &Path) -> Result<Self, String> {
        let failed = |error: io::Error| format!("Couldn't use this Mac's key ({}): {error}", path.display());
        match fs::read(path) {
            Ok(pem) => Self::parse(&pem),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let pem = Self::generate()?;
                write_private(path, pem.as_bytes()).map_err(failed)?;
                Self::parse(pem.as_bytes())
            }
            Err(error) => Err(failed(error)),
        }
    }

    fn generate() -> Result<String, String> {
        let make = || {
            let key = rcgen::KeyPair::generate()?;
            let mut params = rcgen::CertificateParams::new(Vec::<String>::new())?;
            params.distinguished_name = rcgen::DistinguishedName::new();
            params.distinguished_name.push(rcgen::DnType::CommonName, "PhoneBridge");
            Ok::<_, rcgen::Error>(params.self_signed(&key)?.pem() + &key.serialize_pem())
        };
        make().map_err(|error| format!("Couldn't make this Mac's key: {error}"))
    }

    fn parse(pem: &[u8]) -> Result<Self, String> {
        let unreadable = |error| format!("This Mac's key for paired phones is damaged: {error}");
        Ok(Self {
            certificate: CertificateDer::from_pem_slice(pem).map_err(unreadable)?,
            key: PrivateKeyDer::from_pem_slice(pem).map_err(unreadable)?,
        })
    }
}

/// Readable by this user only from the start, and never left half-written.
fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let temporary = path.with_extension("tmp");
    match fs::remove_file(&temporary) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(&temporary, path)
}

fn client_config(identity: &Identity, fingerprint: &str) -> Result<Arc<ClientConfig>, String> {
    let crypto = Arc::new(provider::default_provider());
    let verifier = PinnedPhone { fingerprint: fingerprint.to_owned(), crypto: Arc::clone(&crypto) };
    let mut config = ClientConfig::builder_with_provider(crypto)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|error| format!("Couldn't set up encryption: {error}"))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_client_auth_cert(vec![identity.certificate.clone()], identity.key.clone_key())
        .map_err(|error| format!("Couldn't use this Mac's key: {error}"))?;
    config.resumption = Resumption::disabled();
    Ok(Arc::new(config))
}

/// Accepts exactly the phone whose fingerprint starts with `fingerprint`.
#[derive(Debug)]
struct PinnedPhone {
    fingerprint: String,
    crypto: Arc<CryptoProvider>,
}

impl ServerCertVerifier for PinnedPhone {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if self.fingerprint.len() >= CODE_FINGERPRINT_CHARS
            && fingerprint_of(end_entity).starts_with(&self.fingerprint)
        {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::CertificateError::ApplicationVerificationFailure.into())
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("only TLS 1.3 is used".to_owned()))
    }

    /// Proves that the phone holds the certificate's key.
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, dss, &self.crypto.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.crypto.signature_verification_algorithms.supported_schemes()
    }
}

fn fingerprint_of(certificate: &CertificateDer<'_>) -> String {
    base32(digest::digest(&digest::SHA256, certificate).as_ref())
}

/// RFC 4648, without padding.
fn base32(bytes: &[u8]) -> String {
    let mut text = String::new();
    let (mut buffer, mut bits) = (0u32, 0);
    for byte in bytes {
        buffer = (buffer << 8) | u32::from(*byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            text.push(char::from(BASE32[(buffer >> bits) as usize & 31]));
        }
    }
    if bits > 0 {
        text.push(char::from(BASE32[(buffer << (5 - bits)) as usize & 31]));
    }
    text
}

/// A TLS connection one thread reads while another writes. The lock is never
/// held while waiting for the phone to send something.
#[derive(Clone)]
pub(crate) struct TlsLink {
    tls: Arc<Mutex<ClientConnection>>,
    tcp: Arc<TcpStream>,
    /// Kept by the reading side.
    asked: Instant,
}

impl TlsLink {
    fn open(address: SocketAddr, config: Arc<ClientConfig>) -> io::Result<Self> {
        let mut tcp = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT)?;
        tcp.set_nodelay(true)?;
        tcp.set_read_timeout(Some(ANSWER_TIMEOUT))?;
        tcp.set_write_timeout(Some(WRITE_TIMEOUT))?;
        // The name goes unused: the certificate itself is pinned.
        let name = ServerName::from(address.ip());
        let mut tls = ClientConnection::new(config, name).map_err(io::Error::other)?;
        while tls.is_handshaking() {
            tls.complete_io(&mut tcp)?;
        }
        tcp.set_read_timeout(Some(SILENCE_LIMIT))?;
        Ok(Self { tls: Arc::new(Mutex::new(tls)), tcp: Arc::new(tcp), asked: Instant::now() })
    }

    fn phone_fingerprint(&self) -> Result<String, String> {
        let tls = self.lock().map_err(|error| error.to_string())?;
        let certificate = tls.peer_certificates().and_then(<[_]>::first).ok_or("The phone sent no certificate.")?;
        Ok(fingerprint_of(certificate))
    }

    pub(crate) fn shutdown(&self) -> io::Result<()> {
        self.tcp.shutdown(Shutdown::Both)
    }

    fn lock(&self) -> io::Result<MutexGuard<'_, ClientConnection>> {
        self.tls.lock().map_err(|_| io::Error::other("the encrypted link broke"))
    }

    fn send_pending(&self, tls: &mut ClientConnection) -> io::Result<()> {
        while tls.wants_write() {
            tls.write_tls(&mut &*self.tcp)?;
        }
        Ok(())
    }
}

impl Read for TlsLink {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let mut encrypted = [0u8; 8192];
        let mut silent = false;
        loop {
            match self.lock()?.reader().read(buffer) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                done => return done,
            }
            if self.asked.elapsed() >= SILENCE_LIMIT {
                self.asked = Instant::now();
                protocol::write_frame(self, protocol::STATUS, &[])?;
            }
            let received = match (&*self.tcp).read(&mut encrypted) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock && !silent => {
                    silent = true;
                    continue;
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "the phone stopped answering"));
                }
                other => other?,
            };
            let mut tls = self.lock()?;
            let mut rest = &encrypted[..received];
            loop {
                // Reading nothing tells rustls that the connection has ended.
                let taken = tls.read_tls(&mut rest)?;
                if let Err(error) = tls.process_new_packets() {
                    // Tells the phone why, if it is still there.
                    if let Err(unsent) = self.send_pending(&mut tls) {
                        log::debug!("logName=tlsAlertNotSent, error={unsent}");
                    }
                    return Err(io::Error::new(io::ErrorKind::InvalidData, error));
                }
                // After the phone's goodbye rustls takes nothing more, whatever still arrives.
                if taken == 0 || rest.is_empty() {
                    break;
                }
            }
            self.send_pending(&mut tls)?;
        }
    }
}

impl Write for TlsLink {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut tls = self.lock()?;
        let written = tls.writer().write(bytes)?;
        self.send_pending(&mut tls)?;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::server::WebPkiClientVerifier;
    use rustls::{RootCertStore, ServerConfig, ServerConnection, StreamOwned};
    use std::net::TcpListener;
    use std::thread::{self, JoinHandle};

    fn identity() -> Identity {
        Identity::parse(Identity::generate().unwrap().as_bytes()).unwrap()
    }

    /// A phone that knows only `mac`, and answers one request with `answer`.
    fn phone(mac: &Identity, answer: (u8, &'static [u8])) -> (SocketAddr, String, JoinHandle<Option<Vec<u8>>>) {
        let own = identity();
        let fingerprint = fingerprint_of(&own.certificate);
        let mut known = RootCertStore::empty();
        known.add(mac.certificate.clone()).unwrap();
        let crypto = Arc::new(provider::default_provider());
        let clients = WebPkiClientVerifier::builder_with_provider(Arc::new(known), Arc::clone(&crypto)).build().unwrap();
        let config = ServerConfig::builder_with_provider(crypto)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_client_cert_verifier(clients)
            .with_single_cert(vec![own.certificate], own.key)
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let served = thread::spawn(move || {
            let (tcp, _) = listener.accept().unwrap();
            let mut link = StreamOwned::new(ServerConnection::new(Arc::new(config)).unwrap(), tcp);
            let mut header = [0u8; 3];
            link.read_exact(&mut header).ok()?;
            let mut request = vec![0u8; usize::from(header[1])];
            link.read_exact(&mut request).ok()?;
            protocol::write_frame(&mut link, answer.0, answer.1).ok()?;
            Some(request)
        });
        (address, fingerprint, served)
    }

    fn open(mac: &Identity, address: SocketAddr, fingerprint: &str) -> io::Result<TlsLink> {
        TlsLink::open(address, client_config(mac, fingerprint).unwrap())
    }

    #[test]
    fn exchanges_frames_with_the_paired_phone() {
        let mac = identity();
        let (address, fingerprint, served) = phone(&mac, (ANSWER, b"Test phone"));
        let link = open(&mac, address, &fingerprint[..CODE_FINGERPRINT_CHARS]).unwrap();
        assert_eq!(link.phone_fingerprint().unwrap(), fingerprint, "pairing remembers all of it");
        let mut link = send_request(link, "info").unwrap();
        assert_eq!(read_answer(&mut link).unwrap(), "Test phone");
        assert_eq!(served.join().unwrap().unwrap(), b"info");
    }

    #[test]
    fn sends_nothing_to_another_phone() {
        let mac = identity();
        let (address, _, served) = phone(&mac, (ANSWER, b""));
        let expected = fingerprint_of(&identity().certificate);
        let error = open(&mac, address, &expected).err().unwrap();
        assert!(explain(&error).contains("Another device"), "{error}");
        assert_eq!(served.join().unwrap(), None);
    }

    #[test]
    fn a_phone_that_doesnt_know_this_mac_refuses_it() {
        let (address, fingerprint, served) = phone(&identity(), (ANSWER, b"secret"));
        // In TLS 1.3 the refusal arrives after the handshake looks done here.
        let error = open(&identity(), address, &fingerprint)
            .and_then(|mut link| link.read(&mut [0u8; 16]).map(|_| ()))
            .unwrap_err();
        assert!(error.get_ref().is_some_and(|inner| inner.is::<rustls::Error>()), "{error:?}");
        assert_eq!(served.join().unwrap(), None);
    }

    #[test]
    fn ends_when_junk_follows_the_phones_goodbye() {
        let (address, fingerprint, served) = {
            let own = identity();
            let fingerprint = fingerprint_of(&own.certificate);
            let config = ServerConfig::builder_with_provider(Arc::new(provider::default_provider()))
                .with_protocol_versions(&[&rustls::version::TLS13])
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(vec![own.certificate], own.key)
                .unwrap();
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let served = thread::spawn(move || {
                let (mut tcp, _) = listener.accept().unwrap();
                let mut tls = ServerConnection::new(Arc::new(config)).unwrap();
                while tls.is_handshaking() {
                    tls.complete_io(&mut tcp).unwrap();
                }
                tls.send_close_notify();
                let mut last = Vec::new();
                while tls.wants_write() {
                    tls.write_tls(&mut last).unwrap();
                }
                last.resize(last.len() + 7000, 0);
                tcp.write_all(&last).unwrap();
                tcp
            });
            (address, fingerprint, served)
        };
        let mut link = open(&identity(), address, &fingerprint).unwrap();
        let _phone = served.join().unwrap();
        assert!(matches!(link.read(&mut [0u8; 16]), Ok(0) | Err(_)));
    }

    #[test]
    fn adb_problems_show_only_while_the_phone_is_away() {
        let away = PairedError { message: "Not here.".into(), away: true };
        assert_eq!(away.clone().with_adb(Some("unauthorized".into())), "Not here. Trying adb: unauthorized");
        assert_eq!(away.with_adb(None), "Not here.");
        assert_eq!(PairedError::from("Refused.".to_owned()).with_adb(Some("nothing".into())), "Refused.");
    }

    #[test]
    fn never_pins_less_than_a_whole_code() {
        let phone = identity();
        let accepts = |fingerprint: &str| {
            PinnedPhone { fingerprint: fingerprint.to_owned(), crypto: Arc::new(provider::default_provider()) }
                .verify_server_cert(&phone.certificate, &[], &ServerName::try_from("x").unwrap(), &[], UnixTime::now())
                .is_ok()
        };
        let own = fingerprint_of(&phone.certificate);
        assert!(accepts(&own) && accepts(&own[..CODE_FINGERPRINT_CHARS]));
        assert!(!accepts("") && !accepts(&own[..CODE_FINGERPRINT_CHARS - 1]));
    }

    #[test]
    fn reads_typed_codes() {
        let expected = Ok(("ABCDEFGHIJKLMNOPQRST".to_owned(), "UVWX2345".to_owned()));
        assert_eq!(split_code("ABCD-EFGH-IJKL-MNOP-QRST-UVWX-2345"), expected);
        assert_eq!(split_code(" abcdefgh1jklmn0p qrst uvwx 2345 "), expected, "case, spaces and look-alikes");
        for wrong in ["", "ABCD-EFGH", "ABCD-EFGH-IJKL-MNOP-QRST-UVWX-234", "ABCD-EFGH-IJKL-MNOP-QRST-UVWX-2349"] {
            assert!(split_code(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn base32_matches_the_phones() {
        assert_eq!(base32(b"foobar"), "MZXW6YTBOI");
        assert_eq!(base32(b"fooba"), "MZXW6YTB");
    }

    #[test]
    fn keeps_one_private_key() {
        use std::os::unix::fs::PermissionsExt;
        let folder = std::env::temp_dir().join(format!("phonebridge-key-test-{}", std::process::id()));
        let path = folder.join("link-key.pem");
        let first = Identity::load_or_create(&path).unwrap();
        let again = Identity::load_or_create(&path).unwrap();
        assert_eq!(first.certificate, again.certificate);
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        fs::write(&path, "damaged").unwrap();
        assert!(Identity::load_or_create(&path).is_err(), "a damaged key is reported, not replaced");
        fs::remove_dir_all(&folder).unwrap();
    }
}
