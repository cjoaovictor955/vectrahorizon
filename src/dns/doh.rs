//! Synchronous DoH on the caller's bounded worker. No OS resolver fallback.
use super::Provider;
use serde_json::Value;
use std::{
    ffi::c_void,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    ptr::{self, NonNull},
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::E_ACCESSDENIED,
        Networking::{
            WinHttp::*,
            WinSock::{AF_INET, AF_INET6, SOCKADDR_IN, SOCKADDR_IN6, SOCKADDR_STORAGE},
        },
    },
    core::{HRESULT, HSTRING, PCWSTR, w},
};

const A: u64 = 1;
const CNAME: u64 = 5;
const AAAA: u64 = 28;
const MAX_RECORDS: usize = 64;
const MAX_BODY: usize = 64 * 1024;

#[derive(Debug)]
pub(super) struct Answer {
    pub(super) addresses: Vec<IpAddr>,
    pub(super) ttl: Duration,
}

#[derive(Debug)]
enum Failure {
    Transport,
    Invalid,
    Blocked,
    Missing,
}
impl Failure {
    fn message(self) -> &'static str {
        match self {
            Self::Transport => "O servidor DNS seguro não respondeu.",
            Self::Invalid => "Não foi possível validar a resposta DNS.",
            Self::Blocked => "O DNS retornou um endereço bloqueado ou não público.",
            Self::Missing => "Não foi encontrado um endereço para este domínio.",
        }
    }
}
impl From<windows::core::Error> for Failure {
    fn from(_: windows::core::Error) -> Self {
        Self::Transport
    }
}

// Only ASCII DNS hostnames (IDNs must already be in A-label form).
pub(crate) fn valid_host(host: &str) -> bool {
    if host.len() > 253 {
        return false;
    }
    let Some((_, suffix)) = host.rsplit_once('.') else {
        return false;
    };
    let suffix = suffix.to_ascii_lowercase();
    suffix.len() >= 2
        && (suffix.bytes().all(|c| c.is_ascii_alphabetic()) || suffix.starts_with("xn--"))
        && !matches!(
            suffix.as_str(),
            "localhost"
                | "local"
                | "localdomain"
                | "lan"
                | "internal"
                | "home"
                | "corp"
                | "intranet"
                | "private"
                | "arpa"
                | "alt"
                | "onion"
                | "i2p"
                | "test"
                | "example"
                | "invalid"
        )
        && host.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

// Conservative subset of global unicast. Exclude special-use, transition,
// documentation and benchmarking ranges, including IPv4-mapped IPv6.
pub(super) fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            !v4.is_private()
                && !v4.is_link_local()
                && !v4.is_documentation()
                && !matches!(
                    v4.octets(),
                    [0 | 127 | 224..=255, ..]
                        | [100, 64..=127, ..]
                        | [192, 0, 0, _]
                        | [192, 88, 99, _]
                        | [198, 18..=19, ..]
                )
        }
        IpAddr::V6(v6) => {
            let [hi, lo, ..] = v6.segments();
            (0x2000..=0x3fff).contains(&hi)
                && !matches!(
                    (hi, lo),
                    (0x2001, 0..=0x01ff | 0x0db8) | (0x2002, _) | (0x3fff, 0..=0x0fff)
                )
        }
    }
}

fn name(value: &Value) -> Result<&str, Failure> {
    let raw = value.as_str().ok_or(Failure::Invalid)?;
    let host = raw.strip_suffix('.').unwrap_or(raw);
    valid_host(host).then_some(host).ok_or(Failure::Invalid)
}

// None means successful NODATA only. A negative, blocked, malformed or
// truncated reply must never lead to a query through a different path.
fn parse(json: &Value, host: &str, kind: u64, age: u64) -> Result<Option<Answer>, Failure> {
    let [question] = json["Question"]
        .as_array()
        .ok_or(Failure::Invalid)?
        .as_slice()
    else {
        return Err(Failure::Invalid);
    };
    if !name(&question["name"])?.eq_ignore_ascii_case(host)
        || question["type"].as_u64() != Some(kind)
        || json["TC"].as_bool() != Some(false)
        || json["CD"].as_bool() != Some(false)
    {
        return Err(Failure::Invalid);
    }
    match json["Status"].as_u64() {
        Some(0) => {}
        Some(3) => return Err(Failure::Missing),
        _ => return Err(Failure::Invalid),
    }
    let Some(answer) = json.get("Answer") else {
        return Ok(None);
    };
    let records = answer
        .as_array()
        .filter(|a| a.len() <= MAX_RECORDS)
        .ok_or(Failure::Invalid)?;
    let mut ttl = u64::MAX;
    let mut current = host;
    let mut used = 0;
    // The wire order need not be the chain order. Reject unrelated records,
    // cycles, forks and owners containing both CNAME and address records.
    for _ in 0..=12 {
        let mut alias = None;
        let mut addresses = Vec::new();
        for record in records {
            if !name(&record["name"])?.eq_ignore_ascii_case(current) {
                continue;
            }
            used += 1;
            if used > records.len() {
                return Err(Failure::Invalid);
            }
            let seconds = record["TTL"]
                .as_u64()
                .filter(|&n| n <= i32::MAX as u64)
                .ok_or(Failure::Invalid)?;
            ttl = ttl.min(seconds);
            match record["type"].as_u64() {
                Some(CNAME) if alias.is_none() => alias = Some(name(&record["data"])?),
                Some(t) if t == kind => {
                    let ip: IpAddr = record["data"]
                        .as_str()
                        .ok_or(Failure::Invalid)?
                        .parse()
                        .map_err(|_| Failure::Invalid)?;
                    if ip.is_ipv4() != (kind == A) {
                        return Err(Failure::Invalid);
                    }
                    if !public(ip) {
                        return Err(Failure::Blocked);
                    }
                    if !addresses.contains(&ip) {
                        addresses.push(ip);
                    }
                }
                _ => return Err(Failure::Invalid),
            }
        }
        if let Some(next) = alias {
            if crate::google::blocked_host(next) {
                return Err(Failure::Blocked);
            }
            if !addresses.is_empty() {
                return Err(Failure::Invalid);
            }
            current = next;
            continue;
        }
        if used != records.len() {
            return Err(Failure::Invalid);
        }
        return Ok((!addresses.is_empty()).then_some(Answer {
            addresses,
            ttl: Duration::from_secs(ttl.saturating_sub(age)),
        }));
    }
    Err(Failure::Invalid)
}

struct Handle(NonNull<c_void>);
impl Handle {
    fn new(raw: *mut c_void) -> Result<Self, Failure> {
        NonNull::new(raw).map(Self).ok_or(Failure::Transport)
    }

    fn ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    fn set(&self, option: u32, value: u32) -> Result<(), Failure> {
        // SAFETY: used only for DWORD options on live synchronous handles.
        unsafe { WinHttpSetOption(Some(self.ptr()), option, Some(&value.to_ne_bytes()))? };
        Ok(())
    }

    fn number(&self, id: u32) -> windows::core::Result<u32> {
        // Query Age by name. WinHTTP rejects the built-in numeric Age query
        // with ERROR_WINHTTP_INVALID_QUERY_REQUEST on supported Windows builds.
        let (id, header) = match id {
            WINHTTP_QUERY_AGE => (WINHTTP_QUERY_CUSTOM, w!("Age")),
            _ => (id, PCWSTR::null()),
        };
        let mut value = 0u32;
        let mut len = size_of_val(&value) as u32;
        // SAFETY: numeric queries write a DWORD to the initialized output.
        unsafe {
            WinHttpQueryHeaders(
                self.ptr(),
                id | WINHTTP_QUERY_FLAG_NUMBER,
                header,
                Some(ptr::from_mut(&mut value).cast()),
                &mut len,
                ptr::null_mut(),
            )?;
        }
        Ok(value)
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: a unique owner; requests drop before connections and sessions.
        unsafe {
            let _ = WinHttpCloseHandle(self.ptr());
        }
    }
}

/// Resolve this request directly to `ip` while retaining its original TLS name.
///
/// # Safety
/// `handle` must be a live, exclusively used synchronous WinHTTP request
/// before WinHttpSendRequest, with the parent connection and session open.
pub(crate) unsafe fn set_destination(handle: *mut c_void, ip: IpAddr) -> windows::core::Result<()> {
    let numeric: Vec<_> = ip.to_string().encode_utf16().chain([0]).collect();
    // SAFETY: the request is live by contract. The initialized WCHAR array
    // includes its terminator and stays alive for the synchronous call.
    unsafe {
        let bytes = std::slice::from_raw_parts(
            numeric.as_ptr().cast::<u8>(),
            size_of_val(numeric.as_slice()),
        );
        WinHttpSetOption(
            Some(handle),
            WINHTTP_OPTION_RESOLUTION_HOSTNAME,
            Some(bytes),
        )
    }
}

fn matches_peer(remote: &SOCKADDR_STORAGE, expected: IpAddr) -> bool {
    let addr = ptr::from_ref(remote);
    // SAFETY: SOCKADDR_STORAGE is aligned and sized for either sockaddr.
    // Inspect only the representation selected by its address family.
    unsafe {
        match remote.ss_family {
            AF_INET => {
                let peer = &*addr.cast::<SOCKADDR_IN>();
                let ip = Ipv4Addr::from(peer.sin_addr.S_un.S_addr.to_ne_bytes());
                u16::from_be(peer.sin_port) == 443 && expected == IpAddr::V4(ip)
            }
            AF_INET6 => {
                let peer = &*addr.cast::<SOCKADDR_IN6>();
                let ip = Ipv6Addr::from(peer.sin6_addr.u.Byte);
                u16::from_be(peer.sin6_port) == 443
                    && match expected {
                        IpAddr::V4(v4) => ip.to_ipv4_mapped() == Some(v4),
                        IpAddr::V6(v6) => ip == v6,
                    }
            }
            _ => false,
        }
    }
}

/// Check that the actual peer of this HTTPS response is `ip` on port 443.
///
/// # Safety
/// `handle` must be a live, exclusively used synchronous WinHTTP request
/// after successful WinHttpReceiveResponse, with both parent handles open.
pub(crate) unsafe fn verify_destination(
    handle: *mut c_void,
    ip: IpAddr,
) -> windows::core::Result<()> {
    let size = size_of::<WINHTTP_CONNECTION_INFO>() as u32;
    let mut info = WINHTTP_CONNECTION_INFO {
        cbSize: size,
        ..Default::default()
    };
    let mut len = size;
    // SAFETY: live request by contract. The output buffer has the SDK's
    // layout and the exact size supplied in both fields.
    unsafe {
        WinHttpQueryOption(
            handle,
            WINHTTP_OPTION_CONNECTION_INFO,
            Some(ptr::from_mut(&mut info).cast()),
            &mut len,
        )?;
    }
    if len != size || !matches_peer(&info.RemoteAddress, ip) {
        return Err(windows::core::Error::from_hresult(E_ACCESSDENIED));
    }
    Ok(())
}

fn query(
    provider: Provider,
    ip: Ipv4Addr,
    host: &str,
    kind: u64,
    deadline: Instant,
) -> Result<Option<Answer>, Failure> {
    let (authority, path) = match provider {
        Provider::Google => ("dns.google", "/resolve"),
        Provider::Cloudflare => ("cloudflare-dns.com", "/dns-query"),
        Provider::Security => ("security.cloudflare-dns.com", "/dns-query"),
    };
    let rr = if kind == A { "A" } else { "AAAA" };
    let mut path = format!("{path}?name={host}&type={rr}");
    if provider == Provider::Google {
        path.push_str("&edns_client_subnet=0.0.0.0/0");
    }
    let headers: Vec<_> = "Accept: application/dns-json\r\n".encode_utf16().collect();
    let check = || {
        if Instant::now() >= deadline {
            Err(Failure::Transport)
        } else {
            Ok(())
        }
    };
    check()?;
    // SAFETY: synchronous WinHTTP, owned parent handles, no callbacks.
    // Inputs live through their calls. Only this worker uses these handles.
    unsafe {
        let session = Handle::new(WinHttpOpen(
            w!("VectraHorizon/DNS"),
            WINHTTP_ACCESS_TYPE_NO_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))?;
        WinHttpSetTimeouts(session.ptr(), 1000, 2000, 2000, 2500)?;
        session.set(WINHTTP_OPTION_DISABLE_GLOBAL_POOLING, 1)?;
        session.set(WINHTTP_OPTION_CONNECT_RETRIES, 1)?;
        session.set(
            WINHTTP_OPTION_SECURE_PROTOCOLS,
            WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3,
        )?;
        // Keep the provider name for SNI, Host and certificate validation.
        // Only resolution of this request is redirected to the fixed IP.
        let connection = Handle::new(WinHttpConnect(
            session.ptr(),
            &HSTRING::from(authority),
            443,
            0,
        ))?;
        let request = Handle::new(WinHttpOpenRequest(
            connection.ptr(),
            w!("GET"),
            &HSTRING::from(path.as_str()),
            PCWSTR::null(),
            PCWSTR::null(),
            ptr::null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        let h = request.ptr();
        set_destination(h, ip.into())?;
        request.set(
            WINHTTP_OPTION_DISABLE_FEATURE,
            WINHTTP_DISABLE_AUTHENTICATION | WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_REDIRECTS,
        )?;
        request.set(
            WINHTTP_OPTION_AUTOLOGON_POLICY,
            WINHTTP_AUTOLOGON_SECURITY_LEVEL_HIGH,
        )?;
        WinHttpSetOption(Some(h), WINHTTP_OPTION_CLIENT_CERT_CONTEXT, None)?;
        request.set(WINHTTP_OPTION_MAX_RESPONSE_HEADER_SIZE, 32 * 1024)?;
        request.set(WINHTTP_OPTION_RECEIVE_RESPONSE_TIMEOUT, 3000)?;
        WinHttpSendRequest(h, Some(&headers), None, 0, 0, 0)?;
        check()?;
        WinHttpReceiveResponse(h, ptr::null_mut())?;
        check()?;
        verify_destination(h, ip.into()).map_err(|e| {
            if e.code() == E_ACCESSDENIED {
                Failure::Invalid
            } else {
                Failure::Transport
            }
        })?;
        if request.number(WINHTTP_QUERY_STATUS_CODE)? != 200 {
            return Err(Failure::Invalid);
        }
        let age = match request.number(WINHTTP_QUERY_AGE) {
            Ok(n) => u64::from(n),
            Err(e) if e.code() == HRESULT::from_win32(ERROR_WINHTTP_HEADER_NOT_FOUND) => 0,
            Err(_) => return Err(Failure::Invalid),
        };
        let mut mime = [0u16; 128];
        let mut len = size_of_val(&mime) as u32;
        WinHttpQueryHeaders(
            h,
            WINHTTP_QUERY_CONTENT_TYPE,
            PCWSTR::null(),
            Some(mime.as_mut_ptr().cast()),
            &mut len,
            ptr::null_mut(),
        )
        .map_err(|_| Failure::Invalid)?;
        let mime = String::from_utf16(&mime[..len as usize / 2]).map_err(|_| Failure::Invalid)?;
        let media = mime.split(';').next().unwrap_or_default().trim();
        let json = media.eq_ignore_ascii_case("application/dns-json")
            || media.eq_ignore_ascii_case("application/json");
        if !json {
            return Err(Failure::Invalid);
        }
        let mut body = Vec::new();
        let mut buffer = [0u8; 8192];
        loop {
            let mut count = 0;
            WinHttpReadData(
                h,
                buffer.as_mut_ptr().cast(),
                buffer.len() as u32,
                &mut count,
            )?;
            check()?;
            if count == 0 {
                break;
            }
            if body.len() + count as usize > MAX_BODY {
                return Err(Failure::Invalid);
            }
            body.extend_from_slice(&buffer[..count as usize]);
        }
        let json = serde_json::from_slice(&body).map_err(|_| Failure::Invalid)?;
        parse(&json, host, kind, age)
    }
}

fn lookup(provider: Provider, host: &str, servers: &[Ipv4Addr]) -> Result<Answer, &'static str> {
    if !valid_host(host) {
        return Err("Nome de domínio inválido.");
    }
    let deadline = Instant::now() + Duration::from_secs(9);
    for kind in [A, AAAA] {
        let mut result = Err(Failure::Transport);
        for &ip in servers {
            result = query(provider, ip, host, kind, deadline);
            if !matches!(result, Err(Failure::Transport)) {
                break;
            }
        }
        if let Some(answer) = result.map_err(Failure::message)? {
            return Ok(answer);
        }
    }
    Err(Failure::Missing.message())
}

pub(super) fn resolve(provider: Provider, host: &str) -> Result<Answer, &'static str> {
    if crate::google::blocked_host(host) {
        return Err(crate::google::BLOCKED);
    }
    lookup(provider, host, &provider.ipv4())
}

#[cfg(feature = "dev-mcp")]
pub(super) fn probe_security() -> Result<(), &'static str> {
    // Cloudflare's synthetic category, queried over DNS only. Never connect
    // to the returned IP. A timeout must not count as a successful block.
    let host = "malware.testcategory.com";
    resolve(Provider::Cloudflare, host)?;
    for ip in Provider::Security.ipv4() {
        let check = query(
            Provider::Security,
            ip,
            host,
            A,
            Instant::now() + Duration::from_secs(9),
        );
        if !matches!(check, Err(Failure::Blocked)) {
            return Err("O Security não confirmou o bloqueio do domínio de teste.");
        }
    }
    Ok(())
}

#[cfg(feature = "dev-mcp")]
pub(super) fn probe(provider: Provider, secondary: bool) -> Result<Answer, &'static str> {
    lookup(
        provider,
        "example.org",
        &[provider.ipv4()[usize::from(secondary)]],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn message(records: Value) -> Value {
        json!({"Status":0,"TC":false,"CD":false,"Question":[{"name":"Example.org.","type":1}],"Answer":records})
    }

    #[test]
    fn requires_the_exact_https_peer_including_ipv6_and_mapped_ipv4() {
        let v4 = Ipv4Addr::new(1, 0, 0, 2);
        let v6: Ipv6Addr = "2606:4700:4700::1111".parse().unwrap();
        let socket = |ip: Ipv6Addr, port: u16| {
            let mut data = SOCKADDR_STORAGE::default();
            // SAFETY: aligned storage for one sockaddr, zero initialized.
            unsafe {
                let peer = &mut *ptr::from_mut(&mut data).cast::<SOCKADDR_IN6>();
                peer.sin6_family = AF_INET6;
                peer.sin6_port = port.to_be();
                peer.sin6_addr.u.Byte = ip.octets();
            }
            data
        };
        let remote = socket(v6, 443);
        assert!(matches_peer(&remote, v6.into()));
        assert!(!matches_peer(&remote, v4.into()));
        assert!(!matches_peer(&socket(v6, 80), v6.into()));
        let mapped = socket(v4.to_ipv6_mapped(), 443);
        assert!(matches_peer(&mapped, v4.into()));
        assert!(!matches_peer(&mapped, v6.into()));
    }

    #[test]
    fn rejects_local_names_and_nonpublic_or_transition_addresses() {
        for name in [
            "",
            "intranet",
            "localhost",
            "x.localhost",
            "x.LOCAL",
            "x.home.arpa",
            "router.lan",
            "a..org",
            "a.org&type=TXT",
            "a.org:443",
            "127.0.0.1",
            "0x7f.0x1",
            "-a.org",
            "sub_.org",
            "example.org..",
        ] {
            assert!(!valid_host(name), "{name}");
        }
        assert!(valid_host("xn--caf-dma.fr"));
        for s in [
            "0.0.0.0",
            "127.0.0.1",
            "100.64.0.1",
            "10.0.0.1",
            "169.254.0.1",
            "172.31.0.1",
            "192.168.10.2",
            "192.0.2.6",
            "198.19.1.1",
            "203.0.113.1",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "::ffff:127.0.0.1",
            "64:ff9b::1",
            "fc00::1",
            "fe80::1",
            "2001:db8::1",
            "2002::1",
            "3fff::1",
        ] {
            assert!(!public(s.parse().unwrap()), "{s}");
        }
        assert!(public("2606:4700:4700::1111".parse().unwrap()));
    }

    #[test]
    fn follows_only_the_question_chain_and_honors_its_shortest_ttl() {
        let response = message(json!([
            {"name":"cdn.example.org","type":1,"TTL":120,"data":"1.1.1.1"},
            {"name":"example.org","type":5,"TTL":17,"data":"CDN.example.org."},
            {"name":"cdn.example.org.","type":1,"TTL":50,"data":"1.1.1.1"}
        ]));
        let answer = parse(&response, "example.org", A, 2).unwrap().unwrap();
        assert_eq!(
            answer.addresses,
            vec![IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1))]
        );
        assert_eq!(answer.ttl, Duration::from_secs(15));
        assert_eq!(
            parse(&response, "example.org", A, 90).unwrap().unwrap().ttl,
            Duration::ZERO
        );
        assert!(parse(&response, "unrelated.org", A, 0).is_err());
        assert!(parse(&response, "example.org", AAAA, 0).is_err());
    }

    #[test]
    fn invalid_records_and_negative_answers_are_not_an_ipv6_retry() {
        for records in [
            json!([{"name":"example.org","type":5,"TTL":1,"data":"example.org"}]),
            json!([{"name":"unrelated.org","type":1,"TTL":9,"data":"1.1.1.1"}]),
            json!([{"name":"example.org","type":1,"TTL":-1,"data":"1.1.1.1"}]),
            json!([{"name":"example.org","type":1,"TTL":2,"data":"1.1.1.1"},
                   {"name":"example.org","type":1,"TTL":2,"data":"192.168.1.1"}]),
        ] {
            assert!(parse(&message(records), "example.org", A, 0).is_err());
        }
        let mut empty = message(json!([]));
        assert!(parse(&empty, "example.org", A, 0).unwrap().is_none());
        empty["Status"] = json!(3);
        assert!(parse(&empty, "example.org", A, 0).is_err());
        empty["Status"] = json!(0);
        empty["TC"] = json!(true);
        assert!(parse(&empty, "example.org", A, 0).is_err());
    }

    #[test]
    fn google_tracker_alias_cannot_pass_as_an_unrelated_custom_dns_destination() {
        let response = message(json!([
            {"name":"example.org","type":5,"TTL":60,"data":"www.Google-Analytics.COM."},
            {"name":"www.google-analytics.com","type":1,"TTL":60,"data":"1.1.1.1"}
        ]));
        assert!(matches!(
            parse(&response, "example.org", A, 0),
            Err(Failure::Blocked)
        ));
    }
    #[test]
    fn security_sinkhole_is_terminal_even_with_a_valid_address() {
        let response = message(json!([
            {"name":"example.org","type":1,"TTL":60,"data":"1.1.1.1"},
            {"name":"example.org","type":1,"TTL":60,"data":"0.0.0.0"}
        ]));
        assert!(matches!(
            parse(&response, "example.org", A, 0),
            Err(Failure::Blocked)
        ));
    }
}
