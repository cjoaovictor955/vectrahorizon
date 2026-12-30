//! One credential-free HTTPS GET per call. The reader checks filters again for
//! every redirect. Only the worker owns handles and performs blocking I/O.
use std::{
    ffi::c_void,
    ptr::{self, NonNull},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use url::{Host, Position, Url};
use windows::{
    Win32::Networking::WinHttp::*,
    core::{HRESULT, HSTRING, PCWSTR, w},
};

const MAX_URL: usize = 8192;
const MAX_BODY: usize = 4 * 1024 * 1024;
const ADDRESS: &str = "A leitura exige um endereço HTTPS público sem credenciais.";
const NETWORK: &str = "Não foi possível obter a página por HTTPS.";
const FORMAT: &str = "O formato ou a codificação desta página não é compatível com a leitura.";
const CANCELLED: &str = "Leitura cancelada.";
type Outcome<T> = Result<T, &'static str>;

#[derive(Debug)]
pub(super) enum Response {
    Html(String),
    Plain(String),
    Redirect(Url),
}

// Syntactic check only. A public-looking DNS name can still resolve to
// a non-public address, including through the configured system proxy.
pub(super) fn allowed(url: &Url) -> bool {
    let Some(Host::Domain(host)) = url.host() else {
        return false;
    };
    url.as_str().len() <= MAX_URL
        && url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && crate::google::check(url).is_ok()
        && crate::dns::valid_host(host)
}

fn target(url: &Url) -> &str {
    &url[Position::BeforePath..Position::AfterQuery]
}

fn redirect(url: &Url, location: &str) -> Outcome<Response> {
    if location.is_empty()
        || location.len() > MAX_URL
        || !location.is_ascii()
        || location.contains(['\\', ' '])
        || location.chars().any(char::is_control)
    {
        return Err(ADDRESS);
    }
    let mut next = url.join(location).map_err(|_| ADDRESS)?;
    if !allowed(&next) {
        return Err(ADDRESS);
    }
    next.set_fragment(None);
    Ok(Response::Redirect(next))
}

struct Media {
    html: bool,
    encoding: Encoding,
}

enum Encoding {
    Utf8,
    Ascii,
    Western,
}

// The HTML encoding standard maps ISO-8859-1 to windows-1252. Only the
// C1 range differs from the corresponding Unicode scalar value.
// https://encoding.spec.whatwg.org/index-windows-1252.txt
fn western(mut bytes: Vec<u8>) -> Outcome<String> {
    const C1: [u16; 32] = [
        0x20AC, 0x0081, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160,
        0x2039, 0x0152, 0x008D, 0x017D, 0x008F, 0x0090, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022,
        0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0x009D, 0x017E, 0x0178,
    ];
    let decode = |b: u8| match b {
        128..=159 => char::from_u32(u32::from(C1[(b - 128) as usize])).ok_or(FORMAT),
        _ => Ok(char::from(b)),
    };
    // Each source byte becomes at least one UTF-8 byte. Expand backwards
    // so that writing a character never overwrites unread input.
    let len = bytes.len();
    let mut end = len;
    for &b in &bytes {
        if b.is_ascii() {
            continue;
        }
        end += decode(b)?.len_utf8() - 1;
        if end > MAX_BODY {
            return Err("O texto decodificado ultrapassou 4 MiB.");
        }
    }
    bytes.reserve_exact(end - len);
    bytes.resize(end, 0);
    let mut tail = len;
    while end > tail {
        // Move each ASCII run as a unit. The leading ASCII prefix stays put.
        let i = bytes[..tail]
            .iter()
            .rposition(|b| !b.is_ascii())
            .ok_or(FORMAT)?;
        end -= tail - i - 1;
        bytes.copy_within(i + 1..tail, end);
        let ch = decode(bytes[i])?;
        end -= ch.len_utf8();
        ch.encode_utf8(&mut bytes[end..]);
        tail = i;
    }
    String::from_utf8(bytes).map_err(|_| FORMAT)
}

impl Media {
    fn parse(value: &str) -> Outcome<Self> {
        let mut parts = value.split(';');
        let mime = parts.next().unwrap_or_default().trim();
        let html = mime.eq_ignore_ascii_case("text/html");
        if !html && !mime.eq_ignore_ascii_case("text/plain") {
            return Err(FORMAT);
        }
        let mut charset = None;
        for param in parts.map(str::trim).filter(|p| !p.is_empty()) {
            let (key, raw) = param.split_once('=').ok_or(FORMAT)?;
            if !key.trim().eq_ignore_ascii_case("charset") || charset.is_some() {
                return Err(FORMAT);
            }
            let value = raw.trim();
            charset = Some(
                value
                    .strip_prefix('"')
                    .and_then(|v| v.strip_suffix('"'))
                    .unwrap_or(value),
            );
        }
        let encoding = match charset.unwrap_or("utf-8").to_ascii_lowercase().as_str() {
            "utf-8" | "utf8" => Encoding::Utf8,
            "us-ascii" | "ascii" => Encoding::Ascii,
            "iso-8859-1" | "windows-1252" => Encoding::Western,
            _ => return Err(FORMAT),
        };
        Ok(Self { html, encoding })
    }

    fn decode(&self, bytes: Vec<u8>) -> Outcome<Response> {
        if bytes.contains(&0) || (matches!(self.encoding, Encoding::Ascii) && !bytes.is_ascii()) {
            return Err(FORMAT);
        }
        let mut text =
            if matches!(self.encoding, Encoding::Western) && !bytes.starts_with(b"\xef\xbb\xbf") {
                western(bytes)?
            } else {
                String::from_utf8(bytes).map_err(|_| FORMAT)?
            };
        if text.starts_with('\u{feff}') {
            text.remove(0);
        }
        Ok(if self.html {
            Response::Html(text)
        } else {
            Response::Plain(text)
        })
    }
}

fn append(bytes: &mut Vec<u8>, chunk: &[u8]) -> Outcome<()> {
    if chunk.len() > MAX_BODY.saturating_sub(bytes.len()) {
        return Err("A página ultrapassou o limite de 4 MiB.");
    }
    // Irregular WinHTTP reads can otherwise double a nearly full buffer.
    if bytes.capacity() > MAX_BODY / 2 && bytes.len() + chunk.len() > bytes.capacity() {
        bytes.reserve_exact(MAX_BODY - bytes.len());
    }
    bytes.extend_from_slice(chunk);
    Ok(())
}

struct Handle(NonNull<c_void>);
impl Handle {
    fn new(raw: *mut c_void) -> windows::core::Result<Self> {
        NonNull::new(raw)
            .map(Self)
            .ok_or_else(windows::core::Error::from_thread)
    }

    fn ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    fn set(&self, option: u32, value: u32) -> windows::core::Result<()> {
        // SAFETY: all callers use DWORD options on live synchronous handles.
        unsafe { WinHttpSetOption(Some(self.ptr()), option, Some(&value.to_ne_bytes())) }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: a single owning wrapper for each successful WinHTTP call.
        unsafe {
            let _ = WinHttpCloseHandle(self.ptr());
        }
    }
}

// Field order releases the request before the connection and session.
struct Request {
    handle: Handle,
    _connection: Handle,
    _session: Handle,
}

impl Request {
    fn open(
        host: &str,
        path: &str,
        destination: Option<std::net::IpAddr>,
    ) -> windows::core::Result<Self> {
        // SAFETY: no async flag or callbacks. The validated URL is already
        // escaped, and UTF-16 inputs live through the synchronous calls.
        unsafe {
            let session = Handle::new(WinHttpOpen(
                w!("VectraHorizon/Reader"),
                if destination.is_some() {
                    WINHTTP_ACCESS_TYPE_NO_PROXY
                } else {
                    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY
                },
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            ))?;
            WinHttpSetTimeouts(session.ptr(), 3000, 3500, 4000, 5000)?;
            session.set(
                WINHTTP_OPTION_CONNECT_RETRIES,
                if destination.is_some() { 1 } else { 2 },
            )?;
            session.set(WINHTTP_OPTION_DISABLE_GLOBAL_POOLING, 1)?;
            session.set(
                WINHTTP_OPTION_DISABLE_PROXY_AUTH_SCHEMES,
                WINHTTP_PROXY_DISABLE_SCHEME_BASIC
                    | WINHTTP_PROXY_DISABLE_SCHEME_DIGEST
                    | WINHTTP_PROXY_DISABLE_SCHEME_KERBEROS
                    | WINHTTP_PROXY_DISABLE_SCHEME_NEGOTIATE
                    | WINHTTP_PROXY_DISABLE_SCHEME_NTLM,
            )?;
            session.set(
                WINHTTP_OPTION_SECURE_PROTOCOLS,
                WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3,
            )?;
            let connection =
                Handle::new(WinHttpConnect(session.ptr(), &HSTRING::from(host), 443, 0))?;
            let handle = Handle::new(WinHttpOpenRequest(
                connection.ptr(),
                w!("GET"),
                &HSTRING::from(path),
                PCWSTR::null(),
                PCWSTR::null(),
                ptr::null(),
                WINHTTP_FLAG_SECURE
                    | WINHTTP_FLAG_ESCAPE_DISABLE
                    | WINHTTP_FLAG_ESCAPE_DISABLE_QUERY,
            ))?;
            if let Some(ip) = destination {
                crate::dns::set_destination(handle.ptr(), ip)?;
            }
            handle.set(
                WINHTTP_OPTION_DISABLE_FEATURE,
                WINHTTP_DISABLE_COOKIES
                    | WINHTTP_DISABLE_AUTHENTICATION
                    | WINHTTP_DISABLE_REDIRECTS,
            )?;
            handle.set(
                WINHTTP_OPTION_AUTOLOGON_POLICY,
                WINHTTP_AUTOLOGON_SECURITY_LEVEL_HIGH,
            )?;
            // WINHTTP_NO_CLIENT_CERT_CONTEXT is NULL with a zero length.
            WinHttpSetOption(Some(handle.ptr()), WINHTTP_OPTION_CLIENT_CERT_CONTEXT, None)?;
            handle.set(WINHTTP_OPTION_RECEIVE_RESPONSE_TIMEOUT, 6000)?;
            handle.set(WINHTTP_OPTION_MAX_RESPONSE_HEADER_SIZE, 64 * 1024)?;
            handle.set(
                WINHTTP_OPTION_DECOMPRESSION,
                WINHTTP_DECOMPRESSION_FLAG_GZIP | WINHTTP_DECOMPRESSION_FLAG_DEFLATE,
            )?;
            Ok(Self {
                handle,
                _connection: connection,
                _session: session,
            })
        }
    }

    // Reject duplicate singleton headers and query failures. Neither is
    // equivalent to a missing header, especially for Content-Disposition.
    fn header(&self, id: u32) -> Outcome<Option<String>> {
        let mut index = 0;
        let mut buffer = [0u16; MAX_URL + 1];
        let mut value = None;
        loop {
            let mut len = size_of_val(&buffer) as u32;
            // SAFETY: query string output to a writable UTF-16 buffer.
            // WinHTTP reports bytes, excluding the trailing NUL on success.
            let result = unsafe {
                WinHttpQueryHeaders(
                    self.handle.ptr(),
                    id,
                    PCWSTR::null(),
                    Some(buffer.as_mut_ptr().cast()),
                    &mut len,
                    &mut index,
                )
            };
            match result {
                Err(e) if e.code() == HRESULT::from_win32(ERROR_WINHTTP_HEADER_NOT_FOUND) => {
                    return Ok(value);
                }
                Ok(()) if value.is_none() => {
                    let text =
                        String::from_utf16(&buffer[..len as usize / 2]).map_err(|_| FORMAT)?;
                    value = Some(text.trim_matches([' ', '\t']).to_owned());
                }
                _ => return Err(FORMAT),
            }
        }
    }
}

pub(super) fn fetch(
    url: &Url,
    cancelled: &AtomicBool,
    provider: Option<crate::dns::Provider>,
) -> Result<Response, &'static str> {
    if !allowed(url) {
        return Err(ADDRESS);
    }
    let start = Instant::now();
    // Cancellation is cooperative: never close an in-flight WinHTTP handle
    // from a second thread. Per-operation timeouts bound synchronous waits.
    let check = || {
        if cancelled.load(Ordering::Relaxed) {
            Err(CANCELLED)
        } else if start.elapsed() >= Duration::from_secs(20) {
            Err("Tempo esgotado ao carregar a página.")
        } else {
            Ok(())
        }
    };
    check()?;
    let host = url.host_str().ok_or(ADDRESS)?;
    let mut destinations = provider
        .map(|p| p.destinations(host))
        .transpose()?
        .unwrap_or_default()
        .into_iter()
        .take(3);
    let mut destination = if provider.is_some() {
        Some(destinations.next().ok_or(NETWORK)?)
    } else {
        None
    };
    let headers = "Accept: text/html, text/plain\r\nSec-GPC: 1\r\nDNT: 1\r\n"
        .encode_utf16()
        .collect::<Vec<_>>();
    let request = loop {
        check()?;
        let request = Request::open(host, target(url), destination).map_err(|_| NETWORK)?;
        check()?;
        // SAFETY: the synchronous request owns its parents and the UTF-16
        // header slice remains valid for this entire call.
        let sent =
            unsafe { WinHttpSendRequest(request.handle.ptr(), Some(&headers), None, 0, 0, 0) };
        let Err(error) = sent else { break request };
        // Only retry a failed connection, never a TLS failure, timeout,
        // response or policy refusal. Use only the original validated answer.
        if error.code() != HRESULT::from_win32(ERROR_WINHTTP_CANNOT_CONNECT) {
            return Err(NETWORK);
        }
        destination = Some(destinations.next().ok_or(NETWORK)?);
    };
    let h = request.handle.ptr();
    let mut code = 0u32;
    let mut len = size_of_val(&code) as u32;
    // SAFETY: the synchronous request retains its parent handles and the
    // numeric response buffer is live for each call.
    unsafe {
        check()?;
        WinHttpReceiveResponse(h, ptr::null_mut()).map_err(|_| NETWORK)?;
        if let Some(ip) = destination {
            crate::dns::verify_destination(h, ip).map_err(|_| NETWORK)?;
        }
        check()?;
        WinHttpQueryHeaders(
            h,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(ptr::from_mut(&mut code).cast()),
            &mut len,
            ptr::null_mut(),
        )
        .map_err(|_| NETWORK)?;
    }
    if request
        .header(WINHTTP_QUERY_CONTENT_DISPOSITION)?
        .is_some_and(|value| !value.eq_ignore_ascii_case("inline"))
    {
        return Err("A leitura não abre anexos.");
    }
    match code {
        301 | 302 | 303 | 307 | 308 => {
            return redirect(
                url,
                &request.header(WINHTTP_QUERY_LOCATION)?.ok_or(ADDRESS)?,
            );
        }
        200 => {}
        _ => return Err(NETWORK),
    }
    let media = Media::parse(&request.header(WINHTTP_QUERY_CONTENT_TYPE)?.ok_or(FORMAT)?)?;
    if let Some(encoding) = request.header(WINHTTP_QUERY_CONTENT_ENCODING)?
        && !matches!(
            encoding.to_ascii_lowercase().as_str(),
            "identity" | "gzip" | "deflate"
        )
    {
        return Err(FORMAT);
    }
    let mut data = Vec::new();
    let mut buffer = [0u8; 32 * 1024];
    loop {
        check()?;
        let mut read = 0;
        // SAFETY: the buffer is writable for exactly the supplied byte count.
        unsafe {
            WinHttpReadData(
                h,
                buffer.as_mut_ptr().cast(),
                buffer.len() as u32,
                &mut read,
            )
            .map_err(|_| NETWORK)?;
        }
        check()?;
        if read == 0 {
            return media.decode(data);
        }
        append(&mut data, &buffer[..read as usize])?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Url {
        Url::parse("https://example.org/a%2Fb/c?pag=2%26a#section").unwrap()
    }

    #[test]
    fn windows_accepts_the_security_options_before_sending() {
        Request::open("example.org", target(&base()), None).unwrap();
    }

    #[test]
    fn only_https_dns_names_without_credentials_or_custom_ports() {
        for raw in [
            "http://example.org",
            "https://user:secret@example.org",
            "https://example.org:8443",
            "https://[::1]",
            "https://127.1",
            "https://0x7f000001",
            "https://192.168.1.1",
            "https://localhost",
            "https://sub.localhost",
            "https://intranet",
            "https://my.lan",
            "https://host.local",
            "https://router.home.arpa",
            "https://private.internal",
            "https://host.onion",
            "https://a..com",
            "https://a.org.",
            "https://-bad.org",
            "https://under_score.org",
            "file:///C:/local",
        ] {
            assert!(!allowed(&Url::parse(raw).unwrap()), "{raw}");
        }
        assert!(allowed(&Url::parse("https://exemplo.com.br:443").unwrap()));
        assert!(allowed(&Url::parse("https://café.fr").unwrap()));
        let mut url = base();
        url.set_query(Some(&"a".repeat(8192)));
        assert!(!allowed(&url));
    }

    #[test]
    fn preserves_escaped_path_and_query_but_never_transmits_a_fragment() {
        assert_eq!(target(&base()), "/a%2Fb/c?pag=2%26a");
        let Response::Redirect(next) = redirect(&base(), "../x%23y?q=a%2Bb#top").unwrap() else {
            panic!("expected redirect")
        };
        assert_eq!(next.as_str(), "https://example.org/x%23y?q=a%2Bb");
    }

    #[test]
    fn rejects_untrusted_redirects_before_any_new_request() {
        for location in [
            "",
            "javascript:alert(1)",
            "http://example.org",
            "//127.1/p",
            "//x:y@example.org",
            "/page\r\nInjected: yes",
            r"\\example.org\p",
        ] {
            assert!(redirect(&base(), location).is_err(), "{location}");
        }
    }

    #[test]
    fn western_html_uses_the_web_codepage_without_guessing_invalid_utf8() {
        for label in ["ISO-8859-1", "windows-1252"] {
            let media = Media::parse(&format!("text/html; charset={label}")).unwrap();
            let Response::Html(text) = media.decode(b"<p>\x93Caf\xe9\x94 \x80".to_vec()).unwrap()
            else {
                panic!("expected HTML")
            };
            assert_eq!(text, "<p>“Café” €");
        }
        assert!(
            Media::parse("text/html")
                .unwrap()
                .decode(vec![0xe9])
                .is_err()
        );
    }

    #[test]
    fn western_reuses_the_download_buffer_and_respects_the_utf8_limit() {
        let media = Media::parse("text/plain; charset=windows-1252").unwrap();
        for (raw, expected) in [
            (b"ASCII".as_slice(), "ASCII"),
            (b"\x80a\xe9b\x94", "€aéb”"),
            (b"\xef\xbb\xbf\xf0\x9f\x8c\x90", "🌐"),
        ] {
            let mut data = Vec::with_capacity(32);
            data.extend_from_slice(raw);
            let ptr = data.as_ptr();
            let Response::Plain(text) = media.decode(data).unwrap() else {
                panic!("expected plain text")
            };
            assert_eq!(text, expected);
            assert_eq!(text.as_ptr(), ptr, "{expected}");
        }
        let mut exact = vec![b'a'; MAX_BODY - 2];
        exact[0] = 0x80;
        let Response::Plain(text) = media.decode(exact).unwrap() else {
            panic!("expected plain text")
        };
        assert!(text.starts_with('€'));
        assert_eq!(text.len(), MAX_BODY);
        assert_eq!(text.capacity(), MAX_BODY);
        drop(text);
        let mut overflow = vec![b'a'; MAX_BODY - 1];
        overflow[0] = 0x80;
        assert!(media.decode(overflow).is_err());
    }

    #[test]
    fn only_supports_declared_text_formats_and_valid_bytes() {
        let html = Media::parse("Text/HTML; charset=\"UTF-8\"").unwrap();
        let Response::Html(text) = html.decode(b"\xef\xbb\xbf<p>ok".to_vec()).unwrap() else {
            panic!("expected HTML")
        };
        assert_eq!(text, "<p>ok");
        assert!(html.decode(vec![0xff]).is_err());
        assert!(html.decode(b"a\0b".to_vec()).is_err());
        let ascii = Media::parse("text/plain; charset=US-ASCII").unwrap();
        assert!(ascii.decode("ã".as_bytes().to_vec()).is_err());
        assert!(matches!(ascii.decode(b"ok".to_vec()), Ok(Response::Plain(text)) if text == "ok"));
        for mime in [
            "image/png",
            "text/htmlx",
            "text/html; charset=latin1",
            "text/plain; charset=utf-8; charset=ascii",
            "text/html; charset=\"utf-8",
        ] {
            assert!(Media::parse(mime).is_err(), "{mime}");
        }
    }

    #[test]
    fn cancellation_short_circuits_before_network_io() {
        assert_eq!(
            fetch(&base(), &AtomicBool::new(true), None).unwrap_err(),
            CANCELLED
        );
    }

    #[test]
    fn enforces_the_decompressed_byte_limit() {
        let mut bytes = vec![0; 4 * 1024 * 1024 - 1];
        append(&mut bytes, b"a").unwrap();
        assert!(append(&mut bytes, b"b").is_err());
        assert_eq!(bytes.len(), 4 * 1024 * 1024);
        assert_eq!(bytes.capacity(), MAX_BODY);
    }
}
