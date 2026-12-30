//! Check local ownership on demand. This cannot attest WARP tunnel health.
use std::net::Ipv4Addr;
use windows::{
    Win32::{
        Foundation::ERROR_INSUFFICIENT_BUFFER,
        NetworkManagement::IpHelper::{
            GetTcpTable2, MIB_TCP_STATE_ESTAB, MIB_TCP_STATE_LISTEN, MIB_TCPROW2 as Row,
            MIB_TCPTABLE2,
        },
        System::Threading::{
            OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        },
        UI::Shell::{FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, SHGetKnownFolderPath},
    },
    core::{Owned, PWSTR},
};

pub(crate) const PORT: u16 = 40000;
const MISSING: &str =
    "A conexão não ficou pronta. Confira se o WARP está aberto e tente novamente.";
const UNTRUSTED: &str = "Não foi possível confirmar que a porta 40000 pertence ao Cloudflare WARP.";
const UNAVAILABLE: &str = "O Windows não permitiu verificar o proxy local do Cloudflare WARP.";

pub(crate) fn check() -> Result<(), &'static str> {
    verify_process(owner_pid(PORT, None)?)
}

/// Call while holding the connected client socket, before sending any data.
pub(crate) fn check_peer(client_port: u16) -> Result<(), &'static str> {
    verify_process(owner_pid(PORT, Some(client_port))?)
}

fn select_pid(rows: &[Row], port: u16, client: Option<u16>) -> Result<u32, &'static str> {
    let host = u32::from_ne_bytes(Ipv4Addr::LOCALHOST.octets());
    let mut pid = None;
    for row in rows {
        if u16::from_be(row.dwLocalPort as u16) != port {
            continue;
        }
        let matches = match client {
            Some(peer) => {
                row.dwState == MIB_TCP_STATE_ESTAB.0 as u32
                    && row.dwLocalAddr == host
                    && row.dwRemoteAddr == host
                    && u16::from_be(row.dwRemotePort as u16) == peer
            }
            None => {
                row.dwState == MIB_TCP_STATE_LISTEN.0 as u32
                    && (row.dwLocalAddr == host || row.dwLocalAddr == 0)
            }
        };
        if matches {
            if row.dwLocalAddr == 0 || row.dwOwningPid == 0 || pid.is_some() {
                return Err(UNTRUSTED);
            }
            pid = Some(row.dwOwningPid);
        }
    }
    pid.ok_or(if client.is_some() { UNTRUSTED } else { MISSING })
}

fn owner_pid(port: u16, client: Option<u16>) -> Result<u32, &'static str> {
    let mut size = 0;
    // SAFETY: null table requests only the required byte count.
    if unsafe { GetTcpTable2(None, &mut size, false) } != ERROR_INSUFFICIENT_BUFFER.0 {
        return Err(UNAVAILABLE);
    }
    const OFFSET: usize = std::mem::offset_of!(MIB_TCPTABLE2, table);
    const { assert!(align_of::<MIB_TCPTABLE2>() <= align_of::<u32>()) };
    for _ in 0..3 {
        let n = size as usize;
        if !(size_of::<MIB_TCPTABLE2>()..=16 * 1024 * 1024).contains(&n) {
            return Err(UNAVAILABLE);
        }
        let mut buf = vec![0u32; n.div_ceil(4)];
        // SAFETY: aligned storage of at least size bytes, owned for this call.
        let rc = unsafe { GetTcpTable2(Some(buf.as_mut_ptr().cast()), &mut size, false) };
        if rc == ERROR_INSUFFICIENT_BUFFER.0 {
            continue;
        }
        let count = buf[0] as usize;
        if rc != 0 || count > (n - OFFSET) / size_of::<Row>() {
            return Err(UNAVAILABLE);
        }
        // SAFETY: checked in-bounds array of initialized SDK rows. OFFSET
        // preserves row alignment and the buffer lives through select_pid.
        let rows = unsafe {
            std::slice::from_raw_parts(buf.as_ptr().byte_add(OFFSET).cast::<Row>(), count)
        };
        return select_pid(rows, port, client);
    }
    Err(UNAVAILABLE)
}

fn service_path(root: &str, image: &str) -> bool {
    !root.is_empty()
        && image.eq_ignore_ascii_case(&format!(r"{root}\Cloudflare\Cloudflare WARP\warp-svc.exe"))
}

fn verify_process(pid: u32) -> Result<(), &'static str> {
    let mut image = vec![0u16; 32768];
    let mut len = image.len() as u32;
    // SAFETY: Owned closes the new process handle, the output length is in
    // UTF-16 units, and take_pwstr consumes the Shell's CoTaskMem allocation.
    let root = unsafe {
        let folder = SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, None)
            .map_err(|_| UNAVAILABLE)?;
        let root = webview2_com::take_pwstr(folder);
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return verify_service(pid, &root);
        };
        let process = Owned::new(handle);
        if QueryFullProcessImageNameW(
            *process,
            PROCESS_NAME_WIN32,
            PWSTR(image.as_mut_ptr()),
            &mut len,
        )
        .is_err()
        {
            return verify_service(pid, &root);
        }
        root
    };
    let path = String::from_utf16(image.get(..len as usize).ok_or(UNAVAILABLE)?)
        .map_err(|_| UNAVAILABLE)?;
    if !service_path(&root, &path) {
        return Err(UNTRUSTED);
    }
    Ok(())
}

// The service denies process inspection to ordinary users on some WARP versions.
// SCM supplies both the running PID and the service's protected binary path.
fn verify_service(pid: u32, root: &str) -> Result<(), &'static str> {
    use windows::{
        Win32::System::Services::*,
        core::{PCWSTR, w},
    };
    let mut status = SERVICE_STATUS_PROCESS::default();
    let mut config = [0usize; 1024];
    let mut need = 0;
    // SAFETY: both handles are owned until the last query. Buffers are aligned
    // for the SDK structs. Check the returned string lies in config before use.
    unsafe {
        let scm = Owned::new(
            OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT)
                .map_err(|_| UNAVAILABLE)?,
        );
        let service = Owned::new(
            OpenServiceW(
                *scm,
                w!("CloudflareWARP"),
                SERVICE_QUERY_CONFIG | SERVICE_QUERY_STATUS,
            )
            .map_err(|_| UNAVAILABLE)?,
        );
        let bytes = std::slice::from_raw_parts_mut(
            std::ptr::from_mut(&mut status).cast::<u8>(),
            size_of::<SERVICE_STATUS_PROCESS>(),
        );
        QueryServiceStatusEx(*service, SC_STATUS_PROCESS_INFO, Some(bytes), &mut need)
            .map_err(|_| UNAVAILABLE)?;
        if pid == 0
            || status.dwProcessId != pid
            || status.dwCurrentState != SERVICE_RUNNING
            || status.dwServiceType != SERVICE_WIN32_OWN_PROCESS
        {
            return Err(UNTRUSTED);
        }
        let cfg = config.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>();
        let len = std::mem::size_of_val(&config);
        QueryServiceConfigW(*service, Some(cfg), len as u32, &mut need).map_err(|_| UNAVAILABLE)?;
        let ptr = (*cfg).lpBinaryPathName.0;
        let offset = ptr
            .addr()
            .checked_sub(config.as_ptr().addr())
            .filter(|&i| i < len && i % 2 == 0)
            .ok_or(UNTRUSTED)?;
        let raw = std::slice::from_raw_parts(
            config.as_ptr().byte_add(offset).cast::<u16>(),
            (len - offset) / 2,
        );
        let n = raw.iter().position(|&x| x == 0).ok_or(UNTRUSTED)?;
        let path = String::from_utf16(&raw[..n]).map_err(|_| UNTRUSTED)?;
        let path = path
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .unwrap_or(&path);
        if !service_path(root, path) {
            return Err(UNTRUSTED);
        }
    }
    Ok(())
}

pub(crate) fn cli() -> Result<std::path::PathBuf, &'static str> {
    // SAFETY: resolve the protected application directory, never PATH or a page-supplied path.
    let folder = unsafe { SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, None) }
        .map_err(|_| UNAVAILABLE)?;
    Ok(std::path::PathBuf::from(webview2_com::take_pwstr(folder))
        .join(r"Cloudflare\Cloudflare WARP\warp-cli.exe"))
}

const SETUP: &str = "Conclua a instalação e aceite os termos no aplicativo Cloudflare WARP. Depois tente conectar de novo.";
const IN_USE: &str = "O WARP já está em uso ou é gerenciado. Para manter a conexão dos outros aplicativos, o Vectra não mudou nada.";

fn command(args: &[&str]) -> Result<Vec<u8>, &'static str> {
    use std::{
        io::Read,
        os::windows::process::CommandExt,
        process::{Command, Stdio},
        time::{Duration, Instant},
    };
    let program = cli()?;
    let mut child = Command::new(&program)
        .args(args)
        .current_dir(program.parent().ok_or(SETUP)?)
        .creation_flags(0x08000000)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| SETUP)?;
    let out = child.stdout.take().ok_or(SETUP)?;
    // Drain concurrently so a long settings report cannot fill the pipe.
    let reader = std::thread::Builder::new()
        .spawn(move || {
            let mut data = vec![];
            out.take(262145).read_to_end(&mut data).map_err(|_| SETUP)?;
            if data.len() > 262144 {
                return Err(SETUP);
            }
            Ok(data)
        })
        .map_err(|_| SETUP)?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return reader.join().map_err(|_| SETUP)?,
            Ok(Some(_)) => return Err(SETUP),
            Ok(None) if start.elapsed() < Duration::from_secs(5) => {
                std::thread::sleep(Duration::from_millis(30))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(SETUP);
            }
        }
    }
}
fn read(kind: &str) -> Result<serde_json::Value, &'static str> {
    serde_json::from_slice(&command(&["--json", kind])?).map_err(|_| SETUP)
}
fn local(v: &serde_json::Value) -> bool {
    v["settings"]["operation_mode"] == "proxy" && v["settings"]["proxy_port"] == PORT
}
fn configurable(v: &serde_json::Value, status: &serde_json::Value) -> bool {
    status["status"] == "Disconnected"
        && v["settings"].get("proxy_port").is_none_or(|p| p == PORT)
        && matches!(
            v["sources"]["operation_mode"].as_str(),
            Some("default" | "consumer_overrides")
        )
        && v["sources"]
            .get("proxy_port")
            .is_none_or(|p| matches!(p.as_str(), Some("default" | "consumer_overrides")))
        && (local(v)
            || (v["sources"]["operation_mode"] == "default"
                && v["settings"]["operation_mode"] == "warp"))
}
// Policy can change while the CLI prepares the proxy, even if the port stays the same.
fn can_connect(settings: &serde_json::Value, status: &serde_json::Value) -> bool {
    local(settings) && configurable(settings, status)
}
pub(crate) fn start() -> Result<(), &'static str> {
    let settings = read("settings")?;
    let status = read("status")?;
    if status["status"] == "Connected" && local(&settings) {
        return check();
    }
    if !configurable(&settings, &status) {
        return Err(IN_USE);
    }
    if !local(&settings) {
        command(&["mode", "proxy"])?;
    }
    if !can_connect(&read("settings")?, &read("status")?) {
        return Err("Conexão cancelada. Confira o modo local e as permissões do WARP.");
    }
    command(&["connect"])?;
    for _ in 0..24 {
        std::thread::sleep(std::time::Duration::from_millis(350));
        if read("status")?["status"] == "Connected" && local(&read("settings")?) {
            return check();
        }
    }
    Err(MISSING)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automation_respects_existing_routes() {
        use serde_json::json;
        let warp =
            json!({"settings":{"operation_mode":"warp"},"sources":{"operation_mode":"default"}});
        let off = json!({"status":"Disconnected"});
        assert!(configurable(&warp, &off));
        let mut custom = warp.clone();
        custom["settings"]["proxy_port"] = json!(8080);
        assert!(!configurable(&custom, &off));
        let mut managed = json!({"settings":{"operation_mode":"proxy","proxy_port":40000},"sources":{"operation_mode":"consumer_overrides","proxy_port":"default"}});
        assert!(configurable(&managed, &off));
        managed["sources"]["operation_mode"] = json!("policy");
        assert!(!configurable(&managed, &off));
        assert!(!configurable(&warp, &json!({"status":"Connected"})));
        assert!(!configurable(
            &json!({"settings":{"operation_mode":"warp"}}),
            &off
        ));
        assert!(!configurable(
            &json!({"settings":{"operation_mode":"proxy","proxy_port":8888}}),
            &off
        ));
        assert!(local(
            &json!({"settings":{"operation_mode":"proxy","proxy_port":40000}})
        ));
    }

    #[test]
    fn connect_rechecks_policy_even_when_the_proxy_is_still_local() {
        use serde_json::json;
        let off = json!({"status":"Disconnected"});
        let proxy = json!({
            "settings": {"operation_mode":"proxy", "proxy_port":40000},
            "sources": {"operation_mode":"consumer_overrides", "proxy_port":"default"}
        });
        assert!(can_connect(&proxy, &off));
        for field in ["operation_mode", "proxy_port"] {
            let mut managed = proxy.clone();
            managed["sources"][field] = json!("policy");
            assert!(local(&managed));
            assert!(!can_connect(&managed, &off), "{field}");
        }
        assert!(!can_connect(&proxy, &json!({"status":"Connecting"})));
        let warp =
            json!({"settings":{"operation_mode":"warp"},"sources":{"operation_mode":"default"}});
        assert!(configurable(&warp, &off));
        assert!(!can_connect(&warp, &off));
    }

    fn listener() -> Row {
        Row {
            dwLocalAddr: u32::from_ne_bytes(Ipv4Addr::LOCALHOST.octets()),
            dwLocalPort: PORT.to_be().into(),
            dwOwningPid: 123,
            dwState: MIB_TCP_STATE_LISTEN.0 as u32,
            ..Default::default()
        }
    }

    #[test]
    fn only_the_exact_ipv4_listener_counts() {
        let row = listener();
        let other = Row {
            dwLocalAddr: u32::from_ne_bytes([127, 0, 0, 2]),
            ..row
        };
        let connected = Row {
            dwState: MIB_TCP_STATE_ESTAB.0 as u32,
            ..row
        };
        let wrong_port = Row {
            dwLocalPort: (PORT + 1).to_be().into(),
            ..row
        };
        assert_eq!(
            select_pid(&[other, connected, wrong_port], PORT, None),
            Err(MISSING)
        );
        assert_eq!(select_pid(&[other, row], PORT, None), Ok(123));
    }

    #[test]
    fn wildcard_or_conflicting_owners_fail_closed() {
        let row = listener();
        let wildcard = Row {
            dwLocalAddr: 0,
            ..row
        };
        let second = Row {
            dwOwningPid: 456,
            ..row
        };
        assert_eq!(select_pid(&[wildcard], PORT, None), Err(UNTRUSTED));
        assert_eq!(select_pid(&[row, wildcard], PORT, None), Err(UNTRUSTED));
        assert_eq!(select_pid(&[row, second], PORT, None), Err(UNTRUSTED));
    }

    #[test]
    fn connected_peer_requires_the_exact_server_side_tuple() {
        let row = listener();
        let peer = Row {
            dwState: MIB_TCP_STATE_ESTAB.0 as u32,
            dwRemoteAddr: row.dwLocalAddr,
            dwRemotePort: 1234u16.to_be().into(),
            ..row
        };
        let other = Row {
            dwRemoteAddr: u32::from_ne_bytes([127, 0, 0, 2]),
            ..peer
        };
        assert_eq!(select_pid(&[row, other, peer], PORT, Some(1234)), Ok(123));
        assert_eq!(select_pid(&[peer], PORT, Some(5678)), Err(UNTRUSTED));
        assert_eq!(select_pid(&[peer, peer], PORT, Some(1234)), Err(UNTRUSTED));
    }

    #[test]
    fn service_path_must_match_in_full() {
        let root = r"D:\Aplicações";
        let path = r"D:\Aplicações\Cloudflare\Cloudflare WARP\WARP-SVC.EXE";
        assert!(service_path(root, path));
        assert!(!service_path(root, &format!("{path}.bak")));
        assert!(!service_path(
            root,
            r"D:\Temp\Cloudflare\Cloudflare WARP\warp-svc.exe"
        ));
    }

    #[test]
    fn local_test_process_is_identified_and_rejected() {
        let socket = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = socket.local_addr().unwrap().port();
        let pid = owner_pid(port, None).unwrap();
        assert_eq!(pid, std::process::id());
        assert_eq!(verify_process(pid), Err(UNTRUSTED));
        let _client = std::net::TcpStream::connect(socket.local_addr().unwrap()).unwrap();
        let (_stream, peer) = socket.accept().unwrap();
        assert_eq!(owner_pid(port, Some(peer.port())), Ok(pid));
    }
}
