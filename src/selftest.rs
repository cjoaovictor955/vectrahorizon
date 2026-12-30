//! Development-only checks with disposable profiles and no stdio server.
//! --self-test stays offline. --dns-test and --youtube-test opt into live traffic.
mod stream;
mod youtube_live;

use crate::{Browser, Msg, Result, Sleep, mcp, shields::PrivateLevel, web};
use std::{
    fs,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use tao::event_loop::EventLoopProxy;
use webview2_com::{
    Microsoft::Web::WebView2::Win32::{
        ICoreWebView2_3, ICoreWebView2_8, ICoreWebView2_13, ICoreWebView2WebResourceRequest,
    },
    WebResourceRequestedEventHandler, take_pwstr,
};
use windows::{
    Win32::UI::Shell::SHCreateMemStream,
    core::{BOOL, GUID, HSTRING, Interface, PWSTR, w},
};
use wry::{WebView, WebViewExtWindows};

#[derive(Clone, Copy)]
enum Scenario {
    All,
    Play,
    Youtube,
    Vpn,
    Tor,
    Dns,
    Retention,
    NativeRest { downloads: bool },
}

pub struct Run {
    pub root: PathBuf,
    scenario: Scenario,
    success: Arc<AtomicBool>,
}
fn unique() -> Result<String> {
    Ok(format!("vh-selftest-{:032x}", GUID::new()?.to_u128()))
}
impl Run {
    pub fn online(&self) -> bool {
        matches!(
            self.scenario,
            Scenario::Youtube | Scenario::Vpn | Scenario::Tor
        )
    }
    pub fn from_args() -> Result<Option<Self>> {
        let scenario = match std::env::args_os()
            .nth(1)
            .as_deref()
            .and_then(std::ffi::OsStr::to_str)
        {
            Some("--self-test") => Scenario::All,
            Some("--play-test") => Scenario::Play,
            Some("--youtube-test") => Scenario::Youtube,
            Some("--vpn-test") => Scenario::Vpn,
            Some("--tor-test") => Scenario::Tor,
            Some("--dns-test") => Scenario::Dns,
            Some("--retention-test") => Scenario::Retention,
            Some("--native-rest-test") => Scenario::NativeRest {
                downloads: std::env::args_os()
                    .nth(2)
                    .is_some_and(|a| a == "--downloads"),
            },
            _ => return Ok(None),
        };
        let root = std::env::temp_dir().join(unique()?);
        fs::create_dir(&root)?;
        Ok(Some(Self {
            root,
            scenario,
            success: Arc::default(),
        }))
    }
    pub fn start(&self, proxy: EventLoopProxy<Msg>) -> Result<()> {
        let screen = mcp::display(false);
        ensure(screen >= 0, "monitor de teste")?;
        println!(
            "Janela de teste {}",
            if screen == 1 {
                "no monitor secundário"
            } else {
                "oculta"
            }
        );
        let ok = self.success.clone();
        let root = self.root.clone();
        let scenario = self.scenario;
        thread::Builder::new()
            .name("test-webview".into())
            .spawn(move || {
                let driver = Driver(proxy);
                match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match scenario {
                    Scenario::Dns => driver.dns(),
                    Scenario::Youtube => driver.live_youtube(screen == 1),
                    Scenario::Vpn => driver.live_vpn(screen == 1),
                    Scenario::Tor => driver.live_tor(screen == 1),
                    Scenario::Retention => driver.retention(),
                    Scenario::NativeRest { downloads } => driver.native_rest(downloads),
                    Scenario::All => driver.scenario(root, screen == 1),
                    Scenario::Play => driver.play(screen == 1, root),
                })) {
                    Ok(Ok(())) => ok.store(true, Ordering::Release),
                    Ok(Err(err)) => eprintln!("Autoteste interrompido: {err}"),
                    Err(_) => eprintln!("Autoteste interrompido pelo executor."),
                }
                let _ = driver.0.send_event(Msg::Shutdown);
            })?;
        Ok(())
    }
    pub fn finish(&self, clean: bool) -> ! {
        let dir = self.root.join("DevPrivateSessions");
        let empty = !dir.exists() || fs::read_dir(&dir).is_ok_and(|mut r| r.next().is_none());
        let profile = self.root.join("DevelopmentProfile");
        let deadline = Instant::now() + Duration::from_secs(5);
        // Only the newly-created test profile is recursive. Private UDFs must
        // already have been removed by the actual browser cleanup path.
        while profile.exists() && Instant::now() < deadline {
            if fs::remove_dir_all(&profile).is_ok() {
                break;
            }
            thread::sleep(Duration::from_millis(80));
        }
        if empty && dir.exists() {
            let _ = fs::remove_dir(dir);
        }
        let profile_gone = profile.try_exists().is_ok_and(|exists| !exists);
        let done = fs::remove_dir(&self.root).is_ok();
        let passed = self.success.load(Ordering::Acquire) && clean && empty && profile_gone && done;
        println!(
            "Limpeza concluída = {clean}, pasta privada vazia = {empty}, perfil comum removido = {profile_gone}, raiz de teste removida = {done}"
        );
        std::process::exit(i32::from(!passed))
    }
}

type Work = Box<dyn FnOnce(&mut Browser) + Send>;
pub struct Step(Work);
impl std::fmt::Debug for Step {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TestStep")
    }
}
impl Step {
    pub fn apply(self, b: &mut Browser) {
        self.0(b)
    }
}
struct Driver(EventLoopProxy<Msg>);
fn ensure(ok: bool, reason: &'static str) -> Result<()> {
    if ok { Ok(()) } else { Err(reason.into()) }
}
impl Driver {
    fn ui<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Browser) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (tx, rx) = mpsc::channel();
        self.0
            .send_event(Msg::Check(Step(Box::new(move |b| {
                let _ = tx.send(f(b).map_err(|e| e.to_string()));
            }))))
            .map_err(|_| "janela fechada")?;
        Ok(rx.recv_timeout(Duration::from_secs(25))??)
    }
    fn until(
        &self,
        why: &'static str,
        f: impl Fn(&Browser) -> bool + Copy + Send + 'static,
    ) -> Result<()> {
        self.until_for(why, Duration::from_secs(15), f)
    }
    fn until_for(
        &self,
        why: &'static str,
        timeout: Duration,
        f: impl Fn(&Browser) -> bool + Copy + Send + 'static,
    ) -> Result<()> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if self.ui(move |b| Ok(f(b)))? {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(65));
        }
        Err(why.into())
    }
    fn command(&self, code: i32) -> Result<()> {
        self.ui(move |b| b.command(code))
    }
    fn script_result(&self, script: &'static str) -> Result<String> {
        let (tx, rx) = mpsc::channel();
        self.ui(move |b| {
            b.current()
                .view
                .as_ref()
                .ok_or("WebView ausente")?
                .evaluate_script_with_callback(script, move |s| {
                    let _ = tx.send(s);
                })?;
            Ok(())
        })?;
        Ok(rx.recv_timeout(Duration::from_secs(3))?)
    }
    fn evaluate(&self, script: &'static str) -> Result<bool> {
        Ok(self.script_result(script)? == "true")
    }
    fn eval(&self, script: &'static str) -> Result<()> {
        ensure(
            self.evaluate(script)?,
            "condição da página de teste não satisfeita",
        )
    }
    fn navigate(&self, path: &'static str) -> Result<()> {
        self.ui(move |b| b.navigate(path))?;
        self.until("carregamento da página", |b| {
            !b.current().loading && !b.current().awaiting_rules
        })?;
        self.eval("document.readyState==='complete' && document.title==='Fixture' && window.control===true")?;
        self.ui(Self::check_viewport)
    }
    fn check_viewport(b: &mut Browser) -> Result<()> {
        let actual = b
            .current()
            .view
            .as_ref()
            .ok_or("Página ausente")?
            .bounds()?;
        ensure(
            actual == b.shell.viewport(&b.window) && b.current().bounds == Some(actual),
            "área do WebView fora dos limites da barra",
        )
    }
    fn dns(&self) -> Result<()> {
        crate::dns::probe()?;
        self.command(40)?;
        self.command(42)?;
        self.until("leitura do DNS IPv4", |b| b.dns.adapter_ready())?;
        self.ui(|b| {
            let before = b.dns_display();
            ensure(before.windows && before.enabled, "escopo do Windows")?;
            let next = if before.selected == 1 { 3 } else { 1 };
            b.command(43 + next)?;
            let plan = b.dns_display();
            ensure(
                plan.confirmation == next && plan.selected == before.selected,
                "prévia da alteração do DNS",
            )?;
            mcp::check_native_frame()?;
            b.command(48)?;
            ensure(b.dns_display().confirmation < 0, "cancelamento do DNS")?;
            b.command(43 + next)?;
            b.command(41)?;
            let local = b.dns_display();
            ensure(
                !local.windows && local.confirmation < 0 && local.selected == 0,
                "saída da prévia do Windows",
            )?;
            b.command(11)
        })?;
        println!("Prévia do Windows cancelada e descartada, sem aplicar a configuração.");
        Ok(())
    }

    fn site_check(
        &self,
        test: crate::site_controls::checks::Check,
        why: &'static str,
    ) -> Result<()> {
        let (tx, rx) = mpsc::channel();
        self.ui(move |b| crate::site_controls::checks::run(b, test, tx))?;
        ensure(rx.recv_timeout(Duration::from_secs(5))?, why)
    }
    fn site_controls(&self) -> Result<()> {
        use crate::site_controls::checks::Check;
        self.eval("document.cookie='vh_test=one; Path=/; Secure'; document.cookie='vh_keep=two; Path=/; Secure'; localStorage.vhSite='test';localStorage.vhSite==='test'")?;
        self.site_check(Check::ListCookies, "metadados do cookie")?;
        self.site_check(Check::Remove, "remoção individual")?;
        let deadline = Instant::now() + Duration::from_secs(3);
        while self.evaluate("document.cookie.includes('vh_test=')")? {
            ensure(
                Instant::now() < deadline,
                "cookie selecionado não foi removido",
            )?;
            thread::sleep(Duration::from_millis(40));
        }
        ensure(
            self.evaluate("document.cookie.includes('vh_keep=two')")?,
            "cookie vizinho ausente no documento",
        )?;
        for (test, why) in [
            (Check::Remaining, "cookie vizinho"),
            (Check::Usage, "cota da origem"),
            (Check::Clear, "limpeza da origem"),
        ] {
            self.site_check(test, why)?;
        }
        ensure(self.evaluate("!localStorage.vhSite && document.cookie.includes('vh_keep=two') && !document.cookie.includes('vh_test=')")?,"limpar armazenamento sem apagar cookies")?;
        self.site_check(Check::DeleteHere, "apagar cookies deste endereço")?;
        let limit = Instant::now() + Duration::from_secs(3);
        while self.evaluate("document.cookie.includes('vh_keep=')")? {
            ensure(Instant::now() < limit, "cookie não removido")?;
            thread::sleep(Duration::from_millis(30));
        }
        ensure(
            self.ui(|b| crate::favorites::verify(b))?,
            "favoritos locais",
        )?;
        self.site_check(Check::Read(false), "bloqueio padrão")?;
        self.site_check(Check::Set(true), "autorizar notificação")?;
        self.site_check(Check::Read(true), "persistência de notificação no perfil")?;
        self.navigate("https://fixture.invalid/public")?;
        ensure(
            self.evaluate("Notification.permission==='granted'")?,
            "permissão efetiva de notificação",
        )?;
        self.site_check(Check::Set(false), "revogar notificação")?;
        self.site_check(Check::Read(false), "permissão revogada no perfil")?;
        self.navigate("https://fixture.invalid/public")?;
        ensure(
            self.evaluate("Notification.permission==='denied'")?,
            "bloqueio efetivo de notificação",
        )?;
        println!(
            "Cookies, exclusão individual, cota, limpeza e permissão de notificações confirmados."
        );
        Ok(())
    }
    fn play(&self, visible: bool, root: PathBuf) -> Result<()> {
        if visible {
            // Open directly from the home page, then exercise the Settings route too.
            self.command(103)?;
            self.ui(|b| ensure(b.shell.test_style(), "personalização na página inicial"))?;
            self.command(61)?;
            self.command(103)?;
            self.ui(|b| {
                ensure(
                    b.shell.test_style(),
                    "personalização, arraste e cancelamento",
                )
            })?;
            println!(
                "Editor flutuante, cores, largura, relógio, arraste e cancelamento confirmados."
            );
        }
        self.ui(|b| {
            b.queue_tab("https://fixture.invalid/later", false)?;
            crate::work::verify(b)?;
            b.close(1)
        })?;
        println!("Fixação, favorito de fundo e espaço em espera sem duplicação confirmados.");
        self.navigate("https://fixture.invalid/resume")?;
        self.eval("window.draft = 42; document.querySelector('textarea').value='texto'; true")?;
        self.command(1)?;
        self.navigate("https://example.org/blog/current")?;
        self.eval("window.sound = document.body.appendChild(new Audio()); sound.volume=0.8; true")?;
        self.ui(|b| b.set_volume(1, 50))?;
        self.eval("sound.volume === 0.4")?;
        self.ui(|b| b.set_volume(1, 100))?;
        self.eval("sound.volume === 0.8")?;
        self.ui(|b| {
            b.set_volume(1, 25)?;
            b.tab_action(0, 98)?;
            ensure(b.tabs.len() == 2 && b.peer() == Some(1), "par de páginas")?;
            let full = b.shell.viewport(&b.window).size.to_physical::<u32>(1.);
            for t in &b.tabs {
                let bounds = t.view.as_ref().ok_or("painel sem site")?.bounds()?;
                let size = bounds.size.to_physical::<u32>(1.);
                ensure(
                    t.visible
                        && !t.can_sleep(false)
                        && Some(bounds) == t.bounds
                        && size.height == full.height
                        && size.width.abs_diff(full.width / 2) <= 1,
                    "tamanho dos painéis",
                )?;
            }
            b.message(Msg::PaneFocused(b.tabs[1].id))?;
            ensure(
                b.active == 1 && b.shell.input().as_deref() == Some(b.current().url.as_str()),
                "foco e endereço do painel",
            )?;
            b.adjust_panes(1, 1)?;
            b.adjust_panes(1, 0)?;
            let enlarged = b
                .current()
                .view
                .as_ref()
                .ok_or("painel ausente")?
                .bounds()?;
            ensure(
                enlarged.size.to_physical::<u32>(1.).width > full.width / 2
                    && enlarged.position.to_physical::<i32>(1.).x > 0,
                "painel ampliado após troca de lados",
            )?;
            Ok(())
        })?;
        self.verify_snapshot(root)?;
        self.ui(|b| {
            b.adjust_panes(1, 2)?;
            b.tab_action(1, 98)?;
            ensure(!b.tabs[0].visible && b.peer().is_none(), "saída da divisão")?;
            Self::check_viewport(b)
        })?;
        self.navigate("https://fixture.invalid/play")?;
        self.ui(|b| {
            ensure(
                b.current().volume == 100 && b.current().volume_origin.is_none(),
                "volume mudou de origem",
            )
        })?;
        println!("Volume por origem, dois controladores, foco e saída da divisão confirmados.");
        self.command(1)?;
        self.ui(|b| b.navigate("https://example.org/blog/static"))?;
        self.until("documento estático", |b| {
            !b.current().loading && b.current().title.as_ref() == "Static"
        })?;
        self.command(1000)?;
        self.ui(|b| b.play_here(0, true))?;
        self.eval("window.draft === 42 && document.querySelector('textarea').value==='texto' && document.documentElement.lastElementChild.textContent.includes('FPS')")?;
        self.until("repouso no jogo", |b| {
            b.current().game && b.current().visible && b.tabs[1..].iter().all(|t| t.sleep.asleep())
        })?;
        self.until("liberação estática durante o jogo na aba", |b| {
            b.current().game && b.tabs[2].parked.is_some() && b.tabs[1].sleep.asleep()
        })?;
        if visible && self.ui(|b| Ok(b.shell.state() == 1))? {
            self.until("jogo sem foco com meta reduzida", |b| {
                b.current().game && b.current().standby.reduced()
            })?;
            self.ui(|b| {
                let view = b.current().view.as_ref().ok_or("jogo ausente")?;
                ensure(
                    web::low_memory_target(view)? && !is_suspended(view)?,
                    "jogo sem foco precisa continuar ativo",
                )?;
                b.command(8)
            })?;
            self.until("jogo protegido com meta normal", |b| {
                b.current().game && !b.current().standby.reduced()
            })?;
            self.command(8)?;
        }
        self.eval("window.draft===42 && document.querySelector('textarea').value==='texto'")?;
        self.command(1001)?;
        self.command(1000)?;
        self.ui(|b| {
            ensure(
                !b.current().game && !b.current().frame_meter,
                "saída automática do foco",
            )
        })?;
        self.eval("!document.documentElement.lastElementChild.textContent.includes('FPS')")?;
        println!("Foco de jogo, duas suspensões e retirada do medidor confirmados.");
        if visible {
            self.command(1)?;
            self.ui(|b| b.navigate("https://example.org/blog/static-two"))?;
            self.until("segundo documento estático", |b| {
                !b.current().loading && b.current().title.as_ref() == "Static"
            })?;
            self.command(1000)?;
            self.ui(|b| b.play_outside())?;
            self.until("suspensão da aba atual minimizada", |b| {
                b.external_play() && b.current().sleep.asleep()
            })?;
            self.until("liberação estática no modo de jogo externo", |b| {
                b.tabs[3].parked.is_some() && b.tabs[2].parked.is_some() && b.tabs[1].sleep.asleep()
            })?;
            self.ui(|b| {
                b.window.set_minimized(false);
                b.window_changed()
            })?;
            self.until("retorno do jogo externo", |b| {
                !b.external_game && b.current().visible && b.current().sleep == Sleep::Awake
            })?;
            self.ui(|b| {
                let view = b.current().view.as_ref().ok_or("Aba ausente após o jogo")?;
                ensure(
                    !is_suspended(view)? && !web::low_memory_target(view)?,
                    "WebView2 não voltou ao orçamento normal",
                )
            })?;
            self.eval("window.draft===42 && document.querySelector('textarea').value==='texto'")?;
            println!(
                "Jogo externo com liberação estática e retorno sem perder o rascunho confirmado."
            );
            self.command(1)?;
            self.ui(|b| {
                while b.tabs.len() > 1 {
                    b.close(0)?;
                }
                b.navigate("https://example.org/blog/static")
            })?;
            self.until("último site", |b| {
                b.filters.ready() && !b.current().loading && b.current().title.as_ref() == "Static"
            })?;
            self.command(1)?;
            self.ui(|b| b.play_outside())?;
            self.until("repouso dos filtros atrás de Nova aba", |b| {
                b.external_play() && b.tabs[0].parked.is_some() && !b.filters.ready()
            })?;
            self.ui(|b| {
                b.window.set_minimized(false);
                b.window_changed()
            })?;
            self.until("janela restaurada", |b| !b.external_game)?;
            self.command(1000)?;
            self.until("retorno do site com filtros", |b| {
                b.filters.ready()
                    && b.current().visible
                    && !b.current().loading
                    && b.current().title.as_ref() == "Static"
            })?;
            println!("Filtros liberados e reativados após o último site.");
        }
        Ok(())
    }
    fn scenario(&self, root: PathBuf, visible: bool) -> Result<()> {
        let session = root.join("restore-test");
        self.ui(move |b| {
            b.restore_session(&session)?;
            b.queue_tab("https://fixture.invalid/later", false)?;
            b.save_session(false);
            b.close(1)?;
            b.restore_session(&session)?;
            ensure(
                b.tabs.len() == 2 && b.tabs[1].queued.is_some() && b.tabs[1].view.is_none(),
                "restauração sob demanda",
            )?;
            let blocked = url::Url::parse("https://www.google.com/gen_204")?;
            b.tabs[1].queued = Some(blocked.clone());
            b.tabs[1].restore_full = true;
            ensure(
                b.select(1).is_err()
                    && b.current().queued.as_ref() == Some(&blocked)
                    && b.current().restore_full
                    && b.current().view.is_none(),
                "falha antes de criar o motor perdeu o endereço em espera",
            )?;
            b.select(0)?;
            b.close(1)?;
            b.save_session(true);
            let snapshot = session.join("tabs-v1.bin");
            fs::write(&snapshot, b"corrupt")?;
            ensure(
                b.restore_session(&session).is_err(),
                "sessão ilegível aceita",
            )?;
            b.save_session(false);
            ensure(
                fs::read(&snapshot)? == b"corrupt",
                "sessão ilegível apagada",
            )?;
            fs::remove_file(snapshot)?;
            b.restore_session(&session)?;
            b.closed.clear();
            b.session_dir = None;
            fs::remove_dir(session)?;
            Ok(())
        })?;
        self.ui(|b| {
            ensure(
                matches!(b.mode, crate::policy::Mode::Economy),
                "Economia de fábrica",
            )
        })?;
        self.ui(|b| {
            ensure(
                b.shell.test_edit(),
                "AltGr e rascunho após perder foco na barra comum",
            )
        })?;
        if visible {
            self.ui(|b| b.shell.test_panels())?;
            println!("Filtro de Trabalho e paginação de Downloads com foco estável confirmados.");
            self.ui(|b| ensure(b.shell.test_paint(), "pintura localizada da nova aba"))?;
            self.ui(|b| ensure(b.shell.test_motion(), "animação nativa sob demanda"))?;
            self.ui(|b| {
                ensure(b.shell.test_home_switch(true), "destaque do atalho")?;
                ensure(b.shell.test_close_hover(true), "posição do X")?;
                b.add()?;
                ensure(
                    b.shell.test_home_switch(false),
                    "destaque residual ao alternar novas abas",
                )?;
                b.close(1)?;
                ensure(
                    b.shell.test_close_hover(false),
                    "destaque do X com mouse parado",
                )
            })?;
            self.ui(|b| {
                ensure(b.shell.test_strip(0), "início da animação")?;
                for _ in 0..2 {
                    b.add()?;
                    ensure(b.shell.test_strip(1), "abertura animada")?;
                }
                ensure(
                    b.shell.test_drag(),
                    "arraste, encaixe, agrupamento e registro OLE",
                )?;
                b.select(1)?;
                ensure(b.shell.test_strip(2), "deslocamento do indicador")?;
                b.close(1)?;
                ensure(b.shell.test_strip(3), "fechamento da aba do meio")?;
                b.close(1)?;
                ensure(b.shell.test_strip(4), "fechamento da última posição")
            })?;
        }
        self.ui(|b| {
            ensure(
                !b.exit && b.tabs.len() == 1,
                "atalho repetido fechou a janela",
            )?;
            ensure(
                b.navigate("https://www.google-analytics.com/collect")
                    .is_err()
                    && b.queue_tab("doubleclick.net/track", false).is_err()
                    && b.dns.provider.is_none()
                    && b.current().view.is_none()
                    && b.current().home(),
                "um rastreador abriu perfil, aba ou DNS",
            )?;
            ensure(
                b.queue_tab("https://user:pwd@fixture.invalid/", false)
                    .is_err()
                    && b.queue_tab("javascript:alert(1)", false).is_err()
                    && b.tabs.len() == 1,
                "destino de espera inseguro",
            )?;
            b.queue_tab("fixture.invalid/later", true)?;
            let t = &b.tabs[1];
            ensure(
                b.active == 0
                    && t.queued
                        .as_ref()
                        .is_some_and(|u| u.as_str() == "https://fixture.invalid/later")
                    && t.view.is_none()
                    && !t.loading
                    && !t.uses_filters()
                    && !b.filters.ready()
                    && b.shell.tab_matches(1, t),
                "criação de aba em espera",
            )?;
            b.queue_tab("example.org/outro", false)?;
            b.tabs[2].title = "Janela · edição 🗻".into();
            b.render(false, false)?;
            ensure(b.shell.tab_matches(2, &b.tabs[2]), "título UTF-16")?;
            b.close(1)?;
            ensure(
                b.shell.tab_matches(1, &b.tabs[1]),
                "índice após remover aba intermediária",
            )?;
            b.tabs[1].title = "".into();
            b.render(false, false)?;
            ensure(b.shell.tab_matches(1, &b.tabs[1]), "título apagado")?;
            b.close(1)
        })?;
        ensure(
            !root.join("DevelopmentProfile").exists(),
            "perfil criado só para guardar um link",
        )?;
        self.command(51)?;
        self.until("filtros locais", |b| b.filters.ready())?;
        self.ui(|b| {
            let expiry = b.preparation_until;
            b.command(51)?;
            ensure(
                expiry.is_some()
                    && b.preparation_until == expiry
                    && !b.auto_update()
                    && b.tabs.iter().all(|t| !t.uses_filters())
                    && b.current().view.is_none(),
                "a preparação criou uma página ou estendeu o prazo",
            )?;
            b.preparation_until = Some(Instant::now());
            b.timers()?;
            ensure(
                !b.filters.ready() && b.preparation_until.is_none(),
                "filtros ociosos não liberados",
            )
        })?;
        self.command(51)?;
        self.until("recompilação local", |b| b.filters.ready())?;
        // First view in the process is private. No preexisting normal context
        // may be needed to create it.
        self.command(22)?;
        self.ui(|b| {
            ensure(b.shell.test_edit(), "AltGr na barra privada")?;
            b.command(51)?;
            ensure(
                !b.filters.ready() && b.preparation_until.is_none(),
                "pré-carga na aba privada",
            )?;
            ensure(mcp::test_private_lock(b), "captura privada")?;
            // Still a blank test page. A request arriving before a safe
            // common frame must not lift the native capture exclusion.
            ensure(
                b.shell.exclude_capture(false).is_err(),
                "captura liberada com aba privada aberta",
            )?;
            ensure(
                b.reading_choice().is_none() && b.command(54).is_err(),
                "preferência de leitura em aba privada",
            )?;
            b.command(40)?;
            b.command(42)?;
            ensure(
                !b.dns_display().windows,
                "painel de DNS do Windows na aba privada",
            )?;
            b.command(11)?;
            let before = b.current().id;
            let count = b.tabs.len();
            b.command(38)?;
            b.command(39)?;
            b.command(50)?;
            ensure(
                b.new_reader().is_err()
                    && b.queue_tab("fixture.invalid", false).is_err()
                    && b.current().id == before
                    && b.tabs.len() == count
                    && b.current().reader.is_none(),
                "alternância da aba privada para o leitor",
            )?;
            ensure(
                b.navigate("http://fixture.invalid/").is_err(),
                "HTTP privado",
            )
        })?;
        // Cancel before the UI loop can deliver the worker's Filters message.
        self.ui(|b| {
            ensure(
                b.current().private && b.tabs.len() == 2,
                "atalho fechou a aba privada",
            )?;
            b.navigate("https://fixture.invalid/cancel")?;
            ensure(
                b.current().awaiting_rules,
                "espera pelas regras antes da interrupção",
            )?;
            b.command(12)?;
            let t = b.current();
            ensure(
                !t.awaiting_rules
                    && !t.loading
                    && t.home()
                    && t.view.is_none()
                    && t.title.as_ref() == "Aba privada",
                "navegação cancelada permaneceu na fila",
            )?;
            b.select(0)
        })?;
        self.until("liberação das regras após cancelar", |b| {
            !b.filters.loading()
        })?;
        self.ui(|b| {
            ensure(
                b.tabs[1].home() && b.tabs[1].view.is_none() && !b.filters.ready(),
                "as regras retomaram uma página cancelada",
            )?;
            b.select(1)
        })?;
        println!(
            "AltGr e repetição na barra comum e privada, cancelamento antes dos filtros confirmados."
        );
        self.navigate("https://fixture.invalid/one")?;
        self.ui(|b| ensure(b.command(56).is_err(), "atalho privado"))?;
        self.ui(|b| {
            for mode in [web::LinkMode::Read, web::LinkMode::Later] {
                let tab = b.current();
                b.link_menu(tab.id, &tab.url.clone(), "https://example.org/", mode)?;
            }
            ensure(
                b.tabs.len() == 2
                    && b.current().title.as_ref() == "Aba privada"
                    && b.current().page.blocked() >= 1,
                "título ou bloqueio privado",
            )
        })?;
        self.eval(
            "!window.cross && window.signals===true && navigator.globalPrivacyControl===true && !window.RTCPeerConnection",
        )?;
        self.eval("!localStorage.length && !document.cookie")?;
        self.late_filter()?;
        self.eval("localStorage.setItem('id','one');document.cookie='id=one; Path=/; Secure';document.cookie==='id=one'")?;
        self.navigate("https://fixture.invalid/reload")?;
        self.eval("localStorage.id==='one' && document.cookie==='id=one'")?;
        self.site_check(
            crate::site_controls::checks::Check::Private,
            "permissões em aba privada",
        )?;
        self.command(1)?;
        self.navigate("https://fixture.invalid/two")?;
        self.eval("!localStorage.length && !document.cookie && !window.cross")?;
        self.private_compatibility()?;
        self.ui(|b| {
            for (index, expected) in [(1, true), (2, false)] {
                let view = b.tabs[index].view.as_ref().ok_or("WebView privada")?;
                let mut muted = BOOL::default();
                // SAFETY: WebViews stay on the UI thread, with a valid BOOL output.
                unsafe {
                    view.webview()
                        .cast::<ICoreWebView2_8>()?
                        .IsMuted(&mut muted)?
                }
                ensure(muted.as_bool() == expected, "estado do áudio privado")?;
            }
            // A failed activation may have changed the active tab before
            // the window received the address. The next Activity sync has
            // update_url=false and must not leave the previous origin visible.
            let previous = b.active;
            ensure(
                !b.current().url.is_empty()
                    && b.shell.input().as_deref() == Some(b.current().url.as_str()),
                "origem da página de teste privada",
            )?;
            b.active = 0;
            b.shell.sync(b, false)?;
            let address = b.shell.input();
            b.active = previous;
            b.shell.sync(b, true)?;
            ensure(
                address.as_deref() == Some(b.tabs[0].url.as_str()),
                "endereço privado residual após uma ativação incompleta",
            )?;
            Ok(())
        })?;
        self.command(1000)?;
        self.ui(|b| {
            ensure(
                b.shell.exclude_capture(false).is_err(),
                "captura liberada com uma privada em segundo plano",
            )
        })?;
        ensure(
            !root.join("DevelopmentProfile").exists(),
            "perfil comum criado durante uso privado",
        )?;
        self.visual_modes()?;
        self.navigate("https://fixture.invalid/public")?;
        self.site_controls()?;
        self.extras(root.clone())?;
        self.vpn_isolation()?;
        if visible {
            self.ui(|b| ensure(b.shell.test_shield(), "clique no escudo"))?;
            self.until("abrir AdBlock pelo escudo", |b| {
                b.panel == crate::Panel::Protection && b.shell.test_overlay(true)
            })?;
            self.command(11)?;
            self.ui(|b| ensure(b.shell.test_overlay(false), "liberar superfície do painel"))?;
            println!("AdBlock aberto pelo escudo na barra nativa.");
        }
        self.ui(|b| {
            web::set_zoom(b.current(), 1.25)?;
            ensure(
                b.current().page.navigation.zoom_percent() == 125,
                "zoom de 125%",
            )?;
            b.command(65)?;
            ensure(
                b.current().page.navigation.zoom_percent() == 100,
                "restaurar zoom",
            )
        })?;
        println!("Zoom de 125% e retorno a 100% confirmados.");
        if visible {
            self.eval(
                r#"(() => {
                const c = document.createElement('canvas');
                c.width = c.height = 32;
                const ctx = c.getContext('2d');
                const v = document.createElement('video');
                v.muted = true;
                v.srcObject = c.captureStream(15);
                document.body.append(v);
                const timer = setInterval(() => ctx.fillRect(0,0,32,32),70);
                window.vhVideo = { v, timer };
                v.play();
                return true;
            })()"#,
            )?;
            let deadline = Instant::now() + Duration::from_secs(6);
            while !self.evaluate("window.vhVideo.v.currentTime > 0 && !window.vhVideo.v.paused")? {
                ensure(Instant::now() < deadline, "iniciar vídeo sintético")?;
                thread::sleep(Duration::from_millis(80));
            }
            self.eval("window.vhBeforeMove = window.vhVideo.v.currentTime; true")?;
            self.ui(|b| {
                let original = b.current().id;
                b.command(70)?;
                ensure(
                    b.active == 1 && b.current().id == original && b.current().visible,
                    "mover vídeo ativo",
                )?;
                b.command(69)?;
                ensure(
                    b.active == 0 && b.current().id == original && b.current().visible,
                    "retornar vídeo ativo",
                )
            })?;
            let deadline = Instant::now() + Duration::from_secs(4);
            while !self.evaluate("!!window.vhVideo && window.vhVideo.v.currentTime > window.vhBeforeMove && !window.vhVideo.v.paused")? {
                ensure(Instant::now()<deadline,"vídeo interrompido ao mover aba")?;
                thread::sleep(Duration::from_millis(80));
            }
            self.eval("clearInterval(vhVideo.timer); vhVideo.v.srcObject.getTracks().forEach(t => t.stop()); vhVideo.v.remove(); true")?;
            println!("Vídeo local preservado ao mover a aba ativa.");
        }
        self.ui(|b| {
            b.queue_tab("https://fixture.invalid/later", false)?;
            let at = b.tabs.len() - 1;
            let original_id = b.tabs[at].id;
            b.queue_tab("https://fixture.invalid/still-queued", false)?;
            let neighbour = b.tabs[at + 1].id;
            b.close(at)?;
            b.command(67)?;
            ensure(
                b.active == at
                    && b.current().id != original_id
                    && b.tabs.get(at + 1).is_some_and(|t| {
                        t.id == neighbour && t.queued.is_some() && t.view.is_none()
                    }),
                "Ctrl+Shift+T deve preservar posição e a aba vizinha em espera",
            )?;
            b.close(at + 1)
        })?;
        self.until("reabrir aba fechada", |b| {
            b.current().url == "https://fixture.invalid/later" && !b.current().loading
        })?;
        self.ui(|b| b.tab_action(b.active, 94))?;
        self.until("duplicar endereço em aba vizinha", |b| {
            b.active == 4
                && b.tabs.len() == 5
                && !b.current().loading
                && b.current().url == b.tabs[3].url
                && b.current().id != b.tabs[3].id
        })?;
        self.ui(|b| {
            let check = |b: &Browser, states: &[bool]| -> Result<()> {
                ensure(b.tabs.len() == states.len(), "quantidade de abas de áudio")?;
                for (t, expected) in b.tabs.iter().zip(states) {
                    let view = t.view.as_ref().ok_or("controlador de áudio ausente")?;
                    let mut muted = BOOL::default();
                    // SAFETY: read the real mixer on its owner thread.
                    unsafe {
                        view.webview()
                            .cast::<ICoreWebView2_8>()?
                            .IsMuted(&mut muted)?;
                    }
                    ensure(muted.as_bool() == *expected, "silenciamento por aba")?;
                }
                Ok(())
            };
            b.tab_action(0, 92)?;
            b.tab_action(3, 93)?;
            check(b, &[true, true, true, false, true])?;
            b.tab_action(4, 93)?;
            check(b, &[true, true, true, true, false])?;
            b.close(4)?;
            check(b, &[true, true, true, false])?;
            b.tab_action(0, 92)?;
            check(b, &[false, true, true, false])
        })?;
        println!("Duplicação, áudio exclusivo e restauração do mixer confirmados.");
        self.command(2)?;
        self.ui(|b| ensure(b.active == 0 && !b.current().private, "voltar à aba comum"))?;
        self.ad_protection()?;
        self.google_policy()?;
        if visible {
            for compact in [true, false] {
                self.ui(move |b| {
                    ensure(
                        mcp::display(compact) == 1,
                        "monitor secundário ao redimensionar",
                    )?;
                    b.render(false, false)?;
                    Self::check_viewport(b)
                })?;
            }
        }
        ensure(
            root.join("DevelopmentProfile").is_dir(),
            "perfil comum ausente após navegação",
        )?;
        self.ui(|b| {
            let tab = b.current();
            let view = tab.view.as_ref().ok_or("WebView comum ausente")?;
            web::check_link_item(view, tab.id, web::LinkMode::Read)?;
            web::check_link_item(view, tab.id, web::LinkMode::Later)?;
            let count = b.tabs.len();
            for mode in [web::LinkMode::Read, web::LinkMode::Later] {
                b.link_menu(
                    b.current().id,
                    "https://fixture.invalid/stale",
                    "https://example.org/",
                    mode,
                )?;
            }
            ensure(b.tabs.len() == count, "menu de uma navegação anterior")
        })?;
        self.until("comandos de link", |b| b.tabs.len() >= 5)?;
        self.ui(|b| {
            let other = &b.tabs[3];
            ensure(
                b.active == 0
                    && b.tabs.len() == 5
                    && other.url == "https://example.org/"
                    && other.view.is_none()
                    && other.reader.is_some()
                    && !other.loading,
                "leitura do menu em segundo plano",
            )?;
            let waiting = &b.tabs[4];
            ensure(
                waiting
                    .queued
                    .as_ref()
                    .is_some_and(|u| u.as_str() == "https://example.org/")
                    && waiting.view.is_none()
                    && !waiting.loading
                    && !waiting.uses_filters()
                    && b.shell.tab_matches(4, waiting),
                "link do menu carregou antes de ser selecionado",
            )?;
            b.close(4)?;
            b.close(3)
        })?;
        println!("Perfil sob demanda, leitura e espera pelo menu de links confirmados.");
        self.eval("!localStorage.length && !document.cookie && window.cross===true")?;
        self.eval("localStorage.setItem('id','normal');document.cookie='id=normal; Path=/; Secure';document.cookie==='id=normal'")?;
        self.command(1001)?;
        self.eval("localStorage.id==='one' && document.cookie==='id=one'")?;
        println!(
            "Isolamento de cookies e localStorage entre três perfis, conteúdo de terceiros, HTTPS e bloqueio de captura confirmados."
        );
        self.private_attachment(root.join("DevPrivateSessions"))?;
        self.command(2)?;
        self.ui(|b| {
            ensure(
                b.current().private && b.downloads.rows(b.scope()).is_empty(),
                "histórico privado compartilhado",
            )
        })?;
        self.command(2)?;
        self.eval("localStorage.id==='normal' && document.cookie==='id=normal'")?;
        self.command(22)?;
        self.navigate("https://fixture.invalid/reopened")?;
        self.expire_attachment(root.join("DevPrivateSessions"))?;
        self.eval("!localStorage.length && !document.cookie")?;
        self.command(2)?;
        let private = root.join("DevPrivateSessions");
        let end = Instant::now() + Duration::from_secs(6);
        while fs::read_dir(&private)?.next().is_some() && Instant::now() < end {
            thread::sleep(Duration::from_millis(80))
        }
        ensure(
            fs::read_dir(private)?.next().is_none(),
            "pasta privada ainda em uso",
        )?;
        println!("Reabertura vazia e descarte das três pastas antes do encerramento confirmados.");
        self.normal_download()?;
        self.command(1)?;
        self.navigate("https://fixture.invalid/peer")?;
        self.command(2000)?;
        self.ui(|b| {
            ensure(
                b.current().workers && b.tabs.len() == 1,
                "transferência do filtro de workers",
            )
        })?;
        self.eval("localStorage.id==='normal' && document.cookie==='id=normal'")?;
        self.suspend_and_resume(visible)?;
        self.test_routing()?;
        self.ui(|b| {
            b.add_mode(false)?;
            b.queue_tab("https://fixture.invalid/from-wait", true)?;
            ensure(
                b.active == 1 && b.tabs[2].view.is_none(),
                "abertura prematura da espera",
            )?;
            b.close(b.active)
        })?;
        self.until("ativação ao fechar a aba vizinha", |b| {
            let t = b.current();
            b.active == 1
                && b.tabs.len() == 2
                && t.queued.is_none()
                && t.view.is_some()
                && t.url == "https://fixture.invalid/from-wait"
                && !t.loading
                && t.title.as_ref() == "Fixture"
        })?;
        self.eval("window.control === true && localStorage.id === 'normal'")?;
        self.command(2)?;
        println!("Ativação de link em espera após fechar a aba vizinha confirmada.");
        self.command(1)?;
        self.command(2000)?;
        self.ui(|b| {
            ensure(
                !b.filters.ready() && b.current().view.is_none(),
                "liberação do motor",
            )
        })?;
        println!(
            "Transferência de responsabilidade pelos workers e liberação do motor confirmadas."
        );
        self.site_app(root)?;
        if visible {
            self.ui(|b| ensure(b.shell.test_link_drop(), "receber endereço do Windows"))?;
            self.until("abrir o endereço em nova aba", |b| {
                b.tabs.len() == 2
                    && b.active == 1
                    && b.tabs[0].home()
                    && b.current().url == "https://fixture.invalid/watch"
                    && b.current().title.as_ref() == "Fixture"
                    && !b.current().loading
            })?;
            self.eval("window.control === true && window.beforePlayer === true")?;
            self.command(2)?;
            println!("Endereço recebido por OLE em nova aba, com a original preservada.");
        }
        self.youtube_ads()?;
        self.chrome_offer()?;
        self.cold_tabs(false)?;
        self.cold_tabs(true)?;
        self.static_margin(false)?;
        self.static_margin(true)?;
        self.static_rest()?;
        self.native_guards()?;
        self.reserve_guard()?;
        self.read_article(visible)?;
        // Exit immediately with an active private renderer. A test that
        // closes all views and waits first would miss shutdown deadlocks.
        self.command(22)?;
        self.navigate("https://fixture.invalid/shutdown")?;
        self.eval("!localStorage.length && !document.cookie && !window.cross")?;
        println!("Encerrando com uma página privada ativa.");
        Ok(())
    }

    fn live_tor(&self, visible: bool) -> Result<()> {
        use crate::vpn::tor::{CHECK, Status};
        ensure(visible, "a segunda tela é necessária")?;
        let started = Instant::now();
        self.command(90)?;
        self.until_for(
            "tempo de preparação do Tor",
            Duration::from_secs(100),
            |b| {
                b.current()
                    .vpn
                    .tor()
                    .is_some_and(|s| s.status() != Status::Preparing)
            },
        )?;
        self.ui(|b| {
            ensure(
                b.current().private
                    && b.current()
                        .vpn
                        .tor()
                        .is_some_and(|s| s.status() == Status::Ready),
                "Tor indisponível",
            )?;
            b.add()?;
            ensure(
                b.current().private && b.current().vpn.tor().is_some(),
                "aba não herdou Tor",
            )?;
            b.navigate(CHECK)
        })?;
        println!(
            "Rede Tor preparada em {:.1} s",
            started.elapsed().as_secs_f64()
        );
        self.until_for(
            "verificação de saída Tor",
            Duration::from_secs(55),
            |b| !b.current().loading && b.current().page.has_document(),
        )?;
        self.eval("JSON.parse(document.querySelector('pre').textContent).IsTor===true && document.getElementById('vectra-tor')?.textContent==='Saída Tor confirmada'")?;
        let worker = self.ui(|b| {
            let worker = b
                .current()
                .vpn
                .tor()
                .ok_or("rota perdida")?
                .shutdown_signal();
            ensure(
                b.current()
                    .route
                    .as_ref()
                    .is_some_and(|r| r.counters()[0] > 0),
                "sem tráfego Tor",
            )?;
            b.close(b.active)?;
            b.close(b.active)?;
            ensure(
                !b.current().private && !b.current().vpn.active() && b.current().route.is_none(),
                "rota comum afetada",
            )?;
            Ok(worker)
        })?;
        let end = Instant::now() + Duration::from_secs(10);
        while worker.upgrade().is_some() {
            ensure(Instant::now() < end, "cliente Tor não encerrou")?;
            thread::sleep(Duration::from_millis(50));
        }
        println!("Projeto Tor confirmou a saída no WebView. Aba comum preservada.");
        Ok(())
    }
    fn live_vpn(&self, visible: bool) -> Result<()> {
        ensure(visible, "a segunda tela é necessária")?;
        self.ui(|b| {
            b.begin_vpn()?;
            b.add_mode(false)
        })?;
        self.until_for(
            "a conexão WARP não terminou",
            Duration::from_secs(40),
            |b| !b.connecting,
        )?;
        self.ui(|b| {
            ensure(
                !b.current().vpn.active() && b.vpn_ready.is_some(),
                "conexão não aguardou a aba de origem",
            )?;
            b.close(b.active)?;
            ensure(
                b.current().private && matches!(b.current().vpn, crate::vpn::Route::Warp),
                "sem aba VectraVPN",
            )?;
            b.navigate("https://www.cloudflare.com/cdn-cgi/trace")
        })?;
        self.until("aguardando saída WARP", |b| {
            b.current().page.has_document() && !b.current().loading
        })?;
        ensure(
            self.evaluate(r"/^warp=(on|plus)\s*$/m.test(document.querySelector('pre').textContent) && document.getElementById('vectra-status')?.textContent === 'VectraVPN conectada'")?,
            "saída externa WARP não confirmada",
        )?;
        self.ui(|b| {
            ensure(
                b.current()
                    .route
                    .as_ref()
                    .is_some_and(|r| r.counters()[0] > 0),
                "sem tráfego pela ponte",
            )?;
            b.close(b.active)?;
            ensure(
                !b.current().vpn.active() && b.current().route.is_none(),
                "aba comum afetada",
            )
        })?;
        println!("Saída WARP confirmada no WebView, aba comum fora da ponte.");
        Ok(())
    }
    fn verify_snapshot(&self, root: PathBuf) -> Result<()> {
        let (tx, rx) = mpsc::channel();
        self.ui(move |b| {
            crate::snapshot::capture(b, move |bytes| {
                let _ = tx.send(bytes);
            })
        })?;
        let png = rx
            .recv_timeout(Duration::from_secs(8))?
            .ok_or("captura vazia")?;
        ensure(
            self.ui(move |b| crate::snapshot::verify(b, &png, &root))?,
            "recorte ou salvamento da imagem",
        )
    }
    fn extras(&self, root: PathBuf) -> Result<()> {
        use crate::extensions::{Op, run};
        let dir = root.join("extensão de teste");
        self.verify_snapshot(root)?;
        println!("Favorito cifrado sem duplicar e captura PNG recortada sem substituir arquivo.");
        fs::create_dir(&dir)?;
        fs::write(
            dir.join("manifest.json"),
            r#"{"name":"Vectra teste","version":"1.0","manifest_version":3,"content_scripts":[{"matches":["https://fixture.invalid/*"],"js":["mark.js"]}]}"#,
        )?;
        fs::write(
            dir.join("mark.js"),
            "document.documentElement.dataset.vhext='sim'",
        )?;
        let action = |op| -> Result<Vec<crate::extensions::Item>> {
            let (tx, rx) = mpsc::channel();
            self.ui(move |b| {
                run(
                    b,
                    op,
                    Box::new(move |rows| {
                        let _ = tx.send(rows);
                    }),
                )
            })?;
            rx.recv_timeout(Duration::from_secs(12))?
                .ok_or_else(|| "operação da extensão falhou".into())
        };
        ensure(
            crate::extensions::manifest(&dir)? == "Vectra teste",
            "manifesto inválido",
        )?;
        action(Op::Add(dir.clone()))?;
        let ext = action(Op::List)?
            .into_iter()
            .find(|e| e.name == "Vectra teste" && e.enabled)
            .ok_or("extensão ausente")?;
        self.navigate("https://fixture.invalid/public")?;
        let deadline = Instant::now() + Duration::from_secs(4);
        while !self.evaluate("document.documentElement.dataset.vhext==='sim'")? {
            ensure(Instant::now() < deadline, "a extensão não executou")?;
            thread::sleep(Duration::from_millis(40));
        }
        let original = self.ui(|b| {
            let original = b.current().id;
            b.add_mode(true)?;
            Ok(original)
        })?;
        self.navigate("https://fixture.invalid/public")?;
        ensure(
            self.evaluate("!document.documentElement.dataset.vhext")?,
            "extensão presente na aba privada",
        )?;
        self.ui(move |b| {
            let private = b.active;
            let index = b
                .tabs
                .iter()
                .position(|t| t.id == original)
                .ok_or("aba original ausente")?;
            b.select(index)?;
            b.close(private)
        })?;
        self.eval("document.documentElement.dataset.vhext==='sim'")?;
        println!("Extensão ativa na aba comum e ausente na privada no mesmo endereço.");
        action(Op::Enable(ext.id.clone(), false))?;
        ensure(
            action(Op::List)?
                .iter()
                .any(|i| i.id == ext.id && !i.enabled),
            "extensão não desativada",
        )?;
        action(Op::Enable(ext.id.clone(), true))?;
        ensure(
            action(Op::List)?
                .iter()
                .any(|i| i.id == ext.id && i.enabled),
            "extensão não ativada",
        )?;
        action(Op::Remove(ext.id.clone()))?;
        ensure(
            action(Op::List)?.iter().all(|i| i.id != ext.id),
            "extensão não removida",
        )?;
        self.navigate("https://fixture.invalid/public")?;
        self.eval("!document.documentElement.dataset.vhext")?;
        fs::remove_file(dir.join("mark.js"))?;
        fs::remove_file(dir.join("manifest.json"))?;
        fs::remove_dir(dir)?;
        println!("Extensão local adicionada, executada, desativada, reativada e removida.");
        Ok(())
    }
    fn vpn_isolation(&self) -> Result<()> {
        let active = self.ui(|b| {
            let active = b.active;
            let i = b.append_tab(true)?;
            b.tabs[i].vpn = crate::vpn::Route::Warp;
            b.select(i)?;
            b.add()?;
            ensure(
                matches!(b.current().vpn, crate::vpn::Route::Warp) && b.current().private,
                "herança do túnel",
            )?;
            b.close(b.active)?;
            b.select(i)?;
            b.navigate("https://vectra-no-route.invalid/")?;
            Ok(active)
        })?;
        self.until("o WebView não chegou à rota isolada", |b| {
            let t = b.current();
            t.page.error_page()
                && !t.loading
                && t.route.as_ref().is_some_and(|r| r.counters()[1] > 0)
        })?;
        self.ui(move |b| {
            ensure(
                b.current()
                    .route
                    .as_ref()
                    .is_some_and(|r| r.counters()[0] == 0),
                "conexão inesperada",
            )?;
            b.close(b.active)?;
            b.select(active)?;
            ensure(
                !b.current().vpn.active() && !b.current().private && b.current().route.is_none(),
                "rota comum afetada pela VPN",
            )
        })?;
        println!(
            "VectraVPN · WebView isolado, falha sem rota direta e herança da aba confirmadas."
        );
        Ok(())
    }

    fn site_app(&self, folder: PathBuf) -> Result<()> {
        self.ui(|b| b.launch_site(crate::apps::Site::from_argument("https://example.org")?))?;
        self.until("início do aplicativo", |b| {
            let t = b.current();
            !t.loading
                && !t.awaiting_rules
                && t.page.has_document()
                && t.title.as_ref() == "Fixture"
        })?;
        let compact = self.ui(move |b| {
            ensure(
                b.site.is_some() && b.tabs.len() == 1 && !b.current().private,
                "site fora do modo aplicativo",
            )?;
            b.check_shortcut(&folder)?;
            Self::check_viewport(b)?;
            Ok(b.shell
                .viewport(&b.window)
                .position
                .to_physical::<i32>(b.window.scale_factor())
                .y)
        })?;
        mcp::check_site_frame(&self.0)?;
        self.eval("window.control === true && (window.standbyMarker=123)===123")?;
        // Keyboard and WebView fixtures can activate the test window. Exercise
        // the real OS focus transition before checking the background policy.
        self.ui(|b| {
            if b.shell.state() == 0 {
                ensure(mcp::display(false) == 1, "reexibir no monitor secundário")?;
            }
            ensure(b.shell.state() == 1, "aplicativo precisa estar sem foco")
        })?;
        if let Err(error) = self.until("meta de memória reduzida", |b| {
            b.current().standby.reduced()
        }) {
            self.ui(|b| {
                let tab = b.current();
                eprintln!(
                    "Repouso: janela={} foco={} economia={} protegida={} áudio={} transferência={} carregando={} navegação={} acordada={} documento={} reduzida={:?}",
                    b.shell.state(), b.focused_since.is_some(), matches!(b.mode, crate::policy::Mode::Economy),
                    tab.protected, tab.audio, tab.downloading, tab.loading, tab.page.navigation.busy(),
                    tab.sleep == Sleep::Awake, tab.page.has_document(), tab.view.as_ref().map(web::low_memory_target)
                );
                Ok(())
            })?;
            return Err(error);
        }
        self.ui(|b| {
            let view = b.current().view.as_ref().ok_or("página")?;
            ensure(
                web::low_memory_target(view)? && !is_suspended(view)?,
                "suspensão da única aba",
            )?;
            b.command(8)
        })?;
        self.until("retorno à meta normal", |b| !b.current().standby.reduced())?;
        self.ui(|b| {
            ensure(
                !web::low_memory_target(b.current().view.as_ref().ok_or("sem página")?)?,
                "meta do runtime",
            )?;
            b.command(8)?;
            b.command(57)
        })?;
        self.ui(move |b| {
            let height = b
                .shell
                .viewport(&b.window)
                .position
                .to_physical::<i32>(b.window.scale_factor())
                .y;
            ensure(
                b.site.is_none() && b.tabs.len() == 1 && compact > 0 && height > compact,
                "barra do aplicativo",
            )?;
            Self::check_viewport(b)
        })?;
        self.eval("window.standbyMarker===123")?;
        self.ui(|b| b.queue_tab("https://fixture.invalid/standby", false))?;
        self.until("economia com link em espera", |b| {
            b.current().standby.reduced()
        })?;
        self.ui(|b| {
            b.queue_tab("https://fixture.invalid/second", false)?;
            let active = b.current();
            ensure(
                active.standby.reduced()
                    && active.can_leave_for_return()
                    && !active.can_time_return()
                    && !active.can_sleep(false)
                    && web::low_memory_target(active.view.as_ref().ok_or("sem página")?)?,
                "guardar link desfez a economia da página selecionada",
            )?;
            b.add_mode(false)?;
            let old = &b.tabs[0];
            ensure(
                old.can_sleep(false)
                    && !web::low_memory_target(old.view.as_ref().ok_or("sem página")?)?,
                "a aba anterior não voltou à meta normal antes da suspensão",
            )?;
            b.select(0)?;
            for index in (1..=3).rev() {
                b.close(index)?;
            }
            Ok(())
        })?;
        self.eval("window.standbyMarker===123")?;
        self.command(1)?;
        self.command(2000)?;
        self.ui(|b| b.launch_site(crate::apps::Site::from_argument("https://example.org")?))?;
        self.until("segundo aplicativo", |b| {
            !b.current().loading && b.current().page.has_document()
        })?;
        self.navigate("https://fixture.invalid/exit-app")?;
        self.ui(|b| {
            ensure(
                b.site.is_none(),
                "origem diferente permaneceu em modo aplicativo",
            )
        })?;
        self.command(1)?;
        self.command(2000)?;
        println!(
            "Atalho do Windows, aplicativo, uma aba em economia e retorno sem recarga confirmados."
        );
        Ok(())
    }
    // Use real deadlines, including the wakeup from ControlFlow::WaitUntil.
    // No notifications or status queries during the idle intervals.
    fn retention(&self) -> Result<()> {
        for (i, url) in [
            "https://example.org/blog/first",
            "https://example.org/blog/second",
            "https://example.org/blog/third",
            "https://example.org/blog/reserve",
            "https://example.org/blog/current",
        ]
        .into_iter()
        .enumerate()
        {
            if i != 0 {
                self.command(1)?;
            }
            self.navigate(url)?;
            self.eval(
                r#"
                window.marker = location.pathname;
                for (let i = 0; i < 500; ++i) {
                    const p = document.createElement('p');
                    p.textContent = 'Artigo local de teste · parágrafo ' + i;
                    document.body.append(p);
                }
                document.body.offsetHeight > 0
            "#,
            )?;
        }
        println!("Cinco artigos carregados.");
        thread::sleep(Duration::from_secs(82));
        self.ui(|b| {
            ensure(
                b.current().standby.reduced()
                    && b.tabs[..4]
                        .iter()
                        .all(|t| t.sleep.asleep() && t.view.is_some()),
                "liberação precoce ou ausência de suspensão",
            )
        })?;
        thread::sleep(Duration::from_secs(24));
        self.ui(|b| {
            ensure(
                b.tabs[..3]
                    .iter()
                    .all(|t| t.parked.is_some() && t.view.is_none())
                    && b.tabs[3].sleep.asleep()
                    && b.tabs[3].view.is_some()
                    && b.active == 4
                    && b.tabs.iter().filter(|t| t.workers).count() == 1
                    && b.tabs.iter().any(|t| t.workers && t.view.is_some())
                    && b.current().view.is_some(),
                "retenção após 90 segundos em segundo plano",
            )
        })?;
        self.eval("window.marker === '/blog/current'")?;
        self.command(1003)?;
        self.eval("window.marker === '/blog/reserve'")?;
        self.command(1000)?;
        self.until("restauração de artigo", |b| {
            let t = b.current();
            t.restored && !t.loading && t.parked.is_none() && t.title.as_ref() == "Fixture"
        })?;
        self.eval(
            "window.control === true && location.pathname === '/blog/first' && !window.marker",
        )?;
        println!("Três artigos liberados, dois preservados e reabertura confirmada.");
        Ok(())
    }

    fn native_rest(&self, downloads: bool) -> Result<()> {
        for path in [
            "https://example.org/blog/first",
            "https://example.org/blog/second",
        ] {
            self.navigate(path)?;
            self.eval("window.marker = location.pathname; true")?;
            self.command(1)?;
        }
        self.ui(|b| {
            ensure(
                b.active == 2
                    && b.current().home()
                    && b.unfocused_since.is_some()
                    && b.filters.count() == 24,
                "início nativo sem foco e listas completas",
            )
        })?;
        if downloads {
            self.command(24)?;
            self.ui(|b| {
                ensure(
                    b.panel == crate::Panel::Downloads && b.unfocused_since.is_some(),
                    "painel de downloads sem foco",
                )
            })?;
            println!("Dois artigos atrás de Downloads.");
        } else {
            println!("Dois artigos em segundo plano.");
        }
        thread::sleep(Duration::from_secs(82));
        self.ui(|b| {
            ensure(
                b.tabs[..2]
                    .iter()
                    .all(|t| t.sleep.asleep() && t.view.is_some()),
                "os artigos precisam permanecer disponíveis antes do prazo",
            )
        })?;
        thread::sleep(Duration::from_secs(24));
        let parked = self.ui(move |b| {
            let parked = b.tabs[..2]
                .iter()
                .all(|t| t.parked.is_some() && t.view.is_none());
            let intact = b.tabs[..2]
                .iter()
                .all(|t| t.sleep.asleep() && t.view.is_some());
            ensure(
                b.active == 2
                    && b.current().home()
                    && (!downloads || b.panel == crate::Panel::Downloads)
                    && (parked || intact)
                    && b.filters.ready() == intact,
                "estado incoerente após espera na tela inicial",
            )?;
            Ok(parked)
        })?;
        let start = Instant::now();
        self.command(1000)?;
        self.until("primeiro artigo em primeiro plano", |b| {
            let t = b.current();
            !t.loading
                && t.view.is_some()
                && t.title.as_ref() == "Fixture"
                && !t.sleep.asleep()
                && b.filters.count() == 24
        })?;
        self.eval("window.control === true && location.pathname === '/blog/first'")?;
        println!(
            "Retorno do artigo em {} ms. Liberado = {parked}",
            start.elapsed().as_millis()
        );
        if parked {
            self.eval("!window.marker")?;
        } else {
            self.eval("window.marker === '/blog/first'")?;
        }
        Ok(())
    }

    fn cold_tabs(&self, pressure: bool) -> Result<()> {
        let next = || {
            self.ui(move |b| {
                let index = b.active;
                b.command(1)?;
                if pressure {
                    // Simulate the OS signal only. Use real documents, timers,
                    // COM callbacks and the same release gates as normal.
                    let _ = b.tab_deadline(|_| true);
                    let hidden = &b.tabs[index];
                    ensure(
                        if hidden.protected {
                            hidden.sleep == Sleep::Awake
                        } else {
                            hidden.sleep.pending()
                        },
                        "suspensão imediata sob pressão de memória",
                    )?;
                }
                Ok(())
            })
        };
        self.navigate("https://example.org/blog/untouched")?;
        next()?;
        self.navigate("https://example.org/blog/input")?;
        self.eval("window.draft='teste'; document.body.dispatchEvent(new Event('input',{bubbles:true})); true")?;
        next()?;
        self.navigate("https://example.org/blog/form")?;
        self.eval("document.body.append(document.createElement('textarea')); true")?;
        next()?;
        self.navigate("https://example.org/blog/history")?;
        self.eval("history.pushState({},'', '/blog/next'); true")?;
        next()?;
        self.navigate("https://example.org/blog/drawing")?;
        self.eval("const pad = document.createElement('canvas'); pad.width=800; pad.height=640; document.body.append(pad); const ctx=pad.getContext('2d'); ctx.fillStyle='#ff0000'; ctx.fillRect(8,8,3,3); true")?;
        next()?;
        self.navigate("https://example.org/blog/shared-memory")?;
        self.eval(
            "window.mem = new WebAssembly.Memory({initial:1, maximum:1, shared:true});
             crossOriginIsolated && Atomics.store(new Int32Array(mem.buffer), 0, 42) === 42",
        )?;
        next()?;
        self.ui(|b| b.navigate("https://example.org/blog/wasm"))?;
        self.until("instância Wasm sem isolamento", |b| {
            !b.current().loading && b.current().title.as_ref() == "Wasm"
        })?;
        self.eval("!crossOriginIsolated && window.counter.add(37) === 37")?;
        next()?;
        self.navigate("https://example.org/blog/protected")?;
        self.command(8)?;
        next()?;
        self.navigate("https://example.org/blog/active")?;
        self.until("suspensão antes da liberação", |b| {
            b.tabs[..7].iter().all(|t| t.sleep.asleep())
        })?;
        self.ui(|b| {
            let old = b.tabs[0].id;
            // Only advance the policy deadline. Real controllers, events and
            // synchronous eligibility checks still run on the owning thread.
            b.release_cold_tabs(b.now() + 181)?;
            ensure(
                b.tabs[4].view.is_some() && b.tabs[4].parked.is_none(),
                "canvas em memória foi marcado para recarregar",
            )?;
            ensure(
                b.tabs[6].view.is_some() && b.tabs[6].parked.is_none(),
                "estado Wasm sem isolamento foi descartado",
            )?;
            ensure(
                b.tabs[0].view.is_none()
                    && b.tabs[0].parked.is_some()
                    && b.tabs[0].id != old
                    && b.tabs[1..].iter().all(|t| t.view.is_some())
                    && b.tabs[7].protected
                    && b.active == 8,
                "liberação seletiva",
            )?;
            b.select(0)
        })?;
        self.until("reabertura da aba liberada", |b| {
            let t = b.current();
            t.restored && !t.loading && t.parked.is_none() && t.title.as_ref() == "Fixture"
        })?;
        self.eval("window.control === true && location.pathname === '/blog/untouched'")?;
        self.command(1001)?;
        self.eval("window.draft === 'teste'")?;
        self.command(1004)?;
        self.eval("document.querySelector('canvas').getContext('2d').getImageData(9,9,1,1).data[0] === 255")?;
        self.command(1005)?;
        self.eval("crossOriginIsolated && Atomics.load(new Int32Array(mem.buffer), 0) === 42")?;
        self.command(1006)?;
        self.eval("window.counter.add(5) === 42")?;
        self.command(1)?;
        for _ in 0..9 {
            self.command(2000)?;
        }
        println!(
            "Liberação seletiva, reabertura, Wasm, histórico e edição preservada confirmados. Pressão simulada = {pressure}."
        );
        Ok(())
    }

    fn static_margin(&self, small: bool) -> Result<()> {
        self.navigate("https://example.org/blog/ordinary")?;
        self.command(1)?;
        self.ui(|b| b.navigate("https://example.org/blog/static"))?;
        self.until("documento estático", |b| {
            !b.current().loading && b.current().title.as_ref() == "Static"
        })?;
        self.eval("document.scripts.length === 0 && document.body.textContent.includes('Margem')")?;
        let pages = [
            "https://example.org/blog/second",
            "https://example.org/blog/third",
            "https://example.org/blog/reserve",
            "https://example.org/blog/current",
        ];
        let active = if small { 3 } else { 5 };
        for url in &pages[5 - active..] {
            self.command(1)?;
            self.navigate(url)?;
        }
        self.eval("window.marker = 44; true")?;
        self.until("páginas em repouso com inspeção concluída", move |b| {
            b.tabs[..active].iter().all(|t| t.sleep.asleep())
                && b.cold_deadline() == Some(b.last_switch + if small { 30 } else { 12 })
        })?;
        self.ui(move |b| {
            let deadline = b.cold_deadline().ok_or("sem prazo de liberação")?;
            ensure(
                deadline == b.last_switch + if small { 30 } else { 12 },
                "prazo do documento estático local",
            )?;
            if small {
                let since = b.unfocused_since.take();
                b.release_cold_tabs(deadline)?;
                ensure(b.tabs[1].view.is_some(), "foco deve evitar a liberação")?;
                b.unfocused_since = since;
            }
            b.release_cold_tabs(deadline - 1)?;
            ensure(b.tabs[1].view.is_some(), "documento estático liberado cedo")?;
            b.release_cold_tabs(deadline)?;
            ensure(
                b.active == active
                    && b.tabs[1].parked.is_some()
                    && b.tabs[1].view.is_none()
                    && b.tabs
                        .iter()
                        .enumerate()
                        .all(|(i, t)| i == 1 || t.view.is_some()),
                "liberação indevida de site dinâmico ou da reserva",
            )
        })?;
        self.eval("window.marker === 44")?;
        self.command(1001)?;
        self.until("volta à página estática", |b| {
            b.current().restored && !b.current().loading && b.current().title.as_ref() == "Static"
        })?;
        self.eval("document.body.textContent.includes('Margem')")?;
        self.command(1)?;
        for _ in 0..=active {
            self.command(2000)?;
        }
        println!(
            "Página estática liberada e reaberta entre {} abas, com reserva e scripts preservados.",
            active + 1
        );
        Ok(())
    }

    fn static_rest(&self) -> Result<()> {
        for _ in 0..2 {
            self.ui(|b| b.navigate("https://example.org/blog/static"))?;
            self.until("página estática antes do repouso", |b| {
                !b.current().loading && b.current().title.as_ref() == "Static"
            })?;
            self.command(1)?;
        }
        self.until_for(
            "suspensão de dois documentos estáticos",
            Duration::from_secs(20),
            |b| {
                b.tabs[..2].iter().all(|t| t.sleep.asleep())
                    && b.cold_deadline() == Some(b.last_switch + 30)
            },
        )?;
        self.ui(|b| {
            let due = b.last_switch + 30;
            let actual = b.cold_deadline();
            if actual != Some(due) {
                return Err(format!("prazo do repouso estático, esperado {due}, obtido {actual:?}, inativa desde {:?}, cargas {:?}",
                    b.unfocused_since, b.tabs[..2].iter().map(|t| t.idle_since().as_secs()).collect::<Vec<_>>()).into());
            }
            b.release_cold_tabs(due - 1)?;
            ensure(
                b.tabs[..2].iter().all(|t| t.view.is_some()),
                "repouso antecipado",
            )?;
            let since = b.unfocused_since.take();
            b.release_cold_tabs(due)?;
            ensure(
                b.tabs[..2].iter().all(|t| t.view.is_some()),
                "foco deve cancelar o repouso",
            )?;
            b.unfocused_since = since;
            b.release_cold_tabs(due)?;
            ensure(
                b.tabs[..2]
                    .iter()
                    .all(|t| t.parked.is_some() && t.view.is_none())
                    && !b.filters.ready()
                    && b.current().home(),
                "grupo estático ainda ativo",
            )?;
            b.select(0)
        })?;
        self.until("restauração do grupo estático", |b| {
            b.current().restored
                && !b.current().loading
                && b.current().title.as_ref() == "Static"
                && b.filters.count() == 24
        })?;
        self.eval("document.body.textContent.includes('Margem')")?;
        self.command(2001)?;
        self.command(2000)?;
        println!("Repouso estático, cancelamento por foco e retorno com filtros confirmados.");
        Ok(())
    }

    fn native_guards(&self) -> Result<()> {
        self.navigate("https://example.org/blog/keep")?;
        self.eval("window.marker = 42; true")?;
        self.command(1)?;
        self.navigate("https://example.org/blog/draft")?;
        self.eval("document.body.dispatchEvent(new Event('input',{bubbles:true})); true")?;
        self.command(1)?;
        // The last hidden tab can take 15 seconds plus the async COM reply.
        self.until_for("duas páginas suspensas", Duration::from_secs(20), |b| {
            b.tabs[..2].iter().all(|t| t.sleep.asleep())
        })?;
        self.ui(|b| {
            let now = b.now();
            b.release_cold_tabs(now + 181)?;
            ensure(
                b.tabs[..2].iter().all(|t| t.view.is_some()) && b.cold_deadline().is_none(),
                "uma edição deve impedir a liberação do último grupo e cancelar o temporizador",
            )?;
            b.close(1)?;
            let since = b.unfocused_since.take().ok_or("janela de teste em foco")?;
            ensure(
                b.cold_deadline().is_none(),
                "janela ativa não deve perder a reserva",
            )?;
            b.unfocused_since = Some(since);
            let deadline = b
                .cold_deadline()
                .ok_or("falta o prazo para a página restante")?;
            b.command(24)?;
            ensure(
                b.panel == crate::Panel::Downloads && b.cold_deadline() == Some(deadline),
                "Downloads sem transferência cancelou o repouso nativo",
            )?;
            b.command(24)?;
            b.release_cold_tabs(deadline - 1)?;
            ensure(b.tabs[0].view.is_some(), "liberação antes do prazo")?;
            b.tabs[0].protected = true;
            b.release_cold_tabs(deadline)?;
            ensure(b.tabs[0].view.is_some(), "liberação de aba protegida")?;
            b.tabs[0].protected = false;
            b.release_cold_tabs(deadline)?;
            ensure(
                b.tabs[0].view.is_none()
                    && b.tabs[0].parked.is_some()
                    && !b.filters.ready()
                    && b.cold_deadline().is_none(),
                "repouso nativo deve liberar o último grupo e ficar sem temporizador",
            )?;
            b.select(0)
        })?;
        self.until("reativação protegida depois do repouso", |b| {
            let t = b.current();
            t.restored && t.view.is_some() && !t.loading && b.filters.count() == 24
        })?;
        self.eval("!window.marker && window.control && location.pathname === '/blog/keep'")?;
        self.command(2)?;
        println!(
            "Repouso nativo, proteção de rascunho, reserva e reabertura com filtros confirmados."
        );
        Ok(())
    }

    fn reserve_guard(&self) -> Result<()> {
        self.navigate("https://example.org/blog/brief")?;
        self.command(1)?;
        self.navigate("https://example.org/blog/current")?;
        self.eval("window.marker = 42; true")?;
        self.until_for("suspensão da reserva", Duration::from_secs(20), |b| {
            b.tabs[0].sleep.asleep()
        })?;
        self.command(1)?;
        self.navigate("https://example.org/blog/covered")?;
        self.eval("window.draft = 'Leitura'; true")?;
        self.ui(|b| {
            // Inject only the audio notifications. Use real WebView2 suspension
            // and the normal event loop once the covered site goes quiet.
            let id = b.current().id;
            b.tab_action(b.active, 93)?;
            ensure(
                b.current().mix == crate::audio::Mix::Solo,
                "foco de áudio antes de ler",
            )?;
            b.message(Msg::Audio(id, true))?;
            b.command(39)?;
            ensure(
                b.tabs.iter().all(|t| t.mix == crate::audio::Mix::Normal),
                "modo de leitura reteve o foco de áudio",
            )?;
            let _ = b.tab_deadline(|_| true);
            ensure(
                b.current().reader.is_some() && b.current().sleep == Sleep::Awake,
                "a leitura suspendeu um site com áudio",
            )?;
            b.message(Msg::Audio(id, false))
        })?;
        self.until("suspensão do site coberto após o áudio", |b| {
            b.current().sleep.asleep()
        })?;
        self.ui(|b| {
            let tab = b.current();
            ensure(
                tab.probe.is_none()
                    && is_suspended(tab.view.as_ref().ok_or("site coberto ausente")?)?,
                "a leitura deve suspender o site sem prepará-lo para descarte",
            )?;
            b.select(1)?;
            ensure(
                b.cold_deadline().is_none(),
                "a leitura foi contada como terceira página completa",
            )?;
            b.select(2)?;
            b.command(39)
        })?;
        self.eval("window.draft === 'Leitura'")?;
        self.command(2)?;
        self.ui(|b| {
            let selected = b.current().id;
            let deadline = b.cold_deadline().ok_or("reserva sem prazo")?;
            b.command(24)?;
            ensure(
                b.panel == crate::Panel::Downloads && b.cold_deadline() == Some(deadline),
                "Downloads alterou o prazo da reserva com site selecionado",
            )?;
            b.command(24)?;
            b.release_cold_tabs(deadline - 1)?;
            ensure(b.tabs[0].view.is_some(), "reserva liberada cedo")?;
            b.release_cold_tabs(deadline)?;
            ensure(
                b.tabs[0].parked.is_some()
                    && b.tabs[0].view.is_none()
                    && b.current().id == selected
                    && b.current().view.is_some()
                    && b.current().workers
                    && b.filters.count() == 24
                    && b.cold_deadline().is_none(),
                "liberação da reserva alterou a aba selecionada ou os filtros",
            )
        })?;
        self.eval("window.marker === 42 && location.pathname === '/blog/current'")?;
        self.command(1)?;
        self.command(2000)?;
        self.command(2000)?;
        println!("Reserva breve liberada sem recarregar a página ativa ou perder filtros.");
        self.navigate("https://example.org/blog/editing")?;
        self.eval("document.body.append(document.createElement('textarea')); document.querySelector('textarea').value = 'rascunho'; true")?;
        self.command(1)?;
        self.navigate("https://example.org/blog/spare")?;
        self.ui(|b| {
            let tab = &mut b.tabs[b.active];
            web::mute(tab.view.as_ref().ok_or("reserva sem WebView")?, true)?;
            tab.muted = true;
            Ok(())
        })?;
        self.command(1)?;
        self.navigate("https://example.org/blog/visible")?;
        self.eval("window.marker = 43; true")?;
        self.ui(|b| {
            let _ = b.tab_deadline(|_| true);
            Ok(())
        })?;
        self.until("suspensão do conjunto misto", |b| {
            b.tabs[..2].iter().all(|t| t.sleep.asleep()) && b.cold_deadline().is_some()
        })?;
        self.ui(|b| {
            let selected = b.current().id;
            // Advance only the clock argument. The renderer confirms the
            // text field and the real suspension before either decision.
            let deadline = b
                .cold_deadline()
                .ok_or("rascunho bloqueou a reserva vizinha")?;
            ensure(
                deadline >= b.last_switch + 120,
                "rascunho armou o temporizador de 90 segundos",
            )?;
            b.release_cold_tabs(b.now() + 91)?;
            b.release_cold_tabs(deadline - 1)?;
            ensure(b.tabs[1].view.is_some(), "reserva mista liberada cedo")?;
            b.release_cold_tabs_when(deadline, |_| false)?;
            ensure(
                b.tabs[1].view.is_some(),
                "reserva mista liberada sem pressão",
            )?;
            b.release_cold_tabs_when(deadline, |_| true)?;
            // Only the document with the draft remains. Repeated wake-ups
            // must not query Windows about memory it cannot safely release.
            let mut queried = false;
            b.release_cold_tabs_when(deadline + 180, |_| {
                queried = true;
                true
            })?;
            ensure(
                !queried
                    && b.tabs[0].view.is_some()
                    && b.tabs[0].parked.is_none()
                    && b.tabs[1].view.is_none()
                    && b.tabs[1].muted
                    && b.tabs[1].parked.is_some()
                    && b.current().id == selected
                    && b.filters.count() == 24
                    && b.cold_deadline().is_none(),
                "liberação independente da reserva em conjunto misto",
            )
        })?;
        self.eval("window.marker === 43")?;
        self.command(1000)?;
        self.eval("document.querySelector('textarea').value === 'rascunho'")?;
        self.command(1001)?;
        self.until("retomada da reserva silenciada", |b| {
            b.current().restored && !b.current().loading && b.current().view.is_some()
        })?;
        self.ui(|b| {
            let view = b.current().view.as_ref().ok_or("reserva sem WebView")?;
            let mut muted = BOOL::default();
            // SAFETY: query the recreated controller on its owning STA.
            unsafe {
                view.webview()
                    .cast::<ICoreWebView2_8>()?
                    .IsMuted(&mut muted)?
            }
            ensure(
                b.current().muted && muted.as_bool(),
                "reserva reabriu com som",
            )
        })?;
        self.command(1)?;
        for _ in 0..3 {
            self.command(2000)?;
        }
        println!("Reserva mista liberada com rascunho, página ativa e silêncio preservados.");
        Ok(())
    }

    fn read_article(&self, visible: bool) -> Result<()> {
        self.command(38)?;
        self.ui(move |b| {
            ensure(
                b.tabs.len() == 1
                    && b.current().reader.is_some()
                    && b.current().view.is_none()
                    && b.navigate("http://example.org/").is_err()
                    && b.navigate("texto de busca").is_err(),
                "endereço ou motor da aba de leitura",
            )?;
            b.load_reader_fixture()?;
            mcp::check_native_frame()?;
            if visible {
                let hit = crate::reader::first_hit().ok_or("Link ausente no artigo de teste.")?;
                ensure(
                    b.shell.test_reader_paint(hit),
                    "pintura localizada do link de leitura",
                )?;
            }
            b.filters.load()
        })?;
        self.until("filtros prontos no artigo", |b| {
            b.filters.count() == 24 && b.reading_filters_until.is_some()
        })?;
        self.ui(|b| {
            let deadline = b.reading_filters_until;
            b.render(false, false)?;
            ensure(
                b.reading_filters_until == deadline,
                "pintura prolongou o prazo dos filtros",
            )?;
            b.reading_filters_until = Some(Instant::now());
            b.timers()?;
            ensure(
                !b.filters.ready()
                    && b.reading_filters_until.is_none()
                    && b.current().reader.as_ref().is_some_and(|r| r.blocks() > 1),
                "liberação de filtros não preservou o artigo",
            )?;
            crate::reader::check_keyboard(true)
        })?;
        self.until("link em segundo plano", |b| b.tabs.len() == 2)?;
        self.ui(|b| {
            let other = &b.tabs[1];
            ensure(
                b.active == 0
                    && other.reader.is_some()
                    && other.view.is_none()
                    && !other.loading
                    && other.url.ends_with("#fim")
                    && !b.current().url.contains('#')
                    && !b.filters.ready()
                    && !b.filters.loading(),
                "escopo da leitura em segundo plano",
            )?;
            b.close(1)?;
            mcp::check_native_frame()?;
            crate::reader::check_keyboard(false)
        })?;
        self.until("âncora não selecionada", |b| {
            b.current().url.ends_with("#fim")
        })?;
        self.ui(|b| {
            ensure(
                !b.filters.ready() && !b.filters.loading(),
                "âncora local iniciou os filtros",
            )?;
            mcp::check_native_frame()?;
            ensure(
                b.current().reader.as_ref().is_some_and(|r| r.scrolled())
                    && b.current().view.is_none()
                    && !b.current().loading,
                "rolagem do leitor",
            )?;
            b.command(3)?;
            mcp::check_native_frame()?;
            ensure(
                !b.current().url.contains('#')
                    && !b.current().loading
                    && b.current().reader.as_ref().is_some_and(|r| !r.scrolled()),
                "retorno do leitor",
            )?;
            b.command(1)?;
            ensure(
                b.tabs.len() == 2 && b.current().reader.is_none() && b.current().home(),
                "Ctrl+T após leitura manual",
            )?;
            let id = b.current().id;
            for cmd in [38, 39, 39, 38] {
                let entering = b.current().reader.is_none();
                b.command(cmd)?;
                ensure(
                    b.tabs.len() == 2
                        && b.current().id == id
                        && b.current().reader.is_some() == entering
                        && b.current().view.is_none()
                        && b.current().home(),
                    "alternância de leitura na página inicial",
                )?;
            }
            b.command(2)
        })?;
        println!(
            "Leitor em Rust, pintura, foco, Enter, âncora, retorno, alternância e bloqueio na privada confirmados."
        );
        Ok(())
    }

    fn test_routing(&self) -> Result<()> {
        // The reader rejects .invalid, including our other offline fixtures.
        // WebResourceRequested serves both example.org pages entirely in memory.
        self.navigate("https://example.org/blog/one")?;
        self.eval(
            "window.draft = document.body.appendChild(document.createElement('textarea')); \
             window.draft.value = 'Rascunho'; true",
        )?;
        self.ui(|b| {
            let id = b.current().id;
            for (enter, exit) in [(38, 38), (38, 39), (39, 38), (39, 39)] {
                ensure(b.current().can_read(), "botão de leitura indisponível")?;
                b.command(enter)?;
                let title = b.current().title.clone();
                b.message(Msg::Title(id, "Segundo plano".into()))?;
                b.message(Msg::Open(id, "https://example.org/blog/popup".into()))?;
                ensure(
                    b.tabs.len() == 1
                        && b.current().id == id
                        && b.current().reader.is_some()
                        && b.current().title == title
                        && b.current().url == "https://example.org/blog/one",
                    "o leitor não reutilizou o endereço da aba",
                )?;
                b.command(exit)?;
                ensure(
                    b.tabs.len() == 1
                        && b.current().id == id
                        && b.current().reader.is_none()
                        && b.current().view.is_some()
                        && !b.current().loading
                        && b.current().title.as_ref() == "Segundo plano"
                        && b.current().url == "https://example.org/blog/one",
                    "retorno ao site na mesma aba",
                )?;
            }
            b.message(Msg::Title(id, "Fixture".into()))?;
            Self::check_viewport(b)
        })?;
        self.until("retomada após leitura", |b| {
            b.current().sleep == Sleep::Awake
        })?;
        self.eval("window.draft.isConnected && window.draft.value === 'Rascunho'")?;
        self.ui(|b| {
            ensure(
                b.reading_choice() == Some(("example.org".into(), false)),
                "preferência inicial",
            )?;
            b.command(54)?;
            ensure(
                b.current().view.is_some() && b.current().reader.is_none(),
                "preferência substituiu uma página aberta",
            )?;
            b.command(22)
        })?;
        self.navigate("https://example.org/blog/private")?;
        self.ui(|b| {
            ensure(
                b.current().private
                    && b.current().view.is_some()
                    && b.current().reader.is_none()
                    && b.reading_choice().is_none(),
                "a preferência comum afetou a navegação privada",
            )?;
            b.close(1)
        })?;
        self.navigate("https://example.org/blog/another")?;
        self.ui(|b| {
            ensure(
                b.current().view.is_some() && b.current().reader.is_none(),
                "roteamento dentro de uma página já aberta",
            )?;
            b.queue_tab("https://example.org/blog/two", false)?;
            ensure(
                b.tabs[1].queued.is_some() && b.tabs[1].reader.is_none(),
                "roteamento antecipado",
            )?;
            b.select(1)?;
            // The offline harness refuses all reader network requests.
            ensure(
                b.current().reader.as_ref().is_some_and(|r| r.automatic)
                    && b.current().view.is_none()
                    && b.tabs[0].view.is_some(),
                "artigo em espera não foi roteado",
            )?;
            b.command(1)?;
            ensure(
                b.current().home() && b.current().reader.is_none(),
                "Ctrl+T após leitura automática",
            )?;
            b.command(1000)?;
            ensure(b.active == 0, "Ctrl+1")?;
            b.command(55)?;
            ensure(b.active == 2, "Ctrl+9")?;
            b.close(2)?;
            let id = b.current().id;
            b.command(39)?;
            ensure(
                b.tabs.len() == 2 && b.current().id == id && b.current().reader.is_none(),
                "F9 abriu outra aba após a leitura automática",
            )
        })?;
        self.until("F9 em site preferido", |b| {
            b.active == 1
                && !b.current().loading
                && b.current().view.is_some()
                && b.current().title.as_ref() == "Fixture"
        })?;
        self.ui(|b| {
            ensure(
                b.current().url == "https://example.org/blog/two",
                "F9 abriu outro destino",
            )?;
            b.command(54)?;
            ensure(
                b.reading_choice() == Some(("example.org".into(), false)),
                "preferência persistiu",
            )?;
            let id = b.current().id;
            b.command(38)?;
            ensure(
                b.current().reader.is_some(),
                "leitor antes de abrir favorito",
            )?;
            b.open_destination(url::Url::parse("https://example.org/blog/one")?)?;
            ensure(
                b.current().id == id && b.current().reader.is_none() && b.tabs.len() == 2,
                "favorito ficou oculto sob o leitor",
            )
        })?;
        self.until("favorito visível na mesma aba", |b| {
            b.current().url == "https://example.org/blog/one"
                && b.current().visible
                && !b.current().loading
        })?;
        self.ui(|b| b.close(1))?;
        self.eval("window.control===true")?;
        println!(
            "Preferência por site, espera, preservação da aba original, Ctrl+T e F9 confirmados."
        );
        Ok(())
    }

    fn suspend_and_resume(&self, visible: bool) -> Result<()> {
        self.navigate("https://fixture.invalid/resume")?;
        // Only the driver sets the draft and the in-memory marker. A reload
        // that restores form values and scroll position still loses the marker.
        self.eval(
            r#"(() => {
            const field = document.querySelector('form textarea');
            if (!field || field.value !== '') return false;
            field.value = 'Rascunho sem envio';
            window.vhState = { field, revision: 41 };
            window.scrollTo(0, 896);
            return field.value !== field.defaultValue && Math.abs(scrollY - 896) < 1;
        })()"#,
        )?;
        let id = self.ui(|b| {
            ensure(
                b.tabs.len() == 1 && !b.current().private,
                "aba de teste da suspensão",
            )?;
            b.add()?;
            let id = b.tabs[0].id;
            let title = b.tabs[0].title.to_string();
            b.message(Msg::Title(id, "Atualizada em segundo plano".into()))?;
            ensure(
                b.tabs[0].title.as_ref() == "Atualizada em segundo plano"
                    && b.shell.tab_matches(0, &b.tabs[0])
                    && b.shell.tab_matches(1, &b.tabs[1])
                    && b.active == 1
                    && b.current().home(),
                "título em segundo plano não refletido na barra",
            )?;
            b.message(Msg::Title(id, title))?;
            let tab = &mut b.tabs[0];
            ensure(
                tab.can_sleep(b.active == 0) && tab.sleep == Sleep::Awake,
                "aba não elegível para suspensão",
            )?;
            web::suspend(tab.view.as_ref().ok_or("WebView ausente")?, tab.id)?;
            tab.sleep = Sleep::Pending;
            Ok(tab.id)
        })?;
        self.until("prazo da suspensão", |b| !b.tabs[0].sleep.pending())?;
        let resumed = self.ui(move |b| {
            let tab = &b.tabs[0];
            ensure(
                tab.id == id && tab.sleep == Sleep::Sleeping && b.shell.tab_matches(0, tab),
                "suspensão não confirmada",
            )?;
            ensure(
                is_suspended(tab.view.as_ref().ok_or("WebView ausente")?)?,
                "WebView ainda ativa",
            )?;
            let active = b.current().id;
            b.arrange(id, active, 3)?;
            ensure(
                b.active == 0
                    && b.current().id == active
                    && b.tabs[1].id == id
                    && b.shell.tab_matches(1, &b.tabs[1])
                    && is_suspended(b.tabs[1].view.as_ref().ok_or("WebView movida ausente")?)?,
                "mover a aba suspensa sem acordar",
            )?;
            let group = crate::tabs::Group::new(1, "Páginas", 1, false)?;
            b.tabs[0].group = Some(group);
            b.arrange(id, active, 4)?;
            b.arrange(active, 0, 1)?;
            ensure(
                b.current().id == active
                    && b.tabs[1].group.as_ref().is_some_and(|g| g.collapsed)
                    && is_suspended(b.tabs[1].view.as_ref().ok_or("WebView agrupada ausente")?)?,
                "recolher grupo sem alterar a suspensão",
            )?;
            b.tab_action(0, 74)?;
            b.command(70)?;
            ensure(
                b.active == 1 && b.current().id == active && b.tabs[0].id == id,
                "mover a aba pelo teclado",
            )?;
            let start = Instant::now();
            b.close(b.active)?;
            let tab = b.current();
            ensure(
                tab.id == id
                    && tab.visible
                    && tab.sleep == Sleep::Awake
                    && b.shell.tab_matches(0, tab),
                "aba não retomada",
            )?;
            ensure(
                !is_suspended(tab.view.as_ref().ok_or("WebView ausente")?)?,
                "WebView ainda suspensa",
            )?;
            Ok(start)
        })?;
        if visible {
            // A hidden window is allowed to throttle or skip animation frames.
            // Two callbacks check the renderer beyond a synchronous Resume().
            self.eval(
                r#"(() => {
                    window.vhState.painted = false;
                    requestAnimationFrame(() => requestAnimationFrame(() => {
                        window.vhState.painted = !document.hidden;
                    }));
                    return true;
                })()"#,
            )?;
            while !self.evaluate("window.vhState?.painted === true")? {
                ensure(
                    resumed.elapsed() < Duration::from_secs(4),
                    "quadros após a retomada",
                )?;
                thread::sleep(Duration::from_millis(5));
            }
            println!(
                "Dois callbacks de animação após retomar a página de teste em {} ms.",
                resumed.elapsed().as_millis()
            );
        }
        ensure(
            self.evaluate(
                "document.querySelector('form textarea')?.value === 'Rascunho sem envio'",
            )?,
            "rascunho perdido na retomada",
        )?;
        ensure(
            self.evaluate(
                "window.vhState?.field === document.querySelector('form textarea') \
                 && ++window.vhState.revision === 42",
            )?,
            "estado JavaScript perdido na retomada",
        )?;
        ensure(
            self.evaluate("Math.abs(window.scrollY - 896) < 1")?,
            "rolagem perdida na retomada",
        )?;
        println!("Suspensão e retomada com rascunho, estado JavaScript e rolagem preservados.");
        self.ui(|b| {
            b.add()?;
            let tab = &mut b.tabs[0];
            web::suspend(tab.view.as_ref().ok_or("WebView ausente")?, tab.id)?;
            tab.sleep = Sleep::Pending;
            // Two selections before the posted completion can run.
            b.select(0)?;
            b.select(1)
        })?;
        self.until("resposta após troca rápida", |b| {
            !b.tabs[0].sleep.pending()
        })?;
        self.ui(|b| {
            let tab = &b.tabs[0];
            let actual = is_suspended(tab.view.as_ref().ok_or("WebView ausente")?)?;
            ensure(
                tab.sleep.asleep() == actual && b.shell.tab_matches(0, tab),
                "estado de suspensão divergente após troca rápida",
            )?;
            ensure(!actual, "suspensão antiga ignorou o novo acesso à aba")?;
            b.close(1)
        })?;
        self.eval("window.vhState?.revision === 42")?;
        println!("Troca rápida durante suspensão confirmada.");
        Ok(())
    }

    fn youtube_ads(&self) -> Result<()> {
        self.navigate("https://fixture.invalid/watch")?;
        self.eval("window.beforePlayer && window.ytInitialPlayerResponse.adSlots.length === 1")?;
        self.navigate("https://www.youtube.com/watch?v=test")?;
        ensure(self.evaluate("!window.beforePlayer && !ytInitialPlayerResponse.adSlots && !ytInitialPlayerResponse.playerAds && ytInitialPlayerResponse.captions.track==='pt' && ytInitialPlayerResponse.streamingData.formats[0]===1")?,
            "anúncio inicial do player ou conteúdo alterado")?;
        self.eval("nextVideo(); true")?;
        let until = Instant::now() + Duration::from_secs(5);
        while !self.evaluate("window.result === true")? {
            ensure(
                Instant::now() < until,
                "anúncio na troca de vídeo via fetch ou XHR",
            )?;
            thread::sleep(Duration::from_millis(40));
        }
        self.eval(r#"(() => {
            const player = document.querySelector('#movie_player');
            const video = player.querySelector('video'), button = player.querySelector('button');
            const tick = () => video.dispatchEvent(new Event('timeupdate'));
            button.disabled = false; tick();
            button.disabled = true; player.classList.add('ad-showing'); tick();
            if (skips) return false;
            button.disabled = false; tick(); tick();
            player.classList.remove('ad-showing'); tick();
            player.classList.add('ad-showing'); tick();
            if (skips !== 2) return false;
            button.hidden = true; tick();
            button.hidden = false; button.setAttribute('aria-disabled','true'); tick();
            if (skips !== 2) return false;
            button.removeAttribute('aria-disabled'); tick(); tick();
            return skips === 3 && video.currentTime === 0 && video.playbackRate === 1 && !video.muted;
        })()"#)?;
        self.eval(
            r#"(() => {
            const player = document.querySelector('#movie_player');
            const video = player.querySelector('video'), button = player.querySelector('button');
            const stale = button.cloneNode(true);
            stale.hidden = true;
            stale.onclick = () => ++window.wrongButton;
            window.wrongButton = 0;
            button.before(stale);
            for (let ad = 1; ad <= 2; ad++) {
                for (const type of ['loadstart', 'loadedmetadata', 'playing', 'timeupdate'])
                    video.dispatchEvent(new Event(type));
                if (skips !== 3 + ad || wrongButton) return false;
            }
            button.disabled = true;
            video.dispatchEvent(new Event('waiting'));
            video.dispatchEvent(new Event('timeupdate'));
            button.disabled = false;
            return video.currentTime === 0 && video.playbackRate === 1 && !video.muted;
        })()"#,
        )?;
        self.eval("skips === 6 && wrongButton === 0")?;
        for paused in [true, false, true] {
            self.eval("window.oldPlayer = true; true")?;
            self.command(27)?;
            let deadline = Instant::now() + Duration::from_secs(6);
            while !self.evaluate("!window.oldPlayer && window.control === true && document.readyState === 'complete'")? {
                ensure(Instant::now() < deadline, "recarregar player")?;
                thread::sleep(Duration::from_millis(65));
            }
            ensure(
                self.evaluate("window.beforePlayer === true")? == paused,
                "pausa da proteção no player",
            )?;
        }
        self.navigate("https://fixture.invalid/watch")?;
        self.eval("window.beforePlayer === true")?;
        self.navigate("https://www.youtube.com/watch?v=test")?;
        self.eval("window.beforePlayer === false")?;
        self.command(1)?;
        self.command(2000)?;
        println!(
            "Player local: início, troca via fetch/XHR, intervalos consecutivos, pausa, retomada e mudança de origem confirmados."
        );
        Ok(())
    }
    fn chrome_offer(&self) -> Result<()> {
        // Each navigation is intercepted in memory by fixture(), with external
        // resolution disabled for the entire --self-test browser.
        for (url, hide) in [
            ("https://fixture.invalid/offer", false),
            ("https://www.google.com/chrome/", false),
            ("https://www.google.com.br/", true),
            ("https://ogs.google.com/widget/callout", true),
            ("https://www.google.com/search?q=chrome", true),
        ] {
            self.ui(move |b| b.navigate(url))?;
            self.until("oferta de teste", |b| {
                !b.current().loading && b.current().title.as_ref() == "Verificação local de ofertas"
            })?;
            self.eval(r#"['login','consent','results','other'].every(id=>document.getElementById(id).getClientRects().length>0)
                && document.querySelector('#reports').checked && !window.choices"#)?;
            ensure(
                self.evaluate(
                    "getComputedStyle(document.querySelector('#card')).display==='none'",
                )? == hide,
                "oferta principal ocultada no domínio errado ou ainda visível",
            )?;
            ensure(
                self.evaluate(
                    "getComputedStyle(document.querySelector('#nestedOffer')).display==='none'",
                )? == hide,
                "o cartão da oferta com botões agrupados deve desaparecer por inteiro",
            )?;
            self.eval(
                r#"(() => {
                const box = document.querySelector('#stagedOffer');
                if (!box.getClientRects().length) return false;
                const action = document.createElement('button');
                action.textContent = 'Baixe o Chrome';
                box.append(action);
                return true;
            })()"#,
            )?;
            ensure(
                self.evaluate(
                    "getComputedStyle(document.querySelector('#stagedOffer')).display==='none'",
                )? == hide,
                "oferta com o segundo botão inserido mais tarde",
            )?;
            self.eval("!window.choices && document.getElementById('nestedReports').checked")?;
            self.eval(r#"(() => {
                const e = document.createElement('div');
                e.id = 'lateOffer';
                e.innerHTML = '<h2>Use Chrome, the browser built by Google</h2><button>Don’t use Chrome</button><a href="/chrome/">Download Chrome</a>';
                document.body.append(e);
                return true;
            })()"#)?;
            ensure(
                self.evaluate(
                    "getComputedStyle(document.querySelector('#lateOffer')).display==='none'",
                )? == hide,
                "variante tardia da oferta",
            )?;
            self.eval("!window.choices && document.getElementById('reports').checked")?;
            if hide {
                self.eval(r#"(() => {
                    const d = document.createElement('dialog');
                    d.id = 'modalOffer';
                    d.innerHTML = '<p>Use o Chrome, o navegador desenvolvido pelo Google</p><button>Não usar o Chrome</button><button>Baixe o Chrome</button>';
                    document.body.append(d);
                    d.showModal();
                    return true;
                })()"#)?;
                self.eval("!document.querySelector('#modalOffer:modal') && !window.choices")?;
            }
        }
        self.command(1)?;
        self.command(2000)?;
        println!(
            "Oferta do Chrome em português e inglês oculta, sem cliques, com login, consentimento e resultados preservados."
        );
        Ok(())
    }
    fn ad_protection(&self) -> Result<()> {
        let before = self.ui(|b| Ok(b.current().page.blocked()))?;
        self.eval(r#"(() => {
            window.vhFailures = 0;
            for (const src of ['/js/prebid-bundle.min.js', '/assets/adsbygoogle.min.js', '/js/prebid.js',
                               '/wp-content/plugins/adsanity/js/display.js', '/js/chart-runtime.js']) {
                const s = document.createElement('script');
                s.src = src;
                s.onerror = () => ++window.vhFailures;
                document.head.append(s);
            }
            return true;
        })()"#)?;
        self.until("bloqueio de anúncios locais", move |b| {
            b.current().page.blocked() >= before + 4
        })?;
        let end = Instant::now() + Duration::from_secs(5);
        while !self.evaluate(
            "window.vhFailures === 4 && window.chartReady === true && !window.adExecuted",
        )? {
            ensure(Instant::now() < end, "controle legítimo ou anúncio local")?;
            thread::sleep(Duration::from_millis(60));
        }
        // Add slots after the initial CSS has arrived. No polling in the page.
        self.eval(r#"(() => {
            const box = document.createElement('section');
            box.id = 'vh-test-slots';
            box.innerHTML = '<div id="div-gpt-ad-123"></div><div class="bloco-publicidade"></div><div id="editorial" class="sponsored">Notícia</div><div class="sponsored"></div><div class="ad-unit"></div>' +
                '<ins data-ad-status="unfilled" data-ad-slot="123"></ins><div data-ad-status="unfilled">Artigo</div>';
            document.body.append(box);
            return true;
        })()"#)?;
        while !self.evaluate(
            r#"(() => {
            const [a,b,c,d,e,f,g] = document.getElementById('vh-test-slots').children;
            return [a,b,d,e,f].every(el => getComputedStyle(el).display === 'none') &&
                g.getClientRects().length > 0 &&
                getComputedStyle(c).display !== 'none' && c.getClientRects().length > 0;
        })()"#,
        )? {
            ensure(
                Instant::now() < end,
                "ocultação indevida ou slot de anúncio visível",
            )?;
            thread::sleep(Duration::from_millis(60));
        }
        self.eval("document.getElementById('vh-test-slots').remove();true")?;
        println!(
            "Quatro scripts de anúncio e cinco espaços bloqueados, conteúdo e script legítimos preservados."
        );
        Ok(())
    }

    fn google_policy(&self) -> Result<()> {
        // No external DNS in --self-test. A second, offline WebView2 handler
        // returns executable data if a request slips past the real policy.
        self.ui(|b| {
            ensure(
                !b.current().private && !b.current().page.paused(),
                "aba de controle",
            )?;
            b.current().page.toggle();
            ensure(b.current().page.paused(), "pausa da lista")
        })?;
        let before = self.ui(|b| Ok(b.current().page.blocked()))?;
        self.eval(
            r#"(() => {
            const s = document.createElement('script');
            s.src = 'https://www.google-analytics.com/vectra-offline.js';
            s.onerror = () => window.googleRefused = true;
            document.head.append(s);
            return true;
        })()"#,
        )?;
        self.until("recurso Google sem bloqueio", move |b| {
            b.current().page.blocked() > before
        })?;
        let end = Instant::now() + Duration::from_secs(3);
        while !self.evaluate("window.googleRefused === true && !window.unexpectedScript")? {
            ensure(
                Instant::now() < end,
                "recurso carregado com o adblock pausado",
            )?;
            thread::sleep(Duration::from_millis(60));
        }
        self.ui(|b| {
            b.current().page.toggle();
            ensure(!b.current().page.paused(), "restaurar proteção")
        })?;
        println!("Proteção Google confirmada sem rede, mesmo com a lista pausada.");
        Ok(())
    }

    fn visual_modes(&self) -> Result<()> {
        use crate::site_visual::Modes;
        let both = Modes {
            dark: true,
            modern: crate::site_visual::Modern::Manual,
        };
        self.navigate("https://fixture.invalid/visual")?;
        self.eval("window.originalFont=getComputedStyle(document.documentElement).fontFamily;document.querySelector('input').value='texto';true")?;
        self.ui(move |b| b.set_visual(both))?;
        self.eval("getComputedStyle(document.body).backgroundColor==='rgb(21, 24, 30)' && getComputedStyle(document.documentElement).fontFamily.includes('system-ui')")?;
        self.ui(|b| b.set_visual(Modes::default()))?;
        self.eval("document.querySelector('input').value==='texto' && getComputedStyle(document.documentElement).fontFamily===window.originalFont && getComputedStyle(document.body).backgroundColor==='rgb(255, 255, 255)'")?;
        self.ui(move |b| b.set_visual(both))?;
        self.navigate("https://fixture.invalid/visual?next")?;
        self.eval("getComputedStyle(document.body).backgroundColor==='rgb(21, 24, 30)' && getComputedStyle(document.documentElement).fontFamily.includes('system-ui')")?;
        self.ui(|b| b.set_visual(Modes::default()))?;
        let auto = Modes {
            modern: crate::site_visual::Modern::Automatic,
            dark: false,
        };
        self.ui(move |b| b.set_visual(auto))?;
        self.eval("!getComputedStyle(document.body).getPropertyValue('--vh-paper')")?;
        self.navigate("https://fixture.invalid/visual-article")?;
        self.eval("!!getComputedStyle(document.body).getPropertyValue('--vh-paper') && document.links.length===1")?;
        self.ui(move |b| b.set_visual(both))?;
        self.eval(
            "getComputedStyle(document.body).colorScheme==='dark' && document.links.length===1",
        )?;
        self.ui(|b| b.set_visual(Modes::default()))?;
        self.eval("!getComputedStyle(document.body).getPropertyValue('--vh-paper') && document.links.length===1")?;
        println!(
            "Visual dos sites: combinação, formulário, restauração, detecção e nova navegação confirmados."
        );
        Ok(())
    }
    fn late_filter(&self) -> Result<()> {
        // Create the slot only after DOMContentLoaded. The fixture's third-party
        // request was blocked, so one delayed generic pass should run.
        self.eval("setTimeout(()=>{const el=document.createElement('div');el.className='ad-unit';document.body.append(el)},250);true")?;
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.evaluate("(()=>{const el=document.querySelector('.ad-unit');return !!el && getComputedStyle(el).display==='none'})()")? {
            ensure(Instant::now()<deadline, "anúncio inserido após carregamento")?;
            thread::sleep(Duration::from_millis(90));
        }
        // Seeded CSS can hide the slot before the one-shot scan is due.
        self.until_for(
            "verificação cosmética contínua",
            deadline.saturating_duration_since(Instant::now()),
            |b| b.late_check().is_none(),
        )?;
        self.eval("getComputedStyle(document.querySelector('.ad-unit')).display==='none'")?;
        println!("Espaço de anúncio tardio ocultado sem verificação contínua.");
        Ok(())
    }
    fn private_account(&self, level: PrivateLevel) -> Result<()> {
        const ACCOUNT: &str = "https://fixture.invalid/account";
        let (id, previous) = self.ui(move |b| {
            let tab = b.current();
            ensure(tab.private, "conta fora da aba privada")?;
            ensure(
                tab.page.private_level() == level,
                "nível privado incorreto antes da navegação",
            )?;
            Ok((tab.id, tab.page.navigation_count()))
        })?;
        // All three navigations deliberately reuse the exact same URLs. A
        // new request alone does not prove the old document was replaced.
        self.eval("document.vhPrevious = true; document.vhPrevious === true")?;
        self.navigate(ACCOUNT)?;
        let blocked = self.ui(move |b| {
            let tab = b.current();
            ensure(
                tab.id == id && tab.private && tab.url == ACCOUNT,
                "aba ou destino da conta mudou",
            )?;
            ensure(
                tab.page.private_level() == level,
                "nível privado mudou durante a navegação",
            )?;
            ensure(
                tab.page.navigation_count() > previous && !tab.page.navigation.busy(),
                "navegação da conta não concluída",
            )?;
            Ok(tab.page.blocked())
        })?;
        let report = self.script_result(
            "[document.vhPrevious === undefined, document.images[0]?.complete, document.images[0]?.naturalWidth, typeof window.login]",
        )?;
        check_account(level, blocked, &report)
    }
    fn private_compatibility(&self) -> Result<()> {
        self.private_account(PrivateLevel::Balanced)?;
        self.command(61)?;
        self.command(62)?;
        self.command(11)?;
        self.private_account(PrivateLevel::Strict)?;
        self.eval("window.draft='kept'; window.draft==='kept'")?;
        self.command(61)?;
        self.command(64)?;
        self.command(11)?;
        ensure(
            self.evaluate("window.draft==='kept'")?,
            "recarga ao mudar de proteção",
        )?;
        self.private_account(PrivateLevel::Compatible)?;
        self.eval("navigator.globalPrivacyControl===true && !window.RTCPeerConnection")?;
        self.eval("login(); document.cookie==='session=active'")?;
        self.eval("document.forms[0].requestSubmit(); true")?;
        self.until("POST de saída da conta", |b| {
            b.current().url == "https://fixture.invalid/logout" && !b.current().loading
        })?;
        ensure(
            self.evaluate("window.signedOut===true && !document.cookie")?,
            "cabeçalhos do POST ou remoção do cookie ao sair",
        )?;
        self.command(61)?;
        self.command(62)?;
        self.command(11)?;
        self.navigate("https://fixture.invalid/two")?;
        self.eval("!window.cross && window.signals===true")?;
        println!(
            "Imagem, autenticação local, saída via POST e retorno ao modo estrito confirmados."
        );
        Ok(())
    }

    fn request_attachment(&self, private_root: PathBuf) -> Result<PathBuf> {
        let pending = self.ui(move |b| {
            let core = b.current().view.as_ref().ok_or("Perfil ausente")?.webview();
            let mut folder = PWSTR::null();
            // SAFETY: use the current profile on its own STA and take the COM string once.
            let path = unsafe {
                core.cast::<ICoreWebView2_13>()?
                    .Profile()?
                    .DefaultDownloadFolderPath(&mut folder)?;
                PathBuf::from(take_pwstr(folder))
            };
            ensure(
                path.starts_with(private_root) && path.ends_with("Data/Pending"),
                "destino privado fora da sessão",
            )?;
            Ok(path)
        })?;
        self.eval("document.getElementById('file').click();true")?;
        self.until("solicitação privada", |b| {
            b.downloads.count(b.scope()) == 1
        })?;
        // WebView2 can buffer all bytes before DownloadStarting. Only allow
        // its anonymous temporary file under the verified private profile.
        for entry in fs::read_dir(&pending)? {
            let entry = entry?;
            let name = entry.file_name();
            ensure(
                entry.file_type()?.is_file()
                    && name.to_str().is_some_and(|s| {
                        s.strip_suffix(".tmp").is_some_and(|id| {
                            id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
                        })
                    }),
                "nome final ou conteúdo inesperado antes da confirmação",
            )?;
        }
        self.command(24)?;
        Ok(pending)
    }
    fn expect_temporary_cleanup(dir: PathBuf) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(4);
        while fs::read_dir(&dir)?.next().is_some() {
            ensure(
                Instant::now() < deadline,
                "cópia residual na pasta de download da sessão",
            )?;
            thread::sleep(Duration::from_millis(60));
        }
        Ok(())
    }
    fn expire_attachment(&self, private_root: PathBuf) -> Result<()> {
        let pending = self.request_attachment(private_root)?;
        self.ui(|b| {
            let row = b
                .downloads
                .rows(b.scope())
                .pop()
                .ok_or("pedido para expirar")?;
            b.message(Msg::DownloadAction(row.id, true))?;
            ensure(
                b.panel == crate::Panel::Save(row.id),
                "painel privado antes do prazo",
            )?;
            let due = b
                .downloads
                .private_deadline()
                .ok_or("prazo de consentimento")?;
            ensure(
                b.progress_at == Some(due) && due > Instant::now(),
                "agendamento de expiração",
            )?;
            b.check_downloads_at(false, due - Duration::from_millis(1))?;
            ensure(b.downloads.pending(b.scope()), "expirou antes do prazo")?;
            b.check_downloads_at(false, due)?;
            ensure(
                b.panel == crate::Panel::Downloads
                    && !b.downloads.has_active(None)
                    && b.downloads
                        .rows(b.scope())
                        .iter()
                        .any(|r| r.detail.starts_with("Pedido expirado")),
                "pedido privado não expirou",
            )?;
            ensure(b.downloads.private_deadline().is_none(), "prazo órfão")
        })?;
        Self::expect_temporary_cleanup(pending)?;
        println!("Expiração do pedido e remoção do temporário antes de fechar a aba confirmadas.");
        Ok(())
    }
    fn private_attachment(&self, private_root: PathBuf) -> Result<()> {
        let pending = self.request_attachment(private_root)?;
        let path = std::env::temp_dir().join(format!("{}.txt", unique()?));
        let target = path.clone();
        self.ui(move |b| {
            ensure(
                b.downloads.rows(None).is_empty(),
                "solicitação privada em sessão normal",
            )?;
            let scope = b.scope();
            let row = b.downloads.rows(scope).pop().ok_or("arquivo ausente")?;
            ensure(
                row.pending && row.primary == "Salvar como…" && !target.exists(),
                "consentimento pendente",
            )?;
            ensure(
                b.downloads.save_confirmed(row.id, None, &target).is_err(),
                "aceitou troca de escopo",
            )?;
            b.message(Msg::DownloadAction(row.id, true))?;
            ensure(
                b.panel == crate::Panel::Save(row.id)
                    && b.shell.path().is_some_and(|s| s.ends_with(&row.name)),
                "escolha privada de destino",
            )?;
            b.shell.set_path(target.to_str().ok_or("pasta do teste")?)?;
            b.command(30)
        })?;
        self.until("fim do download privado", |b| !b.downloads.has_active(None))?;
        let row = self.ui(|b| {
            b.downloads
                .rows(b.scope())
                .pop()
                .ok_or("arquivo privado".into())
        })?;
        if row.progress != 100 {
            return Err(format!("transferência privada: {}", row.detail).into());
        }
        let bytes = fs::read(&path)?;
        fs::remove_file(path)?;
        ensure(bytes == ATTACHMENT, "dados do download privado")?;
        Self::expect_temporary_cleanup(pending)?;
        println!(
            "Consentimento, escopo, integridade e remoção do temporário após salvar confirmados."
        );
        Ok(())
    }
}

fn check_account(level: PrivateLevel, blocked: u32, report: &str) -> Result<()> {
    let (fresh, complete, width, login): (bool, bool, u32, &str) = serde_json::from_str(report)
        .map_err(|_| "documento da conta sem imagem ou resposta válida")?;
    ensure(fresh, "a conta ainda usa o documento anterior")?;
    ensure(complete, "imagem da conta ainda pendente")?;
    let (mode, expected_width, expected_login, minimum) = match level {
        PrivateLevel::Balanced => ("equilibrado", 16, "undefined", 1),
        PrivateLevel::Strict => ("estrito", 0, "undefined", 2),
        PrivateLevel::Compatible => ("compatível", 16, "function", 0),
    };
    // A missing resource alone is not evidence of a policy block.
    let reason = if width != expected_width {
        "imagem externa divergente"
    } else if login != expected_login {
        "script de login divergente"
    } else if blocked < minimum {
        "bloqueios insuficientes"
    } else {
        return Ok(());
    };
    Err(
        format!("{reason} no modo {mode} (largura={width}, login={login}, bloqueios={blocked})")
            .into(),
    )
}

fn is_suspended(view: &WebView) -> Result<bool> {
    let mut suspended = BOOL::default();
    // SAFETY: called inside Driver::ui on the owning STA with a live output.
    unsafe {
        view.webview()
            .cast::<ICoreWebView2_3>()?
            .IsSuspended(&mut suspended)?
    }
    Ok(suspended.as_bool())
}

const RESUME_PAGE: &[u8] = br#"<!doctype html><meta charset="utf-8"><title>Fixture</title>
<style>body{background:#101728;min-height:calc(100vh + 1800px)}</style>
<form autocomplete="off"><textarea name="draft"></textarea></form>
<script src="/control.js"></script>"#;
const PAGE: &[u8] = br#"<!doctype html><meta charset="utf-8"><title>Fixture</title>
<style>body{background:#101728;color:#c6d3f0;font:20px Segoe UI;margin:12%}</style>
VectraHorizon &middot; Teste local
<script src="/control.js"></script><script src="https://other.invalid/third.js"></script>
<a id="file" download="prova.txt" href="/file.txt">Arquivo</a>"#;
const ATTACHMENT: &[u8] = b"VectraHorizon offline fixture.\r\n";
pub fn fixture(view: &WebView) -> Result<()> {
    let core = view.webview();
    let env = view.environment();
    // SAFETY: test-only handler runs on this view's STA after the production
    // interceptor. Never overwrite an existing block response.
    unsafe {
        let handler = WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            if args.Response().is_ok() {
                return Ok(());
            }
            let request = args.Request()?;
            let mut uri = PWSTR::null();
            request.Uri(&mut uri)?;
            let url = take_pwstr(uri);
            // The local bridge rejects the reserved suffix before contacting WARP.
            if url.starts_with("http://127.0.0.1:") || url == "https://vectra-no-route.invalid/" {
                return Ok(());
            }
            let (body, headers) = fixture_response(&url, &request)?;
            let headers = HSTRING::from(format!(
                "{headers}\r\nContent-Length: {}\r\nCache-Control: no-store\r\n",
                body.len()
            ));
            let response = env.CreateWebResourceResponse(
                SHCreateMemStream(Some(body)).as_ref(),
                200,
                w!("OK"),
                &headers,
            )?;
            args.SetResponse(&response)
        }));
        core.add_WebResourceRequested(&handler, &mut 0)?;
    }
    Ok(())
}

fn fixture_response(
    url: &str,
    request: &ICoreWebView2WebResourceRequest,
) -> windows::core::Result<(&'static [u8], &'static str)> {
    const SCRIPT: &str = "Content-Type: application/javascript";
    const FILE: &str = "Content-Type: application/octet-stream\r\n\
        Content-Disposition: attachment; filename=\"prova.txt\"";
    match url {
        "https://example.org/blog/static"
        | "https://example.org/blog/static-one"
        | "https://example.org/blog/static-two"
        | "https://example.org/blog/static-three"
        | "https://example.org/blog/static-four"
        | "https://example.org/blog/static-five" => Ok((
            b"<!doctype html><title>Static</title><p>Margem</p>",
            "Content-Type: text/html",
        )),
        "https://www.youtube.com/watch?v=test" | "https://fixture.invalid/watch" => Ok((
            include_bytes!("selftest/youtube.html"),
            "Content-Type: text/html; charset=utf-8",
        )),
        "https://www.youtube.com/youtubei/v1/player?prettyPrint=false" => Ok((
            br#"{"videoDetails":{"videoId":"next"},"streamingData":{"formats":[1]},"adPlacements":[{}],"adSlots":[{}],"playerAds":[{}]}"#,
            "Content-Type: application/json",
        )),
        "https://www.youtube.com/watch?v=swap" => Ok((
            br#"[{"playerResponse":{"videoDetails":{"videoId":"next"},"streamingData":{"formats":[1]},"adSlots":[{}]},"comments":{"adSlots":["keep"]}}]"#,
            "Content-Type: application/json",
        )),
        "https://www.youtube.com/youtubei/v1/reel/reel_watch_sequence" => Ok((
            br#"{"entries":[{"command":{"reelWatchEndpoint":{"videoId":"first"}}},{"command":{"reelWatchEndpoint":{"adClientParams":{"isAd":true}}}},{"command":{"reelWatchEndpoint":{"videoId":"last","adClientParams":{"isAd":false}}}}]}"#,
            "Content-Type: application/json",
        )),
        "https://www.google.com.br/"
        | "https://ogs.google.com/widget/callout"
        | "https://www.google.com/chrome/"
        | "https://www.google.com/search?q=chrome"
        | "https://fixture.invalid/offer" => Ok((
            include_bytes!("selftest/offers.html"),
            "Content-Type: text/html; charset=utf-8",
        )),
        "https://fixture.invalid/resume" => {
            Ok((RESUME_PAGE, "Content-Type: text/html; charset=utf-8"))
        }
        "https://example.org/blog/wasm" => Ok((
            br#"<!doctype html><body><script>
                WebAssembly.instantiateStreaming(fetch('/state.wasm?v=1')).then(({instance}) => {
                    window.counter = instance.exports;
                    document.title = 'Wasm';
                });
            </script>"#,
            "Content-Type: text/html",
        )),
        "https://example.org/state.wasm?v=1" => Ok((
            include_bytes!("../tools/wasm/state.wasm"),
            "Content-Type: application/wasm",
        )),
        "https://example.org/blog/shared-memory" => Ok((
            PAGE,
            "Content-Type: text/html; charset=utf-8\r\nCross-Origin-Opener-Policy: same-origin\r\nCross-Origin-Embedder-Policy: require-corp",
        )),
        "https://example.org/control.js" => Ok((b"window.control=true", SCRIPT)),
        "https://fixture.invalid/js/prebid-bundle.min.js"
        | "https://fixture.invalid/js/prebid.js"
        | "https://fixture.invalid/assets/adsbygoogle.min.js"
        | "https://fixture.invalid/wp-content/plugins/adsanity/js/display.js" => {
            Ok((b"window.adExecuted=true", SCRIPT))
        }
        "https://fixture.invalid/js/chart-runtime.js" => Ok((b"window.chartReady=true", SCRIPT)),
        "https://www.google-analytics.com/vectra-offline.js" => {
            Ok((b"window.unexpectedScript=true", SCRIPT))
        }
        "https://fixture.invalid/control.js" => {
            // SAFETY: called synchronously from this request on the WebView STA.
            let signals = unsafe {
                let headers = request.Headers()?;
                let mut exists = BOOL::default();
                headers.Contains(w!("Referer"), &mut exists)?;
                let mut valid = !exists.as_bool();
                for name in [w!("Sec-GPC"), w!("DNT")] {
                    let mut value = PWSTR::null();
                    valid &=
                        headers.GetHeader(name, &mut value).is_ok() && take_pwstr(value) == "1";
                }
                valid
            };
            let script: &[u8] = if signals {
                b"window.control=true;window.signals=true"
            } else {
                b"window.control=true"
            };
            Ok((script, SCRIPT))
        }
        "https://other.invalid/third.js" => Ok((b"window.cross=true", SCRIPT)),
        "https://fixture.invalid/visual-article" => Ok((
            br#"<!doctype html><title>Fixture</title><script src="/control.js"></script>
            <body><h2>Material</h2><hr><p><a href="/control">Abrir</a></p>"#,
            "Content-Type: text/html; charset=utf-8",
        )),
        "https://fixture.invalid/visual" | "https://fixture.invalid/visual?next" => Ok((
            br#"<!doctype html><title>Fixture</title><script src="/control.js"></script>
            <body bgcolor="white"><p>Texto</p><input>"#,
            "Content-Type: text/html; charset=utf-8",
        )),
        "https://fixture.invalid/account" => Ok((
            br#"<!doctype html><title>Fixture</title><script src="/control.js"></script>
            <img src="https://other.invalid/avatar.svg">
            <script src="https://other.invalid/session.js"></script>
            <form method="post" action="/logout"></form>"#,
            "Content-Type: text/html",
        )),
        "https://other.invalid/avatar.svg" => Ok((
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"/>"#,
            "Content-Type: image/svg+xml",
        )),
        "https://other.invalid/session.js" => Ok((
            b"window.login=()=>{document.cookie='session=active; Path=/; Secure'}",
            SCRIPT,
        )),
        "https://fixture.invalid/logout" => {
            // Simulate a server requiring a same-origin Referer on form submissions.
            // SAFETY: the request is live on the WebView's STA throughout this callback.
            unsafe {
                let mut method = PWSTR::null();
                request.Method(&mut method)?;
                let headers = request.Headers()?;
                let mut valid = take_pwstr(method) == "POST";
                for (name, expected) in [
                    (w!("Referer"), "https://fixture.invalid/account"),
                    (w!("Sec-GPC"), "1"),
                    (w!("DNT"), "1"),
                ] {
                    let mut value = PWSTR::null();
                    valid &= headers.GetHeader(name, &mut value).is_ok()
                        && take_pwstr(value) == expected;
                }
                if valid {
                    return Ok((
                        b"<script>document.cookie='session=; Max-Age=0; Path=/; Secure'; window.signedOut=true</script>",
                        "Content-Type: text/html",
                    ));
                }
            }
            Ok((b"Invalid logout", "Content-Type: text/plain"))
        }
        "https://fixture.invalid/file.txt" => Ok((ATTACHMENT, FILE)),
        _ => Ok((PAGE, "Content-Type: text/html; charset=utf-8")),
    }
}

#[cfg(test)]
mod tests {
    use super::{PrivateLevel::*, check_account};

    #[test]
    fn account_requires_a_new_document_and_effective_blocks() {
        let strict = r#"[true,true,0,"undefined"]"#;
        assert!(check_account(Balanced, 1, r#"[true,true,16,"undefined"]"#).is_ok());
        assert!(check_account(Strict, 2, strict).is_ok());
        assert!(check_account(Compatible, 0, r#"[true,true,16,"function"]"#).is_ok());
        assert!(check_account(Strict, 1, strict).is_err());
        assert!(check_account(Strict, 2, r#"[false,true,0,"undefined"]"#).is_err());
        assert!(check_account(Strict, 2, r#"[true,false,0,"undefined"]"#).is_err());
        assert!(check_account(Strict, 2, "null").is_err());
    }

    #[test]
    fn account_distinguishes_image_reuse_from_login_execution() {
        let avatar = check_account(Strict, 1, r#"[true,true,16,"undefined"]"#).unwrap_err();
        let login = check_account(Strict, 1, r#"[true,true,0,"function"]"#).unwrap_err();
        assert!(avatar.to_string().contains("imagem externa"));
        assert!(login.to_string().contains("script de login"));
    }
}
