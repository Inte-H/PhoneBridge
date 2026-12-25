//! Finds a service on the local network through macOS's own Bonjour
//! (dns_sd.h), which keeps answering when adb's separate discovery loses track.

use std::cell::RefCell;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::net::{SocketAddr, ToSocketAddrs};
use std::ptr;
use std::time::{Duration, Instant};

const RESOLVE_WAIT: Duration = Duration::from_millis(1500);
const FLAG_ADD: u32 = 0x2;
/// kDNSServiceErr_PolicyDenied
const POLICY_DENIED: i32 = -65570;

/// Filled in by the callbacks, through the context pointer. Bonjour reports
/// some errors, a missing permission among them, only there.
type Names = RefCell<Result<Vec<String>, i32>>;
type Host = RefCell<Result<Option<(String, u16)>, i32>>;

type ServiceRef = *mut c_void;
type BrowseReply =
    extern "C" fn(ServiceRef, u32, u32, i32, *const c_char, *const c_char, *const c_char, *mut c_void);
type ResolveReply = extern "C" fn(
    ServiceRef,
    u32,
    u32,
    i32,
    *const c_char,
    *const c_char,
    u16,
    u16,
    *const u8,
    *mut c_void,
);

// Part of libSystem, which every macOS program links.
extern "C" {
    fn DNSServiceBrowse(
        service: *mut ServiceRef,
        flags: u32,
        interface: u32,
        kind: *const c_char,
        domain: *const c_char,
        reply: BrowseReply,
        context: *mut c_void,
    ) -> i32;
    fn DNSServiceResolve(
        service: *mut ServiceRef,
        flags: u32,
        interface: u32,
        name: *const c_char,
        kind: *const c_char,
        domain: *const c_char,
        reply: ResolveReply,
        context: *mut c_void,
    ) -> i32;
    fn DNSServiceRefSockFD(service: ServiceRef) -> c_int;
    fn DNSServiceProcessResult(service: ServiceRef) -> i32;
    fn DNSServiceRefDeallocate(service: ServiceRef);
}

/// Browses for `kind` (such as `_http._tcp`) and hands `attempt` each address
/// of every service whose name `wanted` accepts, until it returns something or
/// `wait` is over. `Err` means that Bonjour itself couldn't be used.
pub(crate) fn find<T>(
    kind: &str,
    wait: Duration,
    wanted: impl Fn(&str) -> bool,
    mut attempt: impl FnMut(SocketAddr) -> Option<T>,
) -> Result<Option<T>, String> {
    let deadline = Instant::now() + wait;
    let names: Names = RefCell::new(Ok(Vec::new()));
    let kind_text = c_string(kind)?;
    let query = Query::start(|service| {
        // SAFETY: the strings outlive the call, and `names` outlives the
        // query, which is declared after it and so dropped first.
        unsafe {
            DNSServiceBrowse(
                service,
                0,
                0,
                kind_text.as_ptr(),
                c"local.".as_ptr(),
                on_browse,
                ptr::from_ref(&names).cast_mut().cast(),
            )
        }
    })?;
    loop {
        if !query.process(deadline)? {
            return Ok(None);
        }
        let found = names.replace(Ok(Vec::new())).map_err(explain)?;
        for name in found.iter().filter(|name| wanted(name)) {
            for address in resolve(name, &kind_text)? {
                if let Some(result) = attempt(address) {
                    return Ok(Some(result));
                }
            }
        }
    }
}

fn resolve(name: &str, kind: &CStr) -> Result<Vec<SocketAddr>, String> {
    let deadline = Instant::now() + RESOLVE_WAIT;
    let host: Host = RefCell::new(Ok(None));
    let name = c_string(name)?;
    let query = Query::start(|service| {
        // SAFETY: as in `find`, with `host` in place of `names`.
        unsafe {
            DNSServiceResolve(
                service,
                0,
                0,
                name.as_ptr(),
                kind.as_ptr(),
                c"local.".as_ptr(),
                on_resolve,
                ptr::from_ref(&host).cast_mut().cast(),
            )
        }
    })?;
    let answered = query.process(deadline)?;
    drop(query);
    let (host, port) = match host.into_inner() {
        Ok(Some(found)) if answered => found,
        Err(POLICY_DENIED) => return Err(explain(POLICY_DENIED)),
        // Gone again, or listed from before: another answer may still come.
        _ => return Ok(Vec::new()),
    };
    // The system resolver knows .local names.
    match (host.trim_end_matches('.'), port).to_socket_addrs() {
        Ok(addresses) => {
            let mut addresses: Vec<_> = addresses.collect();
            addresses.sort_by_key(SocketAddr::is_ipv6);
            Ok(addresses)
        }
        Err(error) => {
            log::debug!("logName=bonjourHostUnresolved, error={error}");
            Ok(Vec::new())
        }
    }
}

fn c_string(text: &str) -> Result<CString, String> {
    CString::new(text).map_err(|_| "A service name can't contain a zero byte.".to_owned())
}

/// A running query, ended when dropped.
struct Query(ServiceRef);

impl Query {
    fn start(begin: impl FnOnce(*mut ServiceRef) -> i32) -> Result<Self, String> {
        let mut service = ptr::null_mut();
        match begin(&mut service) {
            0 => Ok(Self(service)),
            error => Err(explain(error)),
        }
    }

    /// Waits for answers and runs their callbacks; `false` once `deadline` passes.
    fn process(&self, deadline: Instant) -> Result<bool, String> {
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            // SAFETY: the reference stays valid until it is dropped.
            let fd = unsafe { DNSServiceRefSockFD(self.0) };
            let mut poll = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
            let millis = c_int::try_from(left.as_millis()).unwrap_or(c_int::MAX);
            // SAFETY: one valid pollfd, as the count says.
            match unsafe { libc::poll(&mut poll, 1, millis) } {
                0 => return Ok(false),
                ready if ready > 0 => {
                    // SAFETY: as above; the callbacks run inside this call.
                    let error = unsafe { DNSServiceProcessResult(self.0) };
                    return if error == 0 { Ok(true) } else { Err(explain(error)) };
                }
                _ => {
                    let error = std::io::Error::last_os_error();
                    if error.kind() != std::io::ErrorKind::Interrupted {
                        return Err(format!("Couldn't search the network: {error}"));
                    }
                }
            }
        }
    }
}

impl Drop for Query {
    fn drop(&mut self) {
        // SAFETY: created by a successful start, and released only here.
        unsafe { DNSServiceRefDeallocate(self.0) }
    }
}

fn explain(error: i32) -> String {
    if error == POLICY_DENIED {
        "macOS doesn't let PhoneBridge search the network. Allow it in System Settings › Privacy & Security › \
         Local Network."
            .to_owned()
    } else {
        format!("Couldn't search the network (Bonjour error {error}).")
    }
}

extern "C" fn on_browse(
    _service: ServiceRef,
    flags: u32,
    _interface: u32,
    error: i32,
    name: *const c_char,
    _kind: *const c_char,
    _domain: *const c_char,
    context: *mut c_void,
) {
    // SAFETY: the `names` given to DNSServiceBrowse.
    let names = unsafe { &*context.cast::<Names>() };
    if error != 0 {
        *names.borrow_mut() = Err(error);
    } else if flags & FLAG_ADD != 0 {
        // SAFETY: Bonjour passes a valid name when there is no error.
        let name = unsafe { CStr::from_ptr(name) }.to_string_lossy().into_owned();
        if let Ok(names) = names.borrow_mut().as_mut() {
            names.push(name);
        }
    }
}

extern "C" fn on_resolve(
    _service: ServiceRef,
    _flags: u32,
    _interface: u32,
    error: i32,
    _full_name: *const c_char,
    host: *const c_char,
    port: u16,
    _text_length: u16,
    _text: *const u8,
    context: *mut c_void,
) {
    // SAFETY: the `host` given to DNSServiceResolve.
    let found = unsafe { &*context.cast::<Host>() };
    *found.borrow_mut() = if error == 0 {
        // SAFETY: Bonjour passes a valid host when there is no error.
        let name = unsafe { CStr::from_ptr(host) }.to_string_lossy().into_owned();
        Ok(Some((name, u16::from_be(port))))
    } else {
        Err(error)
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn finds_an_advertised_service() {
        let name = format!("phonebridge-test-{}", std::process::id());
        let kind = "_pbtest._tcp";
        let mut advertiser =
            Command::new("/usr/bin/dns-sd").args(["-R", &name, kind, "local", "4242"]).spawn().unwrap();
        let found = find(kind, Duration::from_secs(5), |found| found == name, |address| Some(address.port()));
        let other = find(kind, Duration::from_millis(300), |found| found == "someone-else", |_| Some(()));
        advertiser.kill().unwrap();
        advertiser.wait().unwrap();
        assert_eq!(found, Ok(Some(4242)));
        assert_eq!(other, Ok(None));
    }

    #[test]
    fn passes_on_errors_that_only_the_callback_gets() {
        let names: Names = RefCell::new(Ok(Vec::new()));
        let none = ptr::null();
        on_browse(ptr::null_mut(), 0, 0, POLICY_DENIED, none, none, none, ptr::from_ref(&names).cast_mut().cast());
        assert_eq!(names.into_inner(), Err(POLICY_DENIED));
    }

    #[test]
    fn explains_a_missing_permission() {
        assert!(explain(-65570).contains("Local Network"));
        assert!(explain(-65537).contains("-65537"));
    }
}
