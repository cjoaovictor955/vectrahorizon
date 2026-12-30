use crate::{
    Msg, address,
    native::{post, shortcut},
    privacy,
};
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};
use tao::window::Window;
use webview2_com::{
    AcceleratorKeyPressedEventHandler, BasicAuthenticationRequestedEventHandler,
    BrowserProcessExitedEventHandler, ClientCertificateRequestedEventHandler,
    ContentLoadingEventHandler, ContextMenuRequestedEventHandler, CustomItemSelectedEventHandler,
    FocusChangedEventHandler, IsDocumentPlayingAudioChangedEventHandler,
    LaunchingExternalUriSchemeEventHandler, Microsoft::Web::WebView2::Win32::*,
    NavigationCompletedEventHandler, NavigationStartingEventHandler,
    NewWindowRequestedEventHandler, ProcessFailedEventHandler, SaveAsUIShowingEventHandler,
    SourceChangedEventHandler, TrySuspendCompletedHandler, ZoomFactorChangedEventHandler,
    take_pwstr,
};
use windows::Win32::UI::Input::KeyboardAndMouse::VK_RETURN;
use windows::core::{BOOL, Interface, PWSTR, w};
use wry::{
    PermissionResponse, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows,
    WebViewExtWindows,
};

#[derive(Clone, Copy, Default, PartialEq)]
enum Load {
    #[default]
    Idle,
    Requested,
    Started(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Failure {
    Browser,
    Renderer,
}

// Navigation IDs belong to a single WebView. Tao only carries a wakeup:
// the UI consumes the latest change from the still-attached controller.
#[derive(Default)]
pub(super) struct Navigation {
    state: Cell<Load>,
    change: Cell<Option<bool>>,
    process: Cell<u32>,
    failure: Cell<Option<Failure>>,
    refresh_title: Cell<bool>,
    defer_key: Cell<Option<Instant>>,
    zoom: Cell<u16>,
    player_pause: Cell<Option<String>>,
}

impl Navigation {
    fn clear_player_pause(&self, core: &ICoreWebView2) -> windows::core::Result<()> {
        if let Some(id) = self.player_pause.take() {
            // SAFETY: ID returned by this controller on the same UI thread.
            if let Err(error) = unsafe {
                core.RemoveScriptToExecuteOnDocumentCreated(&windows::core::HSTRING::from(&id))
            } {
                self.player_pause.set(Some(id));
                return Err(error);
            }
        }
        Ok(())
    }

    pub(super) fn zoom_percent(&self) -> u16 {
        match self.zoom.get() {
            0 => 100,
            n => n,
        }
    }

    fn read_zoom(
        &self,
        controller: &ICoreWebView2Controller,
        id: u64,
    ) -> windows::core::Result<()> {
        let mut factor = 1.0;
        // SAFETY: the controller and output are valid on the UI thread.
        unsafe {
            controller.ZoomFactor(&mut factor)?;
        }
        let percent = (factor * 100.0).round().clamp(1.0, 9999.0) as u16;
        if percent != self.zoom_percent() {
            self.zoom.set(percent);
            post(Msg::Zoom(id));
        }
        Ok(())
    }

    // The renderer can report the link after Ctrl has already been released.
    // Remember only this shortcut, never the key stream or any field value.
    fn consume_defer_key(&self, now: Instant) -> bool {
        self.defer_key
            .take()
            .is_some_and(|pressed| now.duration_since(pressed) < Duration::from_millis(350))
    }

    pub(super) fn process(&self) -> u32 {
        self.process.get()
    }

    fn failed(&self, kind: COREWEBVIEW2_PROCESS_FAILED_KIND) -> bool {
        let failure = match kind {
            COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED => Failure::Browser,
            COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED => Failure::Renderer,
            // GPU, utility and subframe failures are not fatal to this document.
            // Unresponsive renderers can also recover without losing input.
            _ => return false,
        };
        if self.failure.get() == Some(Failure::Browser) {
            return false;
        }
        self.state.set(Load::Idle);
        self.change.set(None);
        self.refresh_title.set(true);
        self.defer_key.set(None);
        self.failure.replace(Some(failure)).is_none()
    }

    pub(super) fn take_failure(&self) -> Option<Failure> {
        self.failure.take()
    }

    pub(super) fn request(&self) {
        self.defer_key.set(None);
        self.state.set(Load::Requested);
        self.change.set(None);
    }

    fn start(&self, id: u64) {
        self.defer_key.set(None);
        self.state.set(Load::Started(id));
        self.change.set(Some(true));
    }

    fn complete(&self, id: u64) -> bool {
        self.finish(Load::Started(id))
    }

    // A denied destination or same-document URL may never start a document.
    pub(super) fn finish_request(&self) -> bool {
        self.finish(Load::Requested)
    }

    fn finish(&self, expected: Load) -> bool {
        if self.state.get() != expected {
            return false;
        }
        self.state.set(Load::Idle);
        self.change.set(Some(false));
        true
    }

    pub(super) fn busy(&self) -> bool {
        self.state.get() != Load::Idle
    }

    pub(super) fn take_change(&self) -> Option<bool> {
        self.change.take()
    }
}

/// Closing a controller is asynchronous. A different proxy argument cannot
/// reuse its profile until WebView2 has released the user data folder.
pub(crate) struct Retiring {
    env: ICoreWebView2Environment5,
    token: i64,
    pub(crate) deadline: std::time::Instant,
    pub(crate) custom: bool,
}

impl Retiring {
    pub(crate) fn watch(view: &WebView, custom: bool) -> windows::core::Result<Self> {
        let env = view.environment().cast::<ICoreWebView2Environment5>()?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(6);
        let mut token = 0;
        // SAFETY: retain this STA environment until the asynchronous exit
        // notification. The closure captures neither the view nor the COM object.
        unsafe {
            env.add_BrowserProcessExited(
                &BrowserProcessExitedEventHandler::create(Box::new(move |_, _| {
                    post(Msg::ProfileReleased(deadline));
                    Ok(())
                })),
                &mut token,
            )?;
        }
        Ok(Self {
            env,
            token,
            deadline,
            custom,
        })
    }
}

impl Drop for Retiring {
    fn drop(&mut self) {
        // SAFETY: the token belongs to this retained environment on the same STA.
        unsafe {
            let _ = self.env.remove_BrowserProcessExited(self.token);
        }
    }
}

fn post_title(id: u64, text: &str) {
    let title = text
        .chars()
        .filter(|c| !c.is_control() && !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        .take(100)
        .collect();
    post(Msg::Title(id, title));
}

pub fn create(
    tab: &crate::Tab,
    window: &Window,
    ctx: &mut WebContext,
    shared: Option<&WebView>,
    session: Option<&mut privacy::Session>,
    bounds: wry::Rect,
    args: &str,
) -> crate::Result<WebView> {
    // Local AI projects use a disposable profile but remain observable to the test client.
    #[cfg(feature = "dev-mcp")]
    let private = session.is_some() && crate::mcp::ai_origin()?.is_none();
    #[cfg(not(feature = "dev-mcp"))]
    let private = session.is_some();
    let id = tab.id;
    let committed = Rc::clone(&tab.page);
    let builder = if private {
        WebViewBuilder::new()
    } else {
        WebViewBuilder::new_with_web_context(ctx)
    };
    // Wry 0.58 waits for one asynchronous WebView2 registration per script.
    // Register the normal tab's hooks together before the first navigation.
    // The guard checks window.top itself. A failed hook cannot skip the next
    // registration, and isolated profiles retain their own script boundaries.
    let site_hooks = concat!(
        include_str!("chrome_offer.js"),
        "\n",
        include_str!("shields/youtube.js")
    );
    let init = if session.is_some() {
        site_hooks.to_owned()
    } else {
        [
            "try {\n",
            site_hooks,
            "\n} finally { try {\n",
            include_str!("untouched.js"),
            "\n} finally {\n",
            include_str!("picture.js"),
            "\n}}",
        ]
        .concat()
    };
    let mut builder = builder
        // wry 0.58.2's defaults disable msSmartScreenProtection.
        .with_additional_browser_args(args)
        .with_bounds(bounds)
        .with_focused(false)
        .with_visible(false)
        .with_devtools(false)
        .with_general_autofill_enabled(false)
        .with_autoplay(false)
        .with_hotkeys_zoom(true)
        .with_initialization_script_for_main_only(init, false)
        .with_permission_handler(|_| PermissionResponse::Deny)
        .with_document_title_changed_handler(move |s| {
            if !private {
                post_title(id, &s);
            }
        });
    if let Some(s) = session.as_deref() {
        builder = s.configure(builder);
        if private {
            builder =
                builder.with_initialization_script_for_main_only(include_str!("private.js"), false);
        } else {
            builder =
                builder.with_initialization_script_for_main_only(include_str!("picture.js"), false);
        }
    } else {
        builder = builder.with_browser_extensions_enabled(true);
        if let Some(other) = shared {
            builder = builder.with_environment(other.environment())
        }
    }
    let view = builder.build_as_child(window)?;
    if let Some(s) = session {
        s.verify(&view)?
    }
    let core = view.webview();
    if !private {
        // Older runtimes can still display the page with the generic tab glyph.
        let _ = crate::favicon::watch(&core, tab);
    }
    // SAFETY: STA-only COM interfaces borrowed from this live view. WebView2
    // retains the handlers. They keep IDs or page state, never a view or a tab pointer.
    unsafe {
        let settings = core.Settings()?;
        if private || cfg!(feature = "dev-mcp") {
            settings.SetAreDefaultScriptDialogsEnabled(false)?;
            settings.SetAreDefaultContextMenusEnabled(false)?;
            settings.SetIsStatusBarEnabled(false)?;
            settings
                .cast::<ICoreWebView2Settings3>()?
                .SetAreBrowserAcceleratorKeysEnabled(false)?;
            settings
                .cast::<ICoreWebView2Settings7>()?
                .SetHiddenPdfToolbarItems(
                    COREWEBVIEW2_PDF_TOOLBAR_ITEMS_PRINT
                        | COREWEBVIEW2_PDF_TOOLBAR_ITEMS_SAVE
                        | COREWEBVIEW2_PDF_TOOLBAR_ITEMS_SAVE_AS
                        | COREWEBVIEW2_PDF_TOOLBAR_ITEMS_MORE_SETTINGS,
                )?;
        }
        settings.SetIsWebMessageEnabled(false)?;
        settings.SetAreHostObjectsAllowed(false)?;
        settings
            .cast::<ICoreWebView2Settings4>()?
            .SetIsPasswordAutosaveEnabled(false)?;
        settings
            .cast::<ICoreWebView2Settings8>()?
            .SetIsReputationCheckingRequired(true)?;
        let controller = view.controller();
        controller
            .cast::<ICoreWebView2Controller4>()?
            .SetAllowExternalDrop(false)?;
        let mut token = 0;
        let mut process = 0;
        core.BrowserProcessId(&mut process)?;
        if process == 0 {
            return Err("Identidade do navegador indisponível.".into());
        }
        let observed = Rc::clone(&tab.page);
        observed.navigation.process.set(process);
        core.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
                    args.ProcessFailedKind(&mut kind)?;
                    if observed.navigation.failed(kind) {
                        post(Msg::ProcessLost(id));
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;
        core.cast::<ICoreWebView2_18>()?
            .add_LaunchingExternalUriScheme(
                &LaunchingExternalUriSchemeEventHandler::create(Box::new(|_, args| {
                    if let Some(args) = args {
                        args.SetCancel(true)?
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        if private || cfg!(feature = "dev-mcp") {
            core.cast::<ICoreWebView2_25>()?.add_SaveAsUIShowing(
                &SaveAsUIShowingEventHandler::create(Box::new(|_, args| {
                    if let Some(args) = args {
                        args.SetCancel(true)?;
                        args.SetSuppressDefaultDialog(true)?;
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            core.cast::<ICoreWebView2_10>()?
                .add_BasicAuthenticationRequested(
                    &BasicAuthenticationRequestedEventHandler::create(Box::new(|_, args| {
                        if let Some(args) = args {
                            args.SetCancel(true)?
                        }
                        Ok(())
                    })),
                    &mut token,
                )?;
            core.cast::<ICoreWebView2_5>()?
                .add_ClientCertificateRequested(
                    &ClientCertificateRequestedEventHandler::create(Box::new(|_, args| {
                        if let Some(args) = args {
                            args.SetCancel(true)?;
                            args.SetHandled(true)?;
                        }
                        Ok(())
                    })),
                    &mut token,
                )?;
        }
        if private {
            core.cast::<ICoreWebView2_8>()?.SetIsMuted(true)?;
        } else {
            core.cast::<ICoreWebView2_11>()?.add_ContextMenuRequested(
                &ContextMenuRequestedEventHandler::create(Box::new(move |sender, args| {
                    let (Some(sender), Some(args)) = (sender, args) else {
                        return Ok(());
                    };
                    let target = args.ContextMenuTarget()?;
                    let mut link = BOOL::default();
                    target.HasLinkUri(&mut link)?;
                    if link.as_bool() {
                        let mut ptr = PWSTR::null();
                        target.LinkUri(&mut ptr)?;
                        let url = take_pwstr(ptr);
                        if url.len() <= 16384 && address::allowed(&url) {
                            let (item, _) = link_item(&sender, id, &url, LinkMode::Later)?;
                            let items = args.MenuItems()?;
                            let mut count = 0;
                            items.Count(&mut count)?;
                            items.InsertValueAtIndex(count.min(1), &item)?;
                            if url.starts_with("https://") && crate::reader::address(&url).is_ok() {
                                let (item, _) = link_item(&sender, id, &url, LinkMode::Read)?;
                                items.InsertValueAtIndex(count.min(1), &item)?;
                            }
                        }
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        }
        let starting = Rc::clone(&tab.page);
        // The builder creates a blank view. Apply the policy and track loading
        // in one handler before Tab::load, including policy checks on every hop.
        core.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |sender, args| {
                let Some(args) = args else { return Ok(()) };
                let mut cancelled = BOOL::default();
                let mut uri = PWSTR::null();
                let accepted = args.Cancel(&mut cancelled).is_ok()
                    && !cancelled.as_bool()
                    && args.Uri(&mut uri).is_ok()
                    && starting.start(take_pwstr(uri), private);
                if !accepted {
                    args.SetCancel(true)?;
                }
                if !starting.paused()
                    && let Some(core) = sender
                {
                    starting.navigation.clear_player_pause(&core)?;
                }
                let mut redirect = BOOL::default();
                args.IsRedirected(&mut redirect)?;
                if redirect.as_bool() {
                    return Ok(());
                }
                if accepted {
                    let mut navigation = 0;
                    args.NavigationId(&mut navigation)?;
                    starting.navigation.start(navigation);
                    post(Msg::Loading(id));
                } else if starting.navigation.finish_request() {
                    post(Msg::Loading(id));
                }
                Ok(())
            })),
            &mut token,
        )?;
        let completed = Rc::clone(&tab.page);
        core.add_NavigationCompleted(
            &NavigationCompletedEventHandler::create(Box::new(move |sender, args| {
                if let Some(args) = args {
                    let mut navigation = 0;
                    args.NavigationId(&mut navigation)?;
                    if completed.navigation.complete(navigation) {
                        post(Msg::Loading(id));
                        // The replacement renderer may reuse the old title. In
                        // that case WebView2 emits no DocumentTitleChanged.
                        if !private
                            && completed.navigation.refresh_title.take()
                            && let Some(core) = sender
                        {
                            let mut title = PWSTR::null();
                            core.DocumentTitle(&mut title)?;
                            post_title(id, &take_pwstr(title));
                        }
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;
        let document = committed.clone();
        core.add_ContentLoading(
            &ContentLoadingEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    let mut error = BOOL::default();
                    args.IsErrorPage(&mut error)?;
                    document.content_loading(error.as_bool());
                }
                Ok(())
            })),
            &mut token,
        )?;
        core.add_SourceChanged(
            &SourceChangedEventHandler::create(Box::new(move |sender, args| {
                if let Some(core) = sender {
                    let mut ptr = PWSTR::null();
                    core.Source(&mut ptr)?;
                    let source = take_pwstr(ptr);
                    committed.commit(&source);
                    post(Msg::Location(id, source));
                    if let Some(args) = args {
                        let mut new_document = BOOL::default();
                        args.IsNewDocument(&mut new_document)?;
                        if !new_document.as_bool() && committed.navigation.finish_request() {
                            post(Msg::Loading(id));
                        }
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;
        core.cast::<ICoreWebView2_8>()?
            .add_IsDocumentPlayingAudioChanged(
                &IsDocumentPlayingAudioChangedEventHandler::create(Box::new(move |sender, _| {
                    if let Some(core) = sender {
                        let mut audio = BOOL::default();
                        core.cast::<ICoreWebView2_8>()?
                            .IsDocumentPlayingAudio(&mut audio)?;
                        post(Msg::Audio(id, audio.as_bool()));
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        // Never delegate popups to an unmanaged external window.
        let popup = Rc::clone(&tab.page);
        core.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new(move |sender, args| {
                if let Some(args) = args {
                    args.SetHandled(true)?;
                    #[cfg(feature = "dev-mcp")]
                    if crate::mcp::ai_origin().is_ok_and(|origin| origin.is_some()) {
                        return Ok(());
                    }
                    let defer = !private
                        && (popup.navigation.consume_defer_key(Instant::now())
                            || crate::native::queue_modifier());
                    let mut initiated = BOOL::default();
                    args.IsUserInitiated(&mut initiated)?;
                    if initiated.as_bool() {
                        let mut ptr = PWSTR::null();
                        args.Uri(&mut ptr)?;
                        let url = take_pwstr(ptr);
                        if address::allowed(&url) && (!private || url.starts_with("https://")) {
                            // Keep the originating document active for Ctrl+click.
                            // The same source and privacy checks as the context
                            // menu run again before allocating a tab in Rust.
                            if defer {
                                if let Some(sender) = sender {
                                    let mut ptr = PWSTR::null();
                                    sender.Source(&mut ptr)?;
                                    post(Msg::LinkMenu {
                                        tab: id,
                                        source: take_pwstr(ptr),
                                        target: url,
                                        mode: LinkMode::Later,
                                    });
                                }
                            } else {
                                post(Msg::Open(id, url))
                            }
                        }
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;
        let page = Rc::clone(&tab.page);
        controller.add_ZoomFactorChanged(
            &ZoomFactorChangedEventHandler::create(Box::new(move |sender, _| {
                if let Some(controller) = sender {
                    page.navigation.read_zoom(&controller, id)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        tab.page.navigation.read_zoom(&controller, id)?;
        controller.add_GotFocus(
            &FocusChangedEventHandler::create(Box::new(move |_, _| {
                post(Msg::PaneFocused(id));
                Ok(())
            })),
            &mut token,
        )?;
        let keys = Rc::clone(&tab.page);
        controller.add_AcceleratorKeyPressed(
            &AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    let mut kind = COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN;
                    args.KeyEventKind(&mut kind)?;
                    if matches!(
                        kind,
                        COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
                            | COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN
                    ) {
                        let mut key = 0;
                        args.VirtualKey(&mut key)?;
                        if !private {
                            keys.navigation.defer_key.set(
                                (key == u32::from(VK_RETURN.0) && crate::native::queue_modifier())
                                    .then(Instant::now),
                            );
                        }
                        let command = shortcut(key);
                        if command != 0 {
                            let mut status = COREWEBVIEW2_PHYSICAL_KEY_STATUS::default();
                            args.PhysicalKeyStatus(&mut status)?;
                            args.SetHandled(true)?;
                            // Holding Ctrl+W must not close the next tab as focus moves.
                            if !status.WasKeyDown.as_bool() {
                                post(Msg::Command(command))
                            }
                        }
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;
    }
    Ok(view)
}

#[derive(Debug, Copy, Clone)]
pub(super) enum LinkMode {
    Read,
    Later,
}

// The menu owns the command and an immutable destination. Never retain the
// view or a mutable "last hovered URL" in an asynchronous selection handler.
fn link_item(
    core: &ICoreWebView2,
    tab: u64,
    target: &str,
    mode: LinkMode,
) -> windows::core::Result<(
    ICoreWebView2ContextMenuItem,
    ICoreWebView2CustomItemSelectedEventHandler,
)> {
    // SAFETY: menu creation and dispatch live on the WebView's STA. The
    // sender is borrowed during the request. No navigation inside callbacks.
    unsafe {
        let mut ptr = PWSTR::null();
        core.Source(&mut ptr)?;
        let source = take_pwstr(ptr);
        let command = std::cell::Cell::new(Some(Msg::LinkMenu {
            tab,
            source,
            target: target.into(),
            mode,
        }));
        let environment = core
            .cast::<ICoreWebView2_2>()?
            .Environment()?
            .cast::<ICoreWebView2Environment9>()?;
        let item = environment.CreateContextMenuItem(
            match mode {
                LinkMode::Read => w!("Abrir link em Leitura leve (sem SmartScreen)"),
                LinkMode::Later => w!("Guardar link em aba de espera"),
            },
            None,
            COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND,
        )?;
        let mut token = 0;
        let handler = CustomItemSelectedEventHandler::create(Box::new(move |_, _| {
            if let Some(msg) = command.take() {
                post(msg)
            }
            Ok(())
        }));
        item.add_CustomItemSelected(&handler, &mut token)?;
        Ok((item, handler))
    }
}

#[cfg(feature = "dev-mcp")]
pub(super) fn check_link_item(view: &WebView, tab: u64, mode: LinkMode) -> crate::Result<()> {
    // Dev windows keep their default menus disabled. Check the real COM
    // command without activating or clicking a Windows context menu.
    let (item, handler) = link_item(&view.webview(), tab, "https://example.org/", mode)?;
    let mut label = PWSTR::null();
    // SAFETY: borrowed item on the UI thread, owned out-string transferred to Rust.
    unsafe {
        item.Label(&mut label)?;
        let expected = match mode {
            LinkMode::Read => "Leitura leve",
            LinkMode::Later => "em aba de espera",
        };
        if !take_pwstr(label).contains(expected) {
            return Err("Comando de link ausente".into());
        }
        // Call the registered handler twice: the command must be single-use.
        handler.Invoke(&item, None)?;
        handler.Invoke(&item, None)?;
    }
    Ok(())
}

pub(super) fn set_zoom(tab: &crate::Tab, scale: f64) -> crate::Result<()> {
    if let Some(view) = &tab.view {
        view.zoom(scale)?;
        // Programmatic changes need not raise ZoomFactorChanged.
        tab.page.navigation.read_zoom(&view.controller(), tab.id)?;
    }
    Ok(())
}

// A pause belongs to this controller and origin. Keep it out of cookies and
// page storage, and finish registering it before the bootstrap of the reload.
fn player_policy(tab: &crate::Tab, view: &WebView, pause: bool) -> crate::Result<()> {
    let Some(origin) = tab.page.player_origin() else {
        return Ok(());
    };
    let core = view.webview();
    if !pause {
        tab.page.navigation.clear_player_pause(&core)?;
        return Ok(());
    }
    let script = format!(
        "if(window===top && location.origin==='{origin}'){{window[Symbol.for('vh-pause-player')]=true;window.dispatchEvent(new Event('vh-pause-player'));}}"
    );
    let page = Rc::clone(&tab.page);
    webview2_com::AddScriptToExecuteOnDocumentCreatedCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| {
            let js = windows::core::HSTRING::from(script);
            // SAFETY: WebView2 retains the handler until completion on the UI thread.
            unsafe { core.AddScriptToExecuteOnDocumentCreated(&js, &handler) }.map_err(Into::into)
        }),
        Box::new(move |result, id| {
            result?;
            page.navigation.player_pause.set(Some(id));
            Ok(())
        }),
    )?;
    Ok(())
}

pub(super) fn toggle_lists(tab: &crate::Tab, view: &WebView) -> crate::Result<()> {
    let pause = !tab.page.paused();
    player_policy(tab, view, pause)?;
    tab.page.toggle();
    if let Err(error) = view.reload() {
        tab.page.toggle();
        player_policy(tab, view, !pause)?;
        return Err(error.into());
    }
    Ok(())
}

pub fn mute(view: &WebView, on: bool) -> windows::core::Result<()> {
    // SAFETY: private WebViews live on this STA for the duration of the call.
    unsafe { view.webview().cast::<ICoreWebView2_8>()?.SetIsMuted(on) }
}

pub fn stop(view: &WebView) -> windows::core::Result<()> {
    // SAFETY: invoked on the creating thread with a live WebView.
    unsafe { view.webview().Stop() }
}

pub fn renderer_sample(view: &WebView) -> Option<(u32, u64, u64)> {
    unsafe extern "C" {
        fn vh_renderer_sample(pid: u32, cpu: *mut u64) -> u64;
    }
    // SAFETY: all COM calls run on the controller's STA. The native helper
    // writes only the supplied counter and closes its read-only handle.
    unsafe {
        let infos = view
            .environment()
            .cast::<ICoreWebView2Environment8>()
            .ok()?
            .GetProcessInfos()
            .ok()?;
        let mut count = 0;
        infos.Count(&mut count).ok()?;
        let mut pid = 0;
        for i in 0..count {
            let item = infos.GetValueAtIndex(i).ok()?;
            let mut kind = COREWEBVIEW2_PROCESS_KIND_BROWSER;
            item.Kind(&mut kind).ok()?;
            if kind == COREWEBVIEW2_PROCESS_KIND_RENDERER {
                // Never attribute another renderer's burst to the current page.
                if pid != 0 {
                    return None;
                }
                item.ProcessId(&mut pid).ok()?;
            }
        }
        if pid <= 0 {
            return None;
        }
        let mut cpu = 0;
        let mb = vh_renderer_sample(pid as u32, &mut cpu);
        (mb > 0).then_some((pid as u32, mb, cpu))
    }
}

pub fn collect_idle(view: &WebView) {
    // SAFETY: one asynchronous call on the controller's STA. Unsupported
    // methods are optional. Never enable profiling or expose a debug port.
    unsafe {
        let _ = view.webview().CallDevToolsProtocolMethod(
            w!("HeapProfiler.collectGarbage"),
            w!("{}"),
            &webview2_com::CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| {
                Ok(())
            })),
        );
    }
}

pub fn memory_target(view: &WebView, low: bool) -> windows::core::Result<()> {
    let core = view.webview().cast::<ICoreWebView2_19>()?;
    let target = if low {
        COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
    } else {
        COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
    };
    // SAFETY: called on the owning STA only for an awake controller. The
    // caller restores NORMAL before the hidden-tab suspension policy can run.
    unsafe { core.SetMemoryUsageTargetLevel(target) }
}

#[cfg(feature = "dev-mcp")]
pub fn low_memory_target(view: &WebView) -> windows::core::Result<bool> {
    let mut target = COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL;
    // SAFETY: live controller on the UI thread and a valid stack out-parameter.
    unsafe {
        view.webview()
            .cast::<ICoreWebView2_19>()?
            .MemoryUsageTargetLevel(&mut target)?;
    }
    Ok(target == COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW)
}

pub fn resume(view: &WebView) -> windows::core::Result<()> {
    // SAFETY: Resume is idempotent on the live STA view.
    unsafe { view.webview().cast::<ICoreWebView2_3>()?.Resume() }
}

pub fn suspend(view: &WebView, id: u64) -> windows::core::Result<()> {
    let core = view.webview().cast::<ICoreWebView2_3>()?;
    // SAFETY: browser only calls this for an invisible view. No borrowed
    // state crosses this asynchronous boundary; deleted IDs are ignored.
    unsafe {
        core.TrySuspend(&TrySuspendCompletedHandler::create(Box::new(
            move |result, ok| {
                post(Msg::Suspended(id, result.is_ok() && ok));
                Ok(())
            },
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deferred_link_intent_expires_and_cannot_reach_a_new_document() {
        let nav = Navigation::default();
        let now = Instant::now();
        nav.defer_key.set(Some(now));
        assert!(nav.consume_defer_key(now + Duration::from_millis(20)));
        assert!(!nav.consume_defer_key(now + Duration::from_millis(21)));
        nav.defer_key.set(Some(now));
        assert!(!nav.consume_defer_key(now + Duration::from_millis(350)));
        nav.defer_key.set(Some(now));
        nav.start(10);
        assert!(!nav.consume_defer_key(now));
    }

    #[test]
    fn only_fatal_failures_interrupt_navigation_and_browser_exit_wins() {
        let nav = Navigation::default();
        nav.start(17);
        for kind in [
            COREWEBVIEW2_PROCESS_FAILED_KIND_GPU_PROCESS_EXITED,
            COREWEBVIEW2_PROCESS_FAILED_KIND_UTILITY_PROCESS_EXITED,
            COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED,
            COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE,
        ] {
            assert!(!nav.failed(kind));
            assert!(nav.busy());
            assert_eq!(nav.take_failure(), None);
        }
        assert!(nav.failed(COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED));
        assert!(!nav.complete(17));
        assert!(!nav.busy());
        assert_eq!(nav.take_change(), None);
        assert!(!nav.failed(COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED));
        assert!(!nav.failed(COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED));
        assert_eq!(nav.take_failure(), Some(Failure::Browser));
        assert_eq!(nav.take_failure(), None);
        assert!(nav.failed(COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED));
        assert_eq!(nav.take_failure(), Some(Failure::Renderer));
    }

    #[test]
    fn navigation_only_the_latest_document_can_finish_loading() {
        let nav = Navigation::default();
        nav.start(7);
        assert_eq!(nav.take_change(), Some(true));
        nav.start(8);
        assert!(!nav.complete(7));
        assert_eq!(nav.take_change(), Some(true));
        assert!(!nav.complete(7));
        assert_eq!(nav.take_change(), None);
        assert!(nav.complete(8));
        assert_eq!(nav.take_change(), Some(false));
        assert!(!nav.complete(8));
    }

    #[test]
    fn navigation_request_invalidates_queued_and_late_completions() {
        let nav = Navigation::default();
        nav.start(1);
        assert!(nav.complete(1));
        nav.request();
        assert_eq!(nav.take_change(), None);
        nav.start(2);
        nav.request();
        assert!(!nav.complete(2));
        assert!(nav.finish_request());
        assert_eq!(nav.take_change(), Some(false));
        nav.start(3);
        assert!(!nav.finish_request());
        assert_eq!(nav.take_change(), Some(true));
    }

    #[test]
    fn navigation_notifications_are_scoped_to_the_attached_controller() {
        let old = Navigation::default();
        old.start(1);
        let current = Navigation::default();
        current.start(1);
        assert_eq!(current.take_change(), Some(true));
        assert!(old.complete(1));
        assert_eq!(current.take_change(), None);
        assert!(current.complete(1));
        assert_eq!(current.take_change(), Some(false));
    }
}
