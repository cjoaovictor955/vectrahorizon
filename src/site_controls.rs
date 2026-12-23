//! Site state is fetched only on demand, on the owning WebView2 STA.
//! Cookies never cross the UI boundary with a value. No debugging port.
use crate::{
    Browser, Msg, Panel, Result,
    native::{Choice, ChoicePage, Pick, choices, post},
};
use tao::platform::windows::WindowExtWindows;
use url::Url;
use webview2_com::{
    CallDevToolsProtocolMethodCompletedHandler, GetCookiesCompletedHandler,
    GetNonDefaultPermissionSettingsCompletedHandler, Microsoft::Web::WebView2::Win32::*,
    SetPermissionStateCompletedHandler, take_pwstr,
};
use windows::{
    Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_YESNO, MessageBoxW},
    },
    core::{BOOL, HSTRING, Interface, PWSTR, w},
};
use wry::WebViewExtWindows;

const ACCESS: [(&str, COREWEBVIEW2_PERMISSION_KIND); 4] = [
    ("Notificações", COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS),
    ("Câmera", COREWEBVIEW2_PERMISSION_KIND_CAMERA),
    ("Microfone", COREWEBVIEW2_PERMISSION_KIND_MICROPHONE),
    ("Localização", COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION),
];

#[derive(Clone, PartialEq, Eq)]
struct Target {
    tab: u64,
    private: bool,
    url: Url,
}

impl Target {
    fn current(b: &Browser) -> Result<Self> {
        let tab = b.current();
        if b.shell.locked()
            || b.panel != Panel::Page
            || tab.reader.is_some()
            || tab.interrupted
            || !tab.page.has_document()
            || tab.loading
            || tab.page.navigation.busy()
        {
            return Err("Aguarde o carregamento do site.".into());
        }
        let live = tab.view.as_ref().ok_or("Site indisponível.")?.url()?;
        if !crate::address::allowed(&live) || live != tab.url {
            return Err("O endereço mudou. Abra o painel novamente.".into());
        }
        Ok(Self {
            tab: tab.id,
            private: tab.private,
            url: Url::parse(&live)?,
        })
    }
    fn origin(&self) -> String {
        self.url.origin().ascii_serialization()
    }
    fn permissions(&self) -> bool {
        !self.private && self.url.scheme() == "https"
    }

    fn confirm(&self, b: &Browser, question: &str) -> Result<bool> {
        // A separate MessageBox would activate a second window, locking the
        // private tab and exposing its contents outside the capture cover.
        if self.private {
            return Ok(choices(&[
                Choice::heading(&self.origin(), "Pode encerrar a sessão ou perder dados"),
                Choice::new("Cancelar", ""),
                Choice::new(question, "Apenas neste perfil privado").detail(),
            ])? == 3);
        }
        let text = HSTRING::from(format!("{}\n\n{question}", self.origin()));
        // SAFETY: live owned HWND and UTF-16 for the duration of this modal call.
        Ok(unsafe {
            MessageBoxW(
                Some(HWND(b.window.hwnd() as _)),
                &text,
                w!("VectraHorizon · Dados do site"),
                MB_ICONWARNING | MB_YESNO | MB_DEFBUTTON2,
            ) == IDYES
        })
    }

    fn request(self, b: &Browser, action: Action) -> Result<()> {
        let target = self.clone();
        execute(
            b,
            &self,
            action,
            Box::new(move |data| post(Msg::Site(Box::new(Reply { target, data })))),
        )
    }
}

#[derive(PartialEq, Eq)]
struct Cookie {
    name: String,
    domain: String,
    path: String,
    secure: bool,
    http_only: bool,
    session: bool,
}

impl Cookie {
    fn metadata(item: &ICoreWebView2Cookie) -> windows::core::Result<Self> {
        let mut s = PWSTR::null();
        let mut secure = BOOL::default();
        let mut http = BOOL::default();
        let mut session = BOOL::default();
        // SAFETY: getters write to initialized out-pointers on the owning STA.
        // Each returned CoTaskMem string is consumed once, immediately.
        unsafe {
            item.Name(&mut s)?;
            let name = take_pwstr(s);
            item.Domain(&mut s)?;
            let domain = take_pwstr(s);
            item.Path(&mut s)?;
            let path = take_pwstr(s);
            item.IsSecure(&mut secure)?;
            item.IsHttpOnly(&mut http)?;
            item.IsSession(&mut session)?;
            Ok(Self {
                name,
                domain,
                path,
                secure: secure.as_bool(),
                http_only: http.as_bool(),
                session: session.as_bool(),
            })
        }
    }
}

enum Action {
    Cookies,
    Delete(Cookie),
    DeleteHere,
    Permissions,
    Permission(usize, bool),
    Usage,
    Clear,
}

enum Data {
    Cookies(Vec<Cookie>),
    Permissions([bool; 4]),
    Usage(u64),
    Changed(&'static str),
    Failed,
}

pub(super) struct Reply {
    target: Target,
    data: Data,
}
// Never include URLs or cookie metadata in debug output.
impl std::fmt::Debug for Reply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SiteControls")
    }
}

fn query_cookies(
    list: ICoreWebView2CookieList,
    manager: &ICoreWebView2CookieManager,
    action: &Action,
) -> Result<Data> {
    let mut n = 0;
    let mut entries = Vec::new();
    // SAFETY: COM references retained through the callback. Only the exact
    // cookie returned for this URI may be deleted, never a domain wildcard.
    unsafe {
        list.Count(&mut n)?;
        if n > 2048 {
            return Err("Limite de cookies por endereço.".into());
        }
        for i in 0..n {
            let item = list.GetValueAtIndex(i)?;
            let key = Cookie::metadata(&item)?;
            if matches!(action, Action::DeleteHere) {
                manager.DeleteCookie(&item)?;
            } else if let Action::Delete(target) = action {
                if &key == target {
                    manager.DeleteCookie(&item)?;
                    return Ok(Data::Changed("Remoção do cookie solicitada"));
                }
            } else {
                entries.push(key);
            }
        }
    }
    if matches!(action, Action::Delete(_)) {
        return Err("O cookie mudou.".into());
    }
    if matches!(action, Action::DeleteHere) {
        return Ok(Data::Changed("Remoção dos cookies solicitada"));
    }
    Ok(Data::Cookies(entries))
}

fn permission_states(
    list: ICoreWebView2PermissionSettingCollectionView,
    origin: &str,
) -> Result<Data> {
    let mut states = [false; 4];
    let mut n = 0;
    // SAFETY: COM objects are local to this callback. Do not retain other origins.
    unsafe {
        list.Count(&mut n)?;
        for i in 0..n {
            let setting = list.GetValueAtIndex(i)?;
            let mut state = COREWEBVIEW2_PERMISSION_STATE_DEFAULT;
            setting.PermissionState(&mut state)?;
            if state != COREWEBVIEW2_PERMISSION_STATE_ALLOW {
                continue;
            }
            let mut kind = COREWEBVIEW2_PERMISSION_KIND::default();
            setting.PermissionKind(&mut kind)?;
            let Some(index) = ACCESS.iter().position(|(_, k)| *k == kind) else {
                continue;
            };
            let mut value = PWSTR::null();
            setting.PermissionOrigin(&mut value)?;
            let saved = take_pwstr(value);
            if Url::parse(&saved).is_ok_and(|u| u.origin().ascii_serialization() == origin) {
                states[index] = true;
            }
        }
    }
    Ok(Data::Permissions(states))
}

type Complete = Box<dyn FnOnce(Data)>;

fn execute(b: &Browser, target: &Target, action: Action, done: Complete) -> Result<()> {
    if Target::current(b)? != *target {
        return Err("O site mudou. Abra o painel novamente.".into());
    }
    let core = b
        .current()
        .view
        .as_ref()
        .ok_or("Site indisponível.")?
        .webview();
    let origin = target.origin();
    // SAFETY: register callbacks on this live STA. WebView2 copies arguments.
    // Completion sends owned data to Tao and never opens a nested menu in COM.
    unsafe {
        match action {
            Action::Cookies | Action::Delete(_) | Action::DeleteHere => {
                let manager = core.cast::<ICoreWebView2_2>()?.CookieManager()?;
                let retained = manager.clone();
                manager.GetCookies(
                    &HSTRING::from(target.url.as_str()),
                    &GetCookiesCompletedHandler::create(Box::new(move |hr, list| {
                        let result = hr
                            .ok()
                            .and(list)
                            .and_then(|v| query_cookies(v, &retained, &action).ok());
                        done(result.unwrap_or(Data::Failed));
                        Ok(())
                    })),
                )?;
            }
            Action::Permissions | Action::Permission(..) => {
                if !target.permissions() {
                    return Err("Permissões bloqueadas nesta aba.".into());
                }
                let profile = core
                    .cast::<ICoreWebView2_13>()?
                    .Profile()?
                    .cast::<ICoreWebView2Profile4>()?;
                if let Action::Permission(i, allow) = action {
                    let kind = ACCESS.get(i).ok_or("Permissão inválida.")?.1;
                    let state = if allow {
                        COREWEBVIEW2_PERMISSION_STATE_ALLOW
                    } else {
                        COREWEBVIEW2_PERMISSION_STATE_DENY
                    };
                    profile.SetPermissionState(
                        kind,
                        &HSTRING::from(origin),
                        state,
                        &SetPermissionStateCompletedHandler::create(Box::new(move |hr| {
                            done(if hr.is_ok() {
                                Data::Changed("Permissão atualizada")
                            } else {
                                Data::Failed
                            });
                            Ok(())
                        })),
                    )?;
                } else {
                    profile.GetNonDefaultPermissionSettings(
                        &GetNonDefaultPermissionSettingsCompletedHandler::create(Box::new(
                            move |hr, list| {
                                let result = hr
                                    .ok()
                                    .and(list)
                                    .and_then(|v| permission_states(v, &origin).ok());
                                done(result.unwrap_or(Data::Failed));
                                Ok(())
                            },
                        )),
                    )?;
                }
            }
            Action::Usage | Action::Clear => {
                let clear = matches!(action, Action::Clear);
                let (method, args) = if clear {
                    (
                        w!("Storage.clearDataForOrigin"),
                        serde_json::json!({"origin":origin, "storageTypes":"local_storage,indexeddb,cache_storage,service_workers"}),
                    )
                } else {
                    (
                        w!("Storage.getUsageAndQuota"),
                        serde_json::json!({"origin":origin}),
                    )
                };
                core.CallDevToolsProtocolMethod(
                    method,
                    &HSTRING::from(args.to_string()),
                    &CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |hr, s| {
                        let parsed = hr
                            .ok()
                            .and_then(|()| serde_json::from_str::<serde_json::Value>(&s).ok());
                        done(match parsed {
                            Some(v) if clear && v.as_object().is_some_and(|obj| obj.is_empty()) => {
                                Data::Changed("Limpeza de dados solicitada")
                            }
                            Some(v) if !clear => v["usage"]
                                .as_f64()
                                .filter(|n| *n >= 0.)
                                .map_or(Data::Failed, |n| Data::Usage(n as u64)),
                            _ => Data::Failed,
                        });
                        Ok(())
                    })),
                )?;
            }
        }
    }
    Ok(())
}

pub(super) fn show(b: &mut Browser) -> Result<()> {
    let target = Target::current(b)?;
    let muted = b.current().mix.silent(b.current().muted);
    let permissions = if target.permissions() {
        Choice::new(
            "O que este site pode usar",
            "Avisos, câmera, microfone e localização",
        )
        .detail()
    } else {
        Choice::heading(
            "Permissões bloqueadas",
            "Somente em sites HTTPS de abas comuns",
        )
    };
    let answer = choices(&[
        Choice::heading(
            &target.origin(),
            if target.private {
                "Aba privada · dados temporários"
            } else {
                "Você decide o que fica salvo"
            },
        ),
        permissions.divider(),
        Choice::new("Cookies", "Lembram seu login e suas preferências").detail(),
        Choice::new("Espaço usado", "Veja e apague arquivos salvos pelo site").detail(),
        Choice::new(
            if b.current().mix == crate::audio::Mix::Quiet {
                "Ouvir todas as abas"
            } else if muted {
                "Reativar som da aba"
            } else {
                "Silenciar aba"
            },
            "",
        )
        .divider(),
        Choice::new("Evitar que a aba durma", "Ctrl+Shift+P").checked(b.current().protected),
    ])?;
    match answer {
        2 => target.request(b, Action::Permissions),
        3 => target.request(b, Action::Cookies),
        4 => target.request(b, Action::Usage),
        5 if Target::current(b)? == target => b.toggle_sound(b.active),
        6 if Target::current(b)? == target => b.command(8),
        _ => Ok(()),
    }
}

fn label(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_control() && !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        .take(128)
        .collect()
}

impl Reply {
    pub(super) fn apply(self, b: &mut Browser) -> Result<()> {
        if Target::current(b).ok().as_ref() != Some(&self.target) || b.shell.state() != 0 {
            return Ok(());
        }
        let target = self.target;
        let origin = target.origin();
        match self.data {
            Data::Permissions(states) => {
                let mut rows = vec![Choice::heading(&origin, "Escolha uma opção para mudar")];
                for ((name, _), on) in ACCESS.iter().zip(states) {
                    rows.push(
                        Choice::new(name, if on { "Permitido" } else { "Bloqueado" }).checked(on),
                    );
                }
                let selected = choices(&rows)?;
                if let Some(i) = selected.checked_sub(2).filter(|&i| i < ACCESS.len()) {
                    let allow = !states[i];
                    if !allow
                        || target.confirm(
                            b,
                            &format!(
                                "Permitir {} neste site? Você pode bloquear de novo quando quiser.",
                                ACCESS[i].0.to_lowercase()
                            ),
                        )?
                    {
                        return target.request(b, Action::Permission(i, allow));
                    }
                }
            }
            Data::Cookies(entries) => {
                if entries.is_empty() {
                    choices(&[
                        Choice::heading(&origin, "Nenhum cookie neste endereço"),
                        Choice::new("Voltar ao site", ""),
                    ])?;
                    return Ok(());
                }
                let count = if entries.len() == 1 {
                    "1 cookie neste endereço".to_owned()
                } else {
                    format!("{} cookies neste endereço", entries.len())
                };
                match choices(&[
                    Choice::heading(&origin, &count),
                    Choice::new(
                        "Apagar cookies deste endereço",
                        "Você pode sair da sua conta",
                    )
                    .detail(),
                    Choice::new("Ver um por um", "Escolha quais quer remover").detail(),
                    Choice::new("Voltar ao site", "").divider(),
                ])? {
                    2 => {
                        if target.confirm(b,if target.private{"Apagar os cookies deste endereço?"}else{"Apagar os cookies deste endereço? Você pode sair da conta aqui e em outros sites que usam os mesmos cookies."})? {
                            return target.request(b,Action::DeleteHere)
                        }
                        return Ok(());
                    }
                    3 => {}
                    _ => return Ok(()),
                }
                let mut offset = 0;
                loop {
                    let page = ChoicePage::new(offset, entries.len());
                    let mut rows = vec![Choice::heading(
                        &origin,
                        &if entries.is_empty() {
                            "Nenhum cookie para este endereço".into()
                        } else {
                            format!(
                                "Cookies {}–{} de {} · valores ocultos",
                                page.range.start + 1,
                                page.range.end,
                                entries.len()
                            )
                        },
                    )];
                    for c in &entries[page.range.clone()] {
                        rows.push(Choice::new(&label(&c.name), &label(&c.domain)).detail());
                    }
                    rows.push(Choice::new("Voltar ao site", "").divider());
                    let index = match page.show(
                        &mut rows,
                        2,
                        || Choice::new("Próximos cookies", ""),
                        "Cookies anteriores",
                    )? {
                        Pick::Item(index) => index,
                        Pick::Move(start) => {
                            offset = start;
                            continue;
                        }
                        Pick::Other(_) => break,
                    };
                    let c = &entries[index];
                    let flags = format!(
                        "{}{}{}",
                        if c.session { "Temporário" } else { "Salvo" },
                        if c.http_only {
                            " · sem acesso por scripts"
                        } else {
                            ""
                        },
                        if c.secure { " · só HTTPS" } else { "" }
                    );
                    let detail = choices(&[
                        Choice::heading(&label(&c.name), &flags),
                        Choice::heading(&label(&c.domain), &label(&c.path)),
                        Choice::new("Voltar aos cookies", "").divider(),
                        Choice::new("Remover cookie", "Pode encerrar sua sessão").detail(),
                    ])?;
                    if detail == 0 {
                        break;
                    }
                    if detail == 4 {
                        let question = if target.private {
                            "Excluir o cookie selecionado?".to_owned()
                        } else {
                            format!(
                                "Apagar o cookie {} de {}?\nVocê pode sair da conta em sites relacionados.",
                                label(&c.name),
                                label(&c.domain)
                            )
                        };
                        if target.confirm(b, &question)? {
                            let cookie = entries.into_iter().nth(index).ok_or("Cookie ausente.")?;
                            return target.request(b, Action::Delete(cookie));
                        }
                        break;
                    }
                    if b.shell.locked() || b.shell.state() != 0 {
                        break;
                    }
                }
            }
            Data::Usage(bytes) => {
                let size = if bytes >= 1024 * 1024 {
                    format!("{:.1} MB", bytes as f64 / 1_000_000.).replace('.', ",")
                } else if bytes >= 1000 {
                    format!("{} KB", bytes / 1000)
                } else {
                    format!("{bytes} bytes")
                };
                let selected = choices(&[
                    Choice::heading(&origin, &format!("Cerca de {size} no computador")),
                    Choice::heading(
                        "Arquivos e preferências",
                        "Inclui conteúdo para usar sem internet",
                    ),
                    Choice::new("Apagar dados do site", "Mantém cookies e permissões")
                        .detail()
                        .divider(),
                    Choice::new("Voltar ao site", ""),
                ])?;
                let question = if target.private {
                    "Apagar dados do site?"
                } else {
                    "Apagar arquivos e preferências salvos pelo site? Conteúdo para uso sem internet pode ser perdido. Seus cookies e permissões serão mantidos."
                };
                if selected == 3 && target.confirm(b, question)? {
                    return target.request(b, Action::Clear);
                }
            }
            Data::Changed(title) => {
                if choices(&[
                    Choice::heading(title, &origin),
                    Choice::new("Voltar ao site", ""),
                    Choice::new("Recarregar página", "Pode reenviar formulários").detail(),
                ])? == 3
                    && Target::current(b)? == target
                {
                    return b.command(5);
                }
            }
            Data::Failed => {
                return Err(
                    "Não foi possível concluir. Confira se o site ainda está aberto.".into(),
                );
            }
        }
        Ok(())
    }
}

#[cfg(feature = "dev-mcp")]
pub(super) mod checks {
    use super::*;
    use std::sync::mpsc::Sender;
    #[derive(Clone, Copy)]
    pub(crate) enum Check {
        ListCookies,
        Remove,
        DeleteHere,
        Remaining,
        Usage,
        Clear,
        Read(bool),
        Set(bool),
        Private,
    }
    pub(crate) fn run(b: &Browser, test: Check, tx: Sender<bool>) -> Result<()> {
        let t = Target::current(b)?;
        let op = match test {
            Check::ListCookies | Check::Remaining => Action::Cookies,
            Check::DeleteHere => Action::DeleteHere,
            Check::Remove => Action::Delete(Cookie {
                name: "vh_test".into(),
                domain: "fixture.invalid".into(),
                path: "/".into(),
                secure: true,
                http_only: false,
                session: true,
            }),
            Check::Usage => Action::Usage,
            Check::Clear => Action::Clear,
            Check::Read(_) => Action::Permissions,
            Check::Set(value) => Action::Permission(0, value),
            Check::Private => {
                let rejected = t.private
                    && execute(b, &t, Action::Permission(0, true), Box::new(|_| {})).is_err();
                let _ = tx.send(rejected);
                return Ok(());
            }
        };
        execute(
            b,
            &t,
            op,
            Box::new(move |data| {
                let result = match (test, data) {
                    (Check::ListCookies, Data::Cookies(cs)) => {
                        cs.iter().any(|c| c.name == "vh_keep")
                            && cs.iter().any(|c| {
                                c.name == "vh_test"
                                    && c.secure
                                    && c.session
                                    && c.domain == "fixture.invalid"
                            })
                    }
                    (Check::Remaining, Data::Cookies(cs)) => {
                        cs.iter().any(|c| c.name == "vh_keep")
                            && !cs.iter().any(|c| c.name == "vh_test")
                    }
                    (Check::Read(on), Data::Permissions(values)) => {
                        values == [on, false, false, false]
                    }
                    (Check::Usage, Data::Usage(_))
                    | (
                        Check::Set(_) | Check::Clear | Check::Remove | Check::DeleteHere,
                        Data::Changed(_),
                    ) => true,
                    _ => false,
                };
                let _ = tx.send(result);
            }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn permission_scope_is_exact_and_private_denies() {
        let mut t = Target {
            tab: 4,
            private: false,
            url: Url::parse("https://example.org:4443/a?q=b#fragment").unwrap(),
        };
        assert_eq!(t.origin(), "https://example.org:4443");
        assert!(t.permissions());
        t.private = true;
        assert!(!t.permissions());
        t.private = false;
        t.url = Url::parse("http://example.org").unwrap();
        assert!(!t.permissions());
    }
    #[test]
    fn site_supplied_labels_are_bounded_and_single_line() {
        assert_eq!(label("a\t\u{202e}b\n"), "ab");
        assert_eq!(label(&"x".repeat(300)).len(), 128);
    }
}
