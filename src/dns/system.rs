//! Windows IPv4 settings only. Reading the active route and adapter never elevates.
use super::Provider;
use std::{mem::MaybeUninit, net::Ipv4Addr};
use windows::{
    Win32::{
        Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_SUCCESS},
        NetworkManagement::{
            IpHelper::{
                ConvertInterfaceLuidToGuid, DNS_INTERFACE_SETTINGS,
                DNS_INTERFACE_SETTINGS_VERSION1, FreeInterfaceDnsSettings, FreeMibTable,
                GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_MULTICAST, GAA_FLAG_SKIP_UNICAST,
                GetAdaptersAddresses, GetInterfaceDnsSettings, GetIpForwardTable2,
                IF_TYPE_SOFTWARE_LOOPBACK, IP_ADAPTER_ADDRESSES_LH, IP_ADAPTER_DHCP_ENABLED,
                MIB_IPFORWARD_ROW2, MIB_IPFORWARD_TABLE2,
            },
            Ndis::IfOperStatusUp,
        },
        Networking::WinSock::{AF_INET, SOCKADDR_IN},
    },
    core::GUID,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Adapter {
    guid: GUID,
    network: GUID,
    luid: u64,
    name: String,
    dhcp: bool,
    configured: Vec<Ipv4Addr>,
    effective: Vec<Ipv4Addr>,
}

impl Adapter {
    #[cfg(feature = "dev-mcp")]
    pub(super) fn diagnostics(&self) -> (bool, usize) {
        (!self.configured.is_empty(), self.effective.len())
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn servers(&self) -> String {
        let mode = if self.configured.is_empty() {
            "Automático"
        } else {
            "Manual"
        };
        let addresses = self
            .effective
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>();
        if addresses.is_empty() {
            return format!("{mode} · sem servidores IPv4");
        }
        format!("{mode} · {}", addresses.join(", "))
    }

    pub(super) fn matches(&self, provider: Option<Provider>) -> bool {
        match provider {
            Some(p) => self.configured == p.ipv4() && self.effective == self.configured,
            None => self.configured.is_empty() && !self.effective.is_empty(),
        }
    }

    #[cfg(any(not(feature = "dev-mcp"), test))]
    fn check(&self, provider: Option<Provider>) -> Result<(), String> {
        if provider.is_none() && !self.dhcp {
            return Err(
                "Sem DHCP IPv4. Confira o DNS automático nas configurações do Windows.".into(),
            );
        }
        Ok(())
    }
}

fn parse_servers(list: &str) -> Result<Vec<Ipv4Addr>, String> {
    list.split([',', ' '])
        .filter(|s| !s.is_empty())
        .map(|s| {
            s.parse()
                .map_err(|_| "Configuração de DNS IPv4 não reconhecida.".to_owned())
        })
        .collect()
}

fn configured_servers(guid: GUID) -> Result<Vec<Ipv4Addr>, String> {
    struct Settings(DNS_INTERFACE_SETTINGS);
    impl Drop for Settings {
        fn drop(&mut self) {
            // SAFETY: only constructed on success and owns the returned strings.
            unsafe { FreeInterfaceDnsSettings(&mut self.0) }
        }
    }
    let mut value = DNS_INTERFACE_SETTINGS {
        Version: DNS_INTERFACE_SETTINGS_VERSION1,
        ..Default::default()
    };
    // SAFETY: V1 output with only Version set, as required by GetInterfaceDnsSettings.
    if unsafe { GetInterfaceDnsSettings(guid, &mut value) } != ERROR_SUCCESS {
        return Err("Não foi possível consultar a configuração de DNS IPv4.".into());
    }
    let settings = Settings(value);
    let read = |ptr: windows::core::PWSTR| {
        if ptr.is_null() {
            return Ok(String::new());
        }
        // SAFETY: both strings are NUL-terminated and valid until settings drops.
        unsafe { ptr.to_string() }.map_err(|_| "Configuração de DNS inválida.".to_owned())
    };
    if !read(settings.0.ProfileNameServer)?.is_empty() {
        return Err("O perfil de rede tem DNS próprio. Use as configurações do Windows.".into());
    }
    parse_servers(&read(settings.0.NameServer)?)
}

fn default_routes() -> Result<Vec<(u64, u32)>, String> {
    struct Table(*mut MIB_IPFORWARD_TABLE2);
    impl Drop for Table {
        fn drop(&mut self) {
            // SAFETY: unique allocation returned by GetIpForwardTable2.
            unsafe { FreeMibTable(self.0.cast()) }
        }
    }
    let mut ptr = std::ptr::null_mut();
    // SAFETY: valid output pointer, AF_INET requests only IPv4 routes.
    if unsafe { GetIpForwardTable2(AF_INET, &mut ptr) } != ERROR_SUCCESS || ptr.is_null() {
        return Err("Não foi possível consultar as rotas IPv4.".into());
    }
    let table = Table(ptr);
    let mut routes = Vec::new();
    // SAFETY: Windows allocates NumEntries consecutive aligned rows beginning at
    // Table. Use the raw field address as the declared array has just one row.
    unsafe {
        let first = (&raw const (*table.0).Table).cast::<MIB_IPFORWARD_ROW2>();
        for i in 0..(*table.0).NumEntries as usize {
            let row = &*first.add(i);
            if !row.Loopback
                && row.ValidLifetime != 0
                && row.DestinationPrefix.PrefixLength == 0
                && row.DestinationPrefix.Prefix.Ipv4.sin_addr.S_un.S_addr == 0
            {
                routes.push((row.InterfaceLuid.Value, row.Metric));
            }
        }
    }
    Ok(routes)
}

fn preferred(ranked: &[(u64, u64)]) -> Result<u64, String> {
    let &(luid, best) = ranked
        .iter()
        .min_by_key(|(_, cost)| *cost)
        .ok_or("Sem interface IPv4 padrão ativa.")?;
    if ranked.iter().any(|&(id, cost)| cost == best && id != luid) {
        return Err("Há várias interfaces IPv4 com a mesma prioridade. Use o Windows.".into());
    }
    Ok(luid)
}

pub(crate) fn current() -> Result<Adapter, String> {
    let routes = default_routes()?;
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_UNICAST;
    let mut bytes = 15 * 1024u32;
    for _ in 0..3 {
        if bytes == 0 || bytes > 4 * 1024 * 1024 {
            break;
        }
        let count = (bytes as usize).div_ceil(size_of::<IP_ADAPTER_ADDRESSES_LH>());
        let mut buffer = vec![MaybeUninit::<IP_ADAPTER_ADDRESSES_LH>::zeroed(); count];
        let head = buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        // SAFETY: aligned allocation with at least bytes writable bytes. Windows
        // returns linked structures and their strings within this same buffer.
        let result = unsafe {
            GetAdaptersAddresses(u32::from(AF_INET.0), flags, None, Some(head), &mut bytes)
        };
        if result == ERROR_BUFFER_OVERFLOW.0 {
            continue;
        }
        if result != ERROR_SUCCESS.0 {
            break;
        }
        let mut ranked = Vec::new();
        let mut candidates = Vec::new();
        let mut cursor = head;
        // SAFETY: only follow the successful result's linked lists while the
        // buffer is live. All fields read are present on Windows 11.
        while let Some(adapter) = unsafe { cursor.as_ref() } {
            cursor = adapter.Next;
            if adapter.OperStatus != IfOperStatusUp || adapter.IfType == IF_TYPE_SOFTWARE_LOOPBACK {
                continue;
            }
            // SAFETY: Value is the integer representation of the LUID union.
            let luid = unsafe { adapter.Luid.Value };
            if let Some(cost) = routes
                .iter()
                .filter_map(|&(id, cost)| (id == luid).then_some(cost))
                .min()
            {
                ranked.push((luid, u64::from(cost) + u64::from(adapter.Ipv4Metric)));
                candidates.push((luid, adapter));
            }
        }
        let luid = preferred(&ranked)?;
        let (_, adapter) = candidates
            .into_iter()
            .find(|(id, _)| *id == luid)
            .ok_or("Interface IPv4 indisponível.")?;
        let mut guid = GUID::zeroed();
        // SAFETY: valid LUID from Windows and a writable GUID.
        if unsafe { ConvertInterfaceLuidToGuid(&adapter.Luid, &mut guid) } != ERROR_SUCCESS
            || guid == GUID::zeroed()
            || adapter.FriendlyName.is_null()
        {
            return Err("Não foi possível identificar a interface IPv4.".into());
        }
        // SAFETY: NUL-terminated name and DNS list still owned by buffer.
        let name = unsafe { adapter.FriendlyName.to_string() }
            .map_err(|_| "Nome de interface inválido.")?;
        let hidden = |c: char| {
            c.is_control()
                || matches!(c, '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        };
        if name.trim().is_empty() || name.chars().any(hidden) {
            return Err("Confira o nome da interface nas configurações do Windows.".into());
        }
        let mut effective = Vec::new();
        let mut dns = adapter.FirstDnsServerAddress;
        // SAFETY: Windows provides a terminated list of valid socket addresses.
        // Check each length and family before interpreting the IPv4 union.
        unsafe {
            while let Some(node) = dns.as_ref() {
                dns = node.Next;
                let addr = node.Address;
                if addr.iSockaddrLength < size_of::<SOCKADDR_IN>() as i32
                    || addr.lpSockaddr.is_null()
                {
                    return Err("Endereço DNS inválido.".into());
                }
                if (*addr.lpSockaddr).sa_family == AF_INET {
                    let v4 = addr.lpSockaddr.cast::<SOCKADDR_IN>().read_unaligned();
                    effective.push(Ipv4Addr::from(v4.sin_addr.S_un.S_addr.to_ne_bytes()));
                }
            }
        }
        let configured = configured_servers(guid)?;
        if !configured.is_empty() && configured != effective {
            return Err(
                "DNS manual e DNS ativo divergem. Confira as configurações do Windows.".into(),
            );
        }
        return Ok(Adapter {
            guid,
            network: adapter.NetworkGuid,
            luid,
            name,
            // SAFETY: Flags is the integer view of this Win32 bitfield union.
            dhcp: unsafe { adapter.Anonymous2.Flags } & IP_ADAPTER_DHCP_ENABLED != 0,
            configured,
            effective,
        });
    }
    Err("Não foi possível enumerar as interfaces IPv4.".into())
}

// Only four operations exist. The argument commits to both the operation and
// the snapshot shown in the UI. It is not an authorization token: elevation
// is enforced separately. No user-supplied address or interface is accepted.
#[cfg(any(not(feature = "dev-mcp"), test))]
mod request {
    use super::*;
    use std::fmt::Write;
    use windows::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};

    pub(super) const MODES: [Option<Provider>; 4] = [
        None,
        Some(Provider::Google),
        Some(Provider::Cloudflare),
        Some(Provider::Security),
    ];

    pub(super) fn nameservers(provider: Option<Provider>) -> Vec<u16> {
        // An empty NUL-terminated string clears the IPv4 static override.
        let value = provider
            .map(|p| {
                let [first, second] = p.ipv4();
                format!("{first},{second}")
            })
            .unwrap_or_default();
        value.encode_utf16().chain([0]).collect()
    }

    pub(super) fn digest(adapter: &Adapter, provider: Option<Provider>) -> Result<String, String> {
        // Both ends run the same executable. Never persist or log the snapshot.
        let input = format!("vh-dns-ipv4/v1|{adapter:?}|{provider:?}");
        let mut hash = [0; 32];
        // SAFETY: Windows' SHA-256 pseudo-handle needs no cleanup. The bounded
        // adapter description and 32-byte output live throughout the call.
        unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, input.as_bytes(), &mut hash) }
            .ok()
            .map_err(|_| "Falha ao verificar o estado da interface.")?;
        let mut code = String::with_capacity(64);
        for byte in hash {
            write!(code, "{byte:02x}").map_err(|_| "Falha ao preparar a solicitação.")?;
        }
        Ok(code)
    }

    pub(super) fn resolve(adapter: &Adapter, code: &str) -> Option<Option<Provider>> {
        if code.len() != 64 || !code.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        MODES
            .into_iter()
            .find(|&mode| digest(adapter, mode).as_deref().is_ok_and(|s| s == code))
    }
}

#[cfg(any(feature = "dev-mcp", test))]
pub(crate) fn apply(_: &Adapter, _: Option<Provider>) -> Result<(), String> {
    Err("O DNS do Windows só pode ser alterado na versão normal do VectraHorizon.".into())
}

#[cfg(all(test, not(feature = "dev-mcp")))]
pub(crate) fn helper() -> Option<i32> {
    None
}

#[cfg(not(any(feature = "dev-mcp", test)))]
pub(crate) use elevated::{apply, helper};

#[cfg(not(any(feature = "dev-mcp", test)))]
mod elevated {
    use super::*;
    use windows::{
        Win32::{
            Foundation::{ERROR_CANCELLED, HANDLE, WAIT_OBJECT_0},
            NetworkManagement::IpHelper::{DNS_SETTING_NAMESERVER, SetInterfaceDnsSettings},
            Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation},
            System::{
                Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
                Threading::{
                    GetCurrentProcess, GetExitCodeProcess, OpenProcessToken, WaitForSingleObject,
                },
            },
            UI::Shell::{
                SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
                ShellExecuteExW,
            },
        },
        core::{HSTRING, Owned, PCWSTR, PWSTR, w},
    };

    const SWITCH: &str = "--vh-dns-ipv4";
    const DENIED: i32 = 10;
    const CHANGED: i32 = 11;
    const REFUSED: i32 = 12;
    const UNVERIFIED: i32 = 13;
    const STALE: &str = "A interface ou o DNS mudou. Confira os dados e confirme novamente.";
    const UNCERTAIN: &str = "Não foi possível confirmar o resultado. Confira o DNS no Windows.";

    fn is_elevated() -> bool {
        let mut handle = HANDLE::default();
        // SAFETY: query-only handle owned on success, closed by Owned. Output
        // length and buffer match the fixed TokenElevation information class.
        unsafe {
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut handle).is_err() {
                return false;
            }
            let token = Owned::new(handle);
            let mut info = TOKEN_ELEVATION::default();
            let mut written = 0;
            let size = size_of::<TOKEN_ELEVATION>() as u32;
            GetTokenInformation(
                *token,
                TokenElevation,
                Some((&raw mut info).cast()),
                size,
                &mut written,
            )
            .is_ok()
                && written == size
                && info.TokenIsElevated != 0
        }
    }

    fn verified(before: &Adapter, provider: Option<Provider>) -> bool {
        current().is_ok_and(|after| {
            before.guid == after.guid
                && before.luid == after.luid
                && before.network == after.network
                && after.matches(provider)
        })
    }

    fn update(code: &str) -> i32 {
        if !is_elevated() {
            return DENIED;
        }
        let Ok(adapter) = current() else {
            return CHANGED;
        };
        let Some(provider) = request::resolve(&adapter, code) else {
            return CHANGED;
        };
        if adapter.check(provider).is_err() {
            return DENIED;
        }
        if adapter.matches(provider) {
            return 0;
        }
        // Do not copy the old settings or set IPv6, suffix or profile flags.
        let mut wide = request::nameservers(provider);
        let settings = DNS_INTERFACE_SETTINGS {
            Version: DNS_INTERFACE_SETTINGS_VERSION1,
            Flags: u64::from(DNS_SETTING_NAMESERVER),
            NameServer: PWSTR(wide.as_mut_ptr()),
            ..Default::default()
        };
        // SAFETY: the GUID was looked up locally and matched the confirmed
        // snapshot. Only NameServer points into storage, live for this call.
        if unsafe { SetInterfaceDnsSettings(adapter.guid, &settings) } != ERROR_SUCCESS {
            return REFUSED;
        }
        // DHCP can take a moment to publish addresses. Retry reads only. A
        // second write here could overwrite a concurrent administrator change.
        for delay in [0, 150, 350, 750, 1500] {
            if delay != 0 {
                std::thread::sleep(std::time::Duration::from_millis(delay));
            }
            if verified(&adapter, provider) {
                return 0;
            }
        }
        UNVERIFIED
    }

    /// Called before any browser startup. Malformed helper requests exit too.
    pub(crate) fn helper() -> Option<i32> {
        let mut args = std::env::args_os().skip(1);
        if args.next()? != SWITCH {
            return None;
        }
        let Some(code) = args.next() else {
            return Some(DENIED);
        };
        if args.next().is_some() {
            return Some(DENIED);
        }
        Some(code.to_str().map_or(DENIED, update))
    }

    /// Only called on a dedicated thread after explicit UI confirmation.
    pub(crate) fn apply(adapter: &Adapter, provider: Option<Provider>) -> Result<(), String> {
        if current()? != *adapter {
            return Err(STALE.into());
        }
        if adapter.matches(provider) {
            return Ok(());
        }
        adapter.check(provider)?;
        let code = request::digest(adapter, provider)?;
        let path = std::env::current_exe().map_err(|_| "Executável indisponível.")?;
        let file = HSTRING::from(path.as_os_str());
        let args = HSTRING::from(format!("{SWITCH} {code}"));
        let mut launch = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
            lpVerb: w!("runas"),
            lpFile: PCWSTR(file.as_ptr()),
            lpParameters: PCWSTR(args.as_ptr()),
            ..Default::default()
        };
        // SAFETY: initialize and balance COM on this worker. The strings live
        // through synchronous shell dispatch. No shell command is interpreted.
        let launched = unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED)
                .ok()
                .map_err(|_| "Não foi possível preparar a autorização do Windows.")?;
            let result = ShellExecuteExW(&mut launch);
            CoUninitialize();
            result
        };
        launched.map_err(|err| {
            if err.code() == ERROR_CANCELLED.to_hresult() {
                "Autorização cancelada. O DNS não foi alterado."
            } else {
                "O Windows não autorizou a execução do auxiliar de DNS."
            }
        })?;
        if launch.hProcess.is_invalid() {
            return Err(UNCERTAIN.into());
        }
        let mut status = 0;
        // SAFETY: NOCLOSEPROCESS transfers a live process handle to us. It is
        // released exactly once, including on timeout or query failure.
        unsafe {
            let process = Owned::new(launch.hProcess);
            if WaitForSingleObject(*process, 30_000) != WAIT_OBJECT_0
                || GetExitCodeProcess(*process, &mut status).is_err()
            {
                return Err(UNCERTAIN.into());
            }
        }
        match status as i32 {
            0 if verified(adapter, provider) => Ok(()),
            CHANGED => Err(STALE.into()),
            DENIED => Err("A alteração requer autorização administrativa.".into()),
            REFUSED => Err("O Windows recusou a configuração de DNS IPv4.".into()),
            _ => Err(UNCERTAIN.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Adapter {
        Adapter {
            guid: GUID::from_u128(17),
            network: GUID::from_u128(42),
            luid: 4,
            name: "Wi-Fi".into(),
            dhcp: true,
            configured: vec![],
            effective: vec![Ipv4Addr::new(192, 0, 2, 1)],
        }
    }

    #[test]
    fn ambiguous_default_routes_are_rejected() {
        assert!(preferred(&[]).is_err());
        assert!(preferred(&[(11, 9), (12, 9)]).is_err());
        assert_eq!(preferred(&[(11, 7), (11, 7), (12, 9)]), Ok(11));
        assert_eq!(preferred(&[(11, 9), (12, 9), (13, 7)]), Ok(13));
    }

    #[test]
    fn only_ipv4_literals_can_describe_the_manual_configuration() {
        assert_eq!(parse_servers("  ").unwrap(), Vec::<Ipv4Addr>::new());
        assert_eq!(
            parse_servers("8.8.8.8, 8.8.4.4").unwrap(),
            Provider::Google.ipv4()
        );
        assert_eq!(
            parse_servers("1.1.1.1 1.0.0.1").unwrap(),
            Provider::Cloudflare.ipv4()
        );
        for bad in ["::1", "dns.google", "8.8.8.8;cmd", "1.1.1.1:53"] {
            assert!(parse_servers(bad).is_err());
        }
    }

    #[test]
    fn matching_dhcp_addresses_are_not_proof_of_manual_configuration() {
        let mut adapter = sample();
        let selected = Some(Provider::Google);
        adapter.effective = Provider::Google.ipv4().to_vec();
        assert!(adapter.matches(None));
        assert!(!adapter.matches(selected));
        adapter.configured = adapter.effective.clone();
        assert!(!adapter.matches(None));
        assert!(adapter.matches(selected));
        adapter.effective.reverse();
        assert!(!adapter.matches(selected));
        adapter.dhcp = false;
        assert!(adapter.check(None).is_err());
    }

    #[test]
    fn modes_encode_only_empty_reset_or_exact_provider_pair() {
        for (mode, text) in [
            (None, "\0"),
            (Some(Provider::Google), "8.8.8.8,8.8.4.4\0"),
            (Some(Provider::Cloudflare), "1.1.1.1,1.0.0.1\0"),
            (Some(Provider::Security), "1.1.1.2,1.0.0.2\0"),
        ] {
            assert_eq!(
                request::nameservers(mode),
                text.encode_utf16().collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn request_is_bound_to_adapter_network_and_both_dns_lists() {
        let adapter = sample();
        for mode in request::MODES {
            let code = request::digest(&adapter, mode).unwrap();
            assert_eq!(request::resolve(&adapter, &code), Some(mode));
            assert_eq!(code.len(), 64);
            let mut changed = adapter.clone();
            changed.guid = GUID::from_u128(18);
            assert_eq!(request::resolve(&changed, &code), None);
            let mut changed = adapter.clone();
            changed.network = GUID::from_u128(43);
            assert_eq!(request::resolve(&changed, &code), None);
            let mut changed = adapter.clone();
            changed.effective.clear();
            assert_eq!(request::resolve(&changed, &code), None);
            let mut changed = adapter.clone();
            changed.configured = changed.effective.clone();
            assert_eq!(request::resolve(&changed, &code), None);
        }
        for bad in ["", "automatic", "127.0.0.1", "& start cmd", "Wi-Fi"] {
            assert_eq!(request::resolve(&adapter, bad), None);
        }
    }

    #[test]
    fn test_build_cannot_elevate_or_configure_windows() {
        for mode in request::MODES {
            assert!(apply(&sample(), mode).is_err());
        }
    }
}
