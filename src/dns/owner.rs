//! Constrain the loopback endpoint to the browser and network processes of
//! the particular WebView2 environment that was given its port.
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use webview2_com::{Microsoft::Web::WebView2::Win32::*, ProcessInfosChangedEventHandler};
use windows::{
    Win32::{
        Foundation::ERROR_INSUFFICIENT_BUFFER,
        NetworkManagement::IpHelper::{GetTcpTable2, MIB_TCPROW2, MIB_TCPTABLE2},
    },
    core::Interface,
};
use wry::{WebView, WebViewExtWindows};

#[derive(Default)]
pub(super) struct Owners(Mutex<Vec<u32>>);

impl Owners {
    fn replace(&self, env: &ICoreWebView2Environment8) -> windows::core::Result<()> {
        let mut allowed = Vec::new();
        // SAFETY: queried on the owning STA. Only integer IDs are sent to
        // the I/O worker. No COM pointer ever leaves this thread.
        unsafe {
            let list = env.GetProcessInfos()?;
            let mut count = 0;
            list.Count(&mut count)?;
            for i in 0..count {
                let process = list.GetValueAtIndex(i)?;
                let mut kind = COREWEBVIEW2_PROCESS_KIND_BROWSER;
                process.Kind(&mut kind)?;
                if matches!(
                    kind,
                    COREWEBVIEW2_PROCESS_KIND_BROWSER | COREWEBVIEW2_PROCESS_KIND_UTILITY
                ) {
                    let mut pid = 0;
                    process.ProcessId(&mut pid)?;
                    if pid > 0 {
                        allowed.push(pid as u32);
                    }
                }
            }
        }
        if let Ok(mut pids) = self.0.lock() {
            *pids = allowed;
        }
        Ok(())
    }

    pub(super) fn bind(self: &Arc<Self>, view: &WebView) -> windows::core::Result<()> {
        let weak = Arc::downgrade(self);
        // SAFETY: both registration and callback run on the same STA. The
        // environment retains only a weak reference to this owner list.
        unsafe {
            let env = view.environment().cast::<ICoreWebView2Environment8>()?;
            let mut token = 0;
            env.add_ProcessInfosChanged(
                &ProcessInfosChangedEventHandler::create(Box::new(move |env, _| {
                    if let (Some(owners), Some(env)) = (weak.upgrade(), env) {
                        if let Ok(mut pids) = owners.0.lock() {
                            pids.clear();
                        }
                        owners.replace(&env.cast::<ICoreWebView2Environment8>()?)?;
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            self.replace(&env)
        }
    }

    pub(super) fn allows(&self, peer: u16, local: u16) -> bool {
        let Some(pid) = client_pid(peer, local) else {
            return false;
        };
        self.0.lock().is_ok_and(|ids| ids.contains(&pid))
    }
}

// Query the exact client-side loopback tuple. No table contents are logged,
// cached, returned over IPC, or used to identify unrelated applications.
fn client_pid(peer: u16, local: u16) -> Option<u32> {
    let mut size = 0;
    // SAFETY: the API first reports its buffer size without writing a table.
    if unsafe { GetTcpTable2(None, &mut size, false) } != ERROR_INSUFFICIENT_BUFFER.0 {
        return None;
    }
    let offset = std::mem::offset_of!(MIB_TCPTABLE2, table);
    const {
        assert!(align_of::<MIB_TCPTABLE2>() <= align_of::<u32>());
    }
    for _ in 0..3 {
        let n = size as usize;
        if !(size_of::<MIB_TCPTABLE2>()..=16 * 1024 * 1024).contains(&n) {
            return None;
        }
        let mut buf = vec![0u32; n.div_ceil(4)];
        // SAFETY: aligned writable storage for exactly the requested bytes.
        let rc = unsafe { GetTcpTable2(Some(buf.as_mut_ptr().cast()), &mut size, false) };
        if rc == ERROR_INSUFFICIENT_BUFFER.0 {
            continue;
        }
        if rc != 0 {
            return None;
        }
        let count = buf[0] as usize;
        if count > (n - offset) / size_of::<MIB_TCPROW2>() {
            return None;
        }
        // SAFETY: SDK layout and row count checked against allocated capacity.
        let rows = unsafe {
            std::slice::from_raw_parts(buf.as_ptr().byte_add(offset).cast::<MIB_TCPROW2>(), count)
        };
        let host = u32::from_ne_bytes(Ipv4Addr::LOCALHOST.octets());
        return rows
            .iter()
            .find(|row| {
                row.dwLocalAddr == host
                    && row.dwRemoteAddr == host
                    && u16::from_be(row.dwLocalPort as u16) == peer
                    && u16::from_be(row.dwRemotePort as u16) == local
            })
            .map(|row| row.dwOwningPid);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unrelated_loopback_clients_do_not_qualify() {
        use std::net::{TcpListener, TcpStream};
        let local = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = local.local_addr().unwrap();
        let _client = TcpStream::connect(address).unwrap();
        let (_stream, peer) = local.accept().unwrap();
        let owners = Owners::default();
        assert_eq!(
            client_pid(peer.port(), address.port()),
            Some(std::process::id())
        );
        assert!(!owners.allows(peer.port(), address.port()));
        owners.0.lock().unwrap().push(std::process::id());
        assert!(owners.allows(peer.port(), address.port()));
    }
}
