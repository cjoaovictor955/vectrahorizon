//! Synchronous WinHTTP on a dedicated worker. There is deliberately no API
//! accepting a page-provided URL, cookie, referrer or authorization header.
use super::catalog::List;
use std::{
    ffi::c_void,
    io,
    ptr::{self, NonNull},
    time::{Duration, Instant},
};
use windows::{
    Win32::Networking::WinHttp::*,
    core::{HSTRING, PCWSTR, w},
};

pub(super) const DENY: u32 =
    WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_AUTHENTICATION | WINHTTP_DISABLE_COOKIES;
pub(super) fn valid_tag(s: &str) -> bool {
    let tag = s.strip_prefix("W/").unwrap_or(s);
    (3..=196).contains(&tag.len())
        && tag.starts_with('"')
        && tag.ends_with('"')
        && tag.as_bytes()[1..tag.len() - 1]
            .iter()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b'"' | b'\\'))
}

struct Handle(NonNull<c_void>);
impl Handle {
    fn new(ptr: *mut c_void) -> io::Result<Self> {
        NonNull::new(ptr)
            .map(Self)
            .ok_or_else(io::Error::last_os_error)
    }
    fn ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: each handle has one owner; child requests are dropped first.
        unsafe {
            let _ = WinHttpCloseHandle(self.ptr());
        }
    }
}

pub(super) enum Fetch {
    Unchanged,
    Text { body: String, tag: String },
}
pub(crate) struct Client(Handle);
impl Client {
    pub fn new() -> io::Result<Self> {
        Self::open(w!("VectraHorizon/Filters"))
    }
    fn open(agent: PCWSTR) -> io::Result<Self> {
        // SAFETY: synchronous API with borrowed UTF-16 constants, no callbacks.
        unsafe {
            let handle = Handle::new(WinHttpOpen(
                agent,
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            ))?;
            WinHttpSetTimeouts(handle.ptr(), 3500, 4500, 5000, 8000)?;
            Ok(Self(handle))
        }
    }

    pub(super) fn get(&self, list: &List, tag: Option<&str>) -> io::Result<Fetch> {
        match self.download(list.url, tag, list.limit())? {
            None => Ok(Fetch::Unchanged),
            Some((data, tag)) => {
                let body = String::from_utf8(data).map_err(|_| io::ErrorKind::InvalidData)?;
                Ok(Fetch::Text { body, tag })
            }
        }
    }

    #[cfg(not(feature = "dev-mcp"))]
    pub(crate) fn update(url: &str, limit: usize) -> io::Result<Vec<u8>> {
        Self::open(w!("VectraHorizon/Updates"))?
            .download(url, None, limit)?
            .map(|(body, _)| body)
            .ok_or(io::ErrorKind::InvalidData.into())
    }

    fn download(
        &self,
        address: &str,
        tag: Option<&str>,
        limit: usize,
    ) -> io::Result<Option<(Vec<u8>, String)>> {
        let mut bytes = Vec::new();
        Ok(self
            .stream(address, tag, limit, 20, &mut bytes)?
            .map(|etag| (bytes, etag)))
    }

    #[cfg(not(feature = "dev-mcp"))]
    pub(crate) fn warp(out: &mut std::fs::File) -> io::Result<()> {
        Self::open(w!("VectraHorizon/VPN"))?
            .stream(
                "https://downloads.cloudflareclient.com/v1/download/windows/version/2026.9.4083.0",
                None,
                68_591_616,
                180,
                out,
            )?
            .ok_or(io::ErrorKind::InvalidData)?;
        Ok(())
    }

    fn stream(
        &self,
        address: &str,
        tag: Option<&str>,
        limit: usize,
        seconds: u64,
        out: &mut impl io::Write,
    ) -> io::Result<Option<String>> {
        let started = Instant::now();
        let url = url::Url::parse(address).map_err(io::Error::other)?;
        let host = url.host_str().ok_or(io::ErrorKind::InvalidInput)?;
        if url.scheme() != "https"
            || url.port().is_some()
            || url.query().is_some()
            || url.password().is_some()
            || url.fragment().is_some()
            || !url.username().is_empty()
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let conditional = tag.filter(|s| valid_tag(s)).map(|s| {
            format!("If-None-Match: {s}\r\n")
                .encode_utf16()
                .collect::<Vec<u16>>()
        });
        // SAFETY: WinHTTP handles outlive their children. All input and output
        // buffers are live for their synchronous calls, sizes are in bytes.
        unsafe {
            let connection =
                Handle::new(WinHttpConnect(self.0.ptr(), &HSTRING::from(host), 443, 0))?;
            let req = Handle::new(WinHttpOpenRequest(
                connection.ptr(),
                w!("GET"),
                &HSTRING::from(url.path()),
                PCWSTR::null(),
                PCWSTR::null(),
                ptr::null(),
                WINHTTP_FLAG_SECURE,
            ))?;
            let h = req.ptr();
            WinHttpSetOption(
                Some(h),
                WINHTTP_OPTION_DISABLE_FEATURE,
                Some(&DENY.to_ne_bytes()),
            )?;
            WinHttpSetOption(
                Some(h),
                WINHTTP_OPTION_DECOMPRESSION,
                Some(&WINHTTP_DECOMPRESSION_FLAG_GZIP.to_ne_bytes()),
            )?;
            WinHttpSendRequest(h, conditional.as_deref(), None, 0, 0, 0)?;
            WinHttpReceiveResponse(h, ptr::null_mut())?;
            let mut code = 0u32;
            let mut len = 4;
            WinHttpQueryHeaders(
                h,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some(ptr::from_mut(&mut code).cast()),
                &mut len,
                ptr::null_mut(),
            )?;
            if code == 304 && conditional.is_some() {
                return Ok(None);
            }
            if code != 200 {
                return Err(io::Error::other(format!("HTTP {code}")));
            }
            let mut etag = [0u16; 208];
            len = std::mem::size_of_val(&etag) as u32;
            let tag = if WinHttpQueryHeaders(
                h,
                WINHTTP_QUERY_ETAG,
                PCWSTR::null(),
                Some(etag.as_mut_ptr().cast()),
                &mut len,
                ptr::null_mut(),
            )
            .is_ok()
            {
                String::from_utf16_lossy(&etag[..len as usize / 2])
            } else {
                String::new()
            };
            let mut remaining = limit;
            let mut buf = [0u8; 32 * 1024];
            loop {
                if started.elapsed() > Duration::from_secs(seconds) {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                let mut read = 0;
                WinHttpReadData(h, buf.as_mut_ptr().cast(), buf.len() as u32, &mut read)?;
                if read == 0 {
                    break;
                }
                if read as usize > remaining {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                remaining -= read as usize;
                out.write_all(&buf[..read as usize])?;
            }
            Ok(Some(tag))
        }
    }
}
