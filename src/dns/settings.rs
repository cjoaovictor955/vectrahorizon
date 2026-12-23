//! Only the UI thread changes the per-run preference. A Windows request
//! has to pass a separate confirmation bound to an adapter snapshot.
use super::{
    Provider,
    system::{self, Adapter},
};
use crate::{Browser, Msg, Panel};
use tao::event_loop::EventLoopProxy;
use windows::Win32::{
    Foundation::{GlobalFree, HGLOBAL},
    Networking::WinHttp::{
        WINHTTP_CURRENT_USER_IE_PROXY_CONFIG, WinHttpGetIEProxyConfigForCurrentUser,
    },
};

const OPTIONS: [Option<Provider>; 4] = [
    None,
    Some(Provider::Google),
    Some(Provider::Cloudflare),
    Some(Provider::Security),
];

pub(crate) fn code(value: Option<Provider>) -> i32 {
    match value {
        None => 0,
        Some(Provider::Google) => 1,
        Some(Provider::Cloudflare) => 2,
        Some(Provider::Security) => 3,
    }
}

fn direct_allowed() -> Result<(), &'static str> {
    if [
        "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS",
        "WEBVIEW2_USER_DATA_FOLDER",
        "WEBVIEW2_BROWSER_EXECUTABLE_FOLDER",
    ]
    .iter()
    .any(|k| std::env::var_os(k).is_some_and(|s| !s.is_empty()))
    {
        return Err("DNS direto indisponível com parâmetros externos do WebView2.");
    }
    let mut proxy = WINHTTP_CURRENT_USER_IE_PROXY_CONFIG::default();
    // SAFETY: Windows owns the input and transfers up to three strings via
    // GlobalAlloc. Don't copy any proxy names or credentials into our UI.
    unsafe {
        WinHttpGetIEProxyConfigForCurrentUser(&mut proxy)
            .map_err(|_| "Não foi possível conferir o proxy do Windows.")?;
        let configured = !proxy.lpszProxy.is_null() || !proxy.lpszAutoConfigUrl.is_null();
        for s in [
            proxy.lpszProxy,
            proxy.lpszAutoConfigUrl,
            proxy.lpszProxyBypass,
        ] {
            if !s.is_null() {
                let _ = GlobalFree(Some(HGLOBAL(s.0.cast())));
            }
        }
        if configured {
            return Err("Há um proxy configurado. Mantenha o DNS do Windows.");
        }
    }
    Ok(())
}

#[derive(Debug)]
pub(crate) struct Update {
    result: Result<Adapter, String>,
    change: Option<Result<(), String>>,
}

pub(crate) struct Settings {
    events: EventLoopProxy<Msg>,
    pub(crate) provider: Option<Provider>,
    windows: bool,
    busy: bool,
    adapter: Option<Adapter>,
    pending: Option<Option<Provider>>,
    notice: String,
}

impl Settings {
    pub(crate) fn new(events: EventLoopProxy<Msg>) -> Self {
        Self {
            events,
            provider: None,
            windows: false,
            busy: false,
            adapter: None,
            pending: None,
            notice: String::new(),
        }
    }
    pub(crate) fn dismiss(&mut self) {
        self.windows = false;
        self.pending = None;
        self.adapter = None;
        self.notice.clear();
    }
    fn query(&mut self, plan: Option<(Adapter, Option<Provider>)>) -> crate::Result<()> {
        if self.busy {
            return Ok(());
        }
        let events = self.events.clone();
        let changing = plan.is_some();
        std::thread::Builder::new()
            .name("dns-ipv4".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(|| {
                    let change = plan.map(|(adapter, provider)| system::apply(&adapter, provider));
                    Update {
                        result: system::current(),
                        change,
                    }
                })
                .unwrap_or_else(|_| Update {
                    result: Err("Não foi possível conferir o estado da conexão.".into()),
                    change: None,
                });
                let _ = events.send_event(Msg::Dns(Box::new(result)));
            })?;
        self.busy = true;
        self.pending = None;
        self.notice = if changing {
            "Aguardando autorização e confirmação do Windows…"
        } else {
            "Consultando a conexão IPv4…"
        }
        .into();
        Ok(())
    }
    pub(crate) fn accept(&mut self, update: Update) {
        self.busy = false;
        // A late result from the system scope must never overwrite the
        // browser's status or reintroduce adapter data after dismissal.
        if !self.windows {
            return;
        }
        self.pending = None;
        self.adapter = None;
        self.notice = match update.result {
            Ok(adapter) => {
                self.adapter = Some(adapter);
                match update.change {
                    Some(Ok(())) => "Alteração confirmada no Windows.".into(),
                    Some(Err(error)) => error,
                    None => String::new(),
                }
            }
            Err(error) => error,
        };
    }
    #[cfg(feature = "dev-mcp")]
    pub(crate) fn adapter_ready(&self) -> bool {
        self.windows && self.adapter.is_some() && !self.busy
    }
}

pub(crate) struct Display {
    pub(crate) selected: i32,
    pub(crate) windows: bool,
    pub(crate) confirmation: i32,
    pub(crate) enabled: bool,
    pub(crate) waiting: bool,
    pub(crate) status: String,
    pub(crate) details: String,
}

impl Browser {
    pub(crate) fn dns_display(&self) -> Display {
        let dns = &self.dns;
        let windows = self.panel == Panel::Dns && dns.windows && !self.current().private;
        let pending = self.tabs.iter().any(|t| {
            !t.vpn.active()
                && t.view.is_some()
                && t.route.as_ref().and_then(|r| r.provider()) != dns.provider
        });
        let mut display = Display {
            selected: code(dns.provider),
            windows,
            confirmation: -1,
            enabled: true,
            waiting: pending,
            status: String::new(),
            details: String::new(),
        };
        if self.panel != Panel::Dns {
            return display;
        }
        if windows {
            display.confirmation = dns.pending.map_or(-1, code);
            display.enabled = dns.adapter.is_some() && !dns.busy;
            display.selected = -1;
            if let Some(a) = &dns.adapter {
                display.selected = OPTIONS.into_iter().find(|&p| a.matches(p)).map_or(-1, code);
                if cfg!(feature = "dev-mcp") {
                    display.status = "Conexão IPv4 detectada".into();
                    display.details = "Os dados locais ficam ocultos na versão de testes.".into();
                } else {
                    display.status = format!("{}  ·  IPv4", a.name());
                    display.details = a.servers();
                }
            }
            if !dns.notice.is_empty() {
                display.details = std::mem::replace(&mut display.status, dns.notice.clone());
            }
        } else {
            display.status = if !dns.notice.is_empty() && !dns.busy {
                dns.notice.clone()
            } else if pending {
                "Feche as abas de site completo para aplicar.".into()
            } else {
                format!(
                    "Nesta sessão  ·  {}",
                    dns.provider.map_or("Usar DNS do Windows", Provider::label)
                )
            };
            display.details = if pending {
                "Leitura atualizada. Sites ainda usam a rota anterior.".into()
            } else {
                "Vale para novas conexões. Downloads em curso continuam.".into()
            };
        }
        display
    }

    pub(crate) fn dns_command(&mut self, cmd: i32) -> crate::Result<()> {
        if self.shell.locked() {
            return Ok(());
        }
        if cmd == 40 {
            self.dns.dismiss();
            self.panel = if self.panel == Panel::Dns {
                Panel::Page
            } else {
                Panel::Dns
            };
            return self.render(true, true);
        }
        if self.panel != Panel::Dns {
            return Ok(());
        }
        match cmd {
            41 => self.dns.dismiss(),
            42 | 49 if !self.current().private => {
                self.dns.windows = true;
                if self.dns.busy && self.dns.notice.is_empty() {
                    self.dns.notice = "Aguardando o Windows…".into();
                }
                self.dns.query(None)?;
            }
            43..=46 if self.dns.pending.is_none() => {
                let provider = OPTIONS[(cmd - 43) as usize];
                if self.dns.windows {
                    if !self.current().private
                        && !self.dns.busy
                        && let Some(a) = &self.dns.adapter
                    {
                        self.dns.notice.clear();
                        if a.matches(provider) {
                            self.dns.notice = "O Windows já usa essa configuração.".into();
                        } else {
                            self.dns.pending = Some(provider);
                        }
                    }
                } else {
                    self.set_provider(provider)?;
                }
            }
            47 if self.dns.windows && !self.current().private && !self.dns.busy => {
                if let (Some(provider), Some(a)) =
                    (self.dns.pending.take(), self.dns.adapter.clone())
                {
                    self.dns.query(Some((a, provider)))?;
                }
            }
            48 => self.dns.pending = None,
            _ => return Ok(()),
        }
        self.render(false, true)
    }

    pub(crate) fn set_provider(&mut self, provider: Option<Provider>) -> crate::Result<()> {
        if let Some(provider) = provider {
            if let Err(reason) = direct_allowed() {
                self.dns.notice = reason.into();
                return Ok(());
            }
            for route in self
                .tabs
                .iter()
                .filter(|t| !t.vpn.active())
                .filter_map(|t| t.route.as_ref())
            {
                route.select(provider)?;
            }
        }
        self.dns.provider = provider;
        self.dns.notice.clear();
        Ok(())
    }
}
