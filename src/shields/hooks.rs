use super::{
    CosmeticPlan, Decision, PageOrigin, Policy, PrivateLevel, Request, Service, network_prefix,
    parse_url, service::Shared,
};
use crate::{Msg, address, native::post};
use std::{
    cell::{Cell, RefCell},
    hash::{DefaultHasher, Hasher},
    rc::Rc,
    time::{Duration, Instant},
};
use url::{Origin, Url};
use webview2_com::{
    DOMContentLoadedEventHandler, ExecuteScriptCompletedHandler,
    Microsoft::Web::WebView2::Win32::*, WebResourceRequestedEventHandler, take_pwstr,
};
use windows::{
    Win32::UI::Shell::SHCreateMemStream,
    core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR, Result, w},
};
use wry::{WebView, WebViewExtWindows};

const LATE_DELAY: Duration = Duration::from_millis(1200);

#[derive(Default)]
pub struct Page {
    pub(crate) visual: Cell<crate::site_visual::Modes>,
    pub(crate) icon: crate::favicon::Icon,
    pub(crate) navigation: crate::web::Navigation,
    pub(crate) authorization: Cell<Option<crate::policy::Authorization>>,
    initial_get: Cell<bool>,
    requested_wasm: Cell<bool>,
    navigations: Cell<u32>,
    source: RefCell<PageOrigin>,
    private_level: Cell<PrivateLevel>,
    error_page: Cell<bool>,
    navigating: RefCell<String>,
    exception: RefCell<Option<Origin>>,
    blocked: Cell<u32>,
    updated: Cell<Option<Instant>>,
    late: Cell<Option<Instant>>,
    site_only: Cell<bool>,
    snapshot: Cell<Option<u64>>,
}
impl Page {
    pub fn private_level(&self) -> PrivateLevel {
        self.private_level.get()
    }
    pub fn set_private_level(&self, level: PrivateLevel) {
        self.private_level.set(level);
    }
    fn policy(&self, private: bool) -> Policy {
        if !private {
            Policy::Normal
        } else {
            match self.private_level() {
                PrivateLevel::Strict => Policy::Strict,
                PrivateLevel::Balanced => Policy::Balanced,
                PrivateLevel::Compatible => Policy::Compatible,
            }
        }
    }
    pub fn can_reopen(&self) -> bool {
        !self.requested_wasm.get() && self.can_reload_from_address()
    }
    pub(crate) fn can_reload_from_address(&self) -> bool {
        self.initial_get.get()
            && self.navigations.get() == 1
            && self.has_document()
            && self.navigating.borrow().is_empty()
            && !self.paused()
    }
    // A non-isolated module can keep its only state in globals or linear
    // memory. Remember the hint, never the URL. Suspending is still safe.
    fn note_fetch(&self, url: &str) {
        if !self.requested_wasm.get() && self.navigations.get() == 1 {
            let path = url.split(['?', '#']).next().unwrap_or_default();
            if path
                .as_bytes()
                .last_chunk::<5>()
                .is_some_and(|ext| ext.eq_ignore_ascii_case(b".wasm"))
            {
                self.requested_wasm.set(true);
            }
        }
    }
    pub(crate) fn content_loading(&self, error: bool) {
        self.error_page.set(error);
    }
    pub(crate) fn error_page(&self) -> bool {
        self.error_page.get()
    }
    pub(crate) fn navigation_count(&self) -> u32 {
        self.navigations.get()
    }
    pub fn has_document(&self) -> bool {
        // SourceChanged also fires for WebView2's own error pages. Keep the
        // origin for filtering, but don't cover an attachment prompt with
        // such a page when a retry succeeds as a download.
        !self.error_page() && !self.source.borrow().as_str().is_empty()
    }
    pub fn blocked(&self) -> u32 {
        self.blocked.get()
    }
    pub fn paused(&self) -> bool {
        self.exception.borrow().is_some()
    }
    pub(crate) fn player_origin(&self) -> Option<&'static str> {
        let current = self.source.borrow();
        [
            "https://www.youtube.com",
            "https://youtube.com",
            "https://m.youtube.com",
            "https://music.youtube.com",
            "https://www.youtube-nocookie.com",
        ]
        .into_iter()
        .find(|origin| *origin == current.as_str())
    }
    pub fn toggle(&self) {
        let next = if self.paused() {
            None
        } else {
            let current = self.source.borrow();
            let target = self.navigating.borrow();
            Url::parse(if current.as_str().is_empty() {
                &target
            } else {
                current.as_str()
            })
            .ok()
            .map(|url| url.origin())
        };
        self.exception.replace(next);
    }
    pub fn start(&self, url: String, private: bool) -> bool {
        #[cfg(feature = "dev-mcp")]
        if !crate::mcp::ai_allows(&url) {
            return false;
        }
        let Ok(target) = address::web_url(&url) else {
            return false;
        };
        if !crate::security::allows_page(&target)
            || (private && !url.starts_with("https://"))
            || crate::google::blocked_request(&url)
        {
            return false;
        }
        // An intermediate redirect may never be reported by SourceChanged.
        // Observe only accepted top-level navigations, never resource requests.
        if let Some(event) = crate::policy::Authorization::detect(&target) {
            self.authorization.set(Some(event));
        }
        if self.paused()
            && !self
                .exception
                .borrow()
                .as_ref()
                .is_some_and(|o| target.origin() == *o)
        {
            self.exception.replace(None);
        }
        // A redirect, a download or a cancelled navigation must not change
        // the first-party origin of the document that is still running.
        self.navigating.replace(url);
        self.navigations
            .set(self.navigations.get().saturating_add(1));
        self.initial_get.set(false);
        self.blocked.set(0);
        self.late.set(None);
        self.site_only.set(false);
        self.snapshot.set(None);
        self.updated.set(None);
        true
    }
    pub fn commit(&self, url: &str) {
        if let Ok(doc) = address::web_url(url) {
            let origin = doc.origin().ascii_serialization();
            if self.source.borrow().as_str() != origin {
                self.source.replace(PageOrigin::new(origin));
            }
            self.navigating.take();
        }
    }
    pub fn late_check(&self) -> Option<Instant> {
        self.late.get()
    }
    pub fn loaded(&self) {
        if self.late.get().is_some() {
            self.late.set(Some(Instant::now() + LATE_DELAY));
        }
    }
    fn increment(&self, id: u64) {
        // Only one extra scan after a block. No polling or permanent DOM
        // observer on clean pages, hidden views or suspended tabs.
        if self.blocked.get() == 0 && !self.site_only.get() {
            self.late.set(Some(Instant::now() + LATE_DELAY));
        }
        self.blocked.set(self.blocked.get().saturating_add(1));
        if self
            .updated
            .get()
            .is_none_or(|t| t.elapsed() >= Duration::from_millis(350))
        {
            self.updated.set(Some(Instant::now()));
            post(Msg::Blocked(id))
        }
    }
}

fn header(h: &ICoreWebView2HttpRequestHeaders, name: PCWSTR) -> Option<String> {
    // SAFETY: the getter transfers a CoTaskMem string on success.
    unsafe {
        let mut ptr = PWSTR::null();
        h.GetHeader(name, &mut ptr).ok()?;
        Some(take_pwstr(ptr))
    }
}
fn is_prefetch(purpose: &str) -> bool {
    purpose
        .split(';')
        .next()
        .is_some_and(|token| token.trim().eq_ignore_ascii_case("prefetch"))
}

fn kind(ctx: COREWEBVIEW2_WEB_RESOURCE_CONTEXT, main: bool) -> &'static str {
    match ctx {
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT if main => "document",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT => "subdocument",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE => "image",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET => "stylesheet",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT => "script",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT => "font",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA | COREWEBVIEW2_WEB_RESOURCE_CONTEXT_TEXT_TRACK => {
            "media"
        }
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_WEBSOCKET => "websocket",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_PING
        | COREWEBVIEW2_WEB_RESOURCE_CONTEXT_CSP_VIOLATION_REPORT => "ping",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST
        | COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH
        | COREWEBVIEW2_WEB_RESOURCE_CONTEXT_EVENT_SOURCE => "xmlhttprequest",
        _ => "other",
    }
}

// A top-level request supplies its own source. Resolve the host once, keeping
// the full URL for matching. A rewrite must still use the original source.
fn document_request(target: &str, source: &str, method: &str) -> Option<Request> {
    if target == source {
        let prefix = network_prefix(target);
        if prefix.len() < target.len()
            && let Some(parsed) = parse_url(prefix)
            && parsed.url == prefix
        {
            return Some(Request::preparsed(
                target,
                parsed.hostname(),
                parsed.hostname(),
                "document",
                false,
                method,
            ));
        }
    }
    Request::new(target, source, "document", method).ok()
}

fn check(
    args: &ICoreWebView2WebResourceRequestedEventArgs,
    page: &Page,
    private: bool,
    shared: &Shared,
    env: &ICoreWebView2Environment,
) -> Result<bool> {
    // SAFETY: all COM pointers belong to this STA request event; no interior
    // borrow of Page or the engine spans a call back into WebView2.
    unsafe {
        let request = args.Request()?;
        let mut ptr = PWSTR::null();
        request.Uri(&mut ptr)?;
        let url = take_pwstr(ptr);
        if url.starts_with("data:") || url.starts_with("blob:") || url.starts_with("about:") {
            return Ok(false);
        }
        // A site exception in adblock-rust cannot opt out of this policy.
        if crate::google::blocked_request(&url) {
            return reject(args, env).map(|()| true);
        }
        #[cfg(feature = "dev-mcp")]
        if matches!(url.split_once(':'), Some(("http" | "https", _)))
            && !crate::mcp::ai_allows(&url)
        {
            return reject(args, env).map(|()| true);
        }
        let mut source_kind = COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_NONE;
        args.cast::<ICoreWebView2WebResourceRequestedEventArgs2>()?
            .RequestedSourceKind(&mut source_kind)?;
        let worker = source_kind != COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_DOCUMENT;
        if !worker && !private && page.paused() {
            return Ok(false);
        }
        let mut ctx = COREWEBVIEW2_WEB_RESOURCE_CONTEXT_OTHER;
        args.ResourceContext(&mut ctx)?;
        let mut method = PWSTR::null();
        request.Method(&mut method)?;
        let method = take_pwstr(method);
        let mut main = ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT
            && !worker
            && page.navigating.borrow().split('#').next() == url.split('#').next();
        // Ordinary subresources need no header round trip across COM.
        let policy = page.policy(private);
        let mut referer = None;
        if private || worker || main {
            let h = request.Headers()?;
            if private {
                // Reject speculative requests identified by the runtime.
                // Ordinary private navigations keep their existing policy.
                if header(&h, w!("Sec-Purpose")).is_some_and(|s| is_prefetch(&s)) {
                    return reject(args, env).map(|()| true);
                }
                // Compatibility respects the browser's Referrer-Policy, including
                // a site's decision to send no referrer at all.
                if policy != Policy::Compatible {
                    let mut exists = BOOL::default();
                    h.Contains(w!("Referer"), &mut exists)?;
                    if exists.as_bool() {
                        h.RemoveHeader(w!("Referer"))?
                    }
                }
                h.SetHeader(w!("Sec-GPC"), w!("1"))?;
                h.SetHeader(w!("DNT"), w!("1"))?;
            } else if worker {
                referer = header(&h, w!("Referer"));
            }
            if main {
                main = !matches!(
                    header(&h, w!("Sec-Fetch-Dest")).as_deref(),
                    Some("iframe" | "frame" | "embed" | "object")
                );
            }
        }
        if main && !private {
            page.initial_get.set(method == "GET");
        }
        let decision = {
            let source = page.source.borrow();
            let kind = kind(ctx, main);
            shared.borrow().as_ref().map_or(Decision::Block, |rules| {
                if main {
                    rules.filter(&url, kind, &method, policy, |target| {
                        document_request(target, &url, &method)
                    })
                } else if worker && !private {
                    rules.decide(
                        &url,
                        referer.as_deref().unwrap_or(""),
                        kind,
                        &method,
                        policy,
                    )
                } else {
                    rules.filter(&url, kind, &method, policy, |target| {
                        source.request(target, kind, &method)
                    })
                }
            })
        };
        // The shared worker filter may belong to an unrelated tab. Only
        // document requests can be attributed to this controller.
        if !private
            && !worker
            && matches!(
                ctx,
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH
                    | COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST
            )
        {
            match &decision {
                Decision::Allow => page.note_fetch(&url),
                Decision::Rewrite(next) => page.note_fetch(next),
                Decision::Block | Decision::Replace(_) => {}
            }
        }
        match decision {
            Decision::Allow => Ok(false),
            Decision::Block => reject(args, env).map(|()| true),
            Decision::Replace(reply) => {
                let stream = SHCreateMemStream(Some(reply.body));
                let headers = HSTRING::from(format!(
                    "Cache-Control: no-store\r\nContent-Type: {}\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: default-src 'none'; sandbox\r\nAccess-Control-Allow-Origin: *\r\n",
                    reply.mime
                ));
                let response =
                    env.CreateWebResourceResponse(stream.as_ref(), 200, w!("OK"), &headers)?;
                args.SetResponse(&response)?;
                Ok(true)
            }
            Decision::Rewrite(next) => {
                request.SetUri(&HSTRING::from(next))?;
                Ok(false)
            }
        }
    }
}

fn reject(
    args: &ICoreWebView2WebResourceRequestedEventArgs,
    env: &ICoreWebView2Environment,
) -> Result<()> {
    // SAFETY: streams are copied from static bytes and retained by WebView2.
    unsafe {
        let mut ctx = COREWEBVIEW2_WEB_RESOURCE_CONTEXT_OTHER;
        let document = args.ResourceContext(&mut ctx).is_ok()
            && ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT;
        let stream = if document {
            SHCreateMemStream(Some(include_bytes!("blocked.html")))
        } else {
            None
        };
        let response = env.CreateWebResourceResponse(
            stream.as_ref(),
            403,
            w!("Blocked"),
            w!("Cache-Control: no-store\r\nContent-Type: text/html; charset=utf-8\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; sandbox\r\nX-Content-Type-Options: nosniff\r\n"),
        )?;
        args.SetResponse(&response)
    }
}

pub fn take_workers(view: &WebView) -> Result<()> {
    // The first normal tab owns this profile-wide subscription. Its successor
    // registers before that tab is dropped. Each private profile has one view.
    let kinds = COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_SERVICE_WORKER
        | COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_SHARED_WORKER;
    // SAFETY: live view, called on its STA before navigating or closing a peer.
    unsafe {
        view.webview()
            .cast::<ICoreWebView2_22>()?
            .AddWebResourceRequestedFilterWithRequestSourceKinds(
                w!("*"),
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                kinds,
            )
    }
}

impl Service {
    pub fn check_late_elements(&self, view: &WebView, page: &Rc<Page>) -> Result<()> {
        if page.late.take().is_some() && page.has_document() && !page.paused() {
            cosmetics(&view.webview(), page, &self.active, true)?;
        }
        Ok(())
    }
    pub fn attach(
        &self,
        view: &WebView,
        id: u64,
        page: &Rc<Page>,
        private: bool,
        workers: bool,
    ) -> Result<()> {
        let core = view.webview();
        let env = view.environment();
        let state = Rc::clone(page);
        let rules = Rc::clone(&self.active);
        let mut token = 0;
        // SAFETY: event sinks run on the creating STA. They retain no WebView,
        // Window or mutable browser references. The filter precedes navigation.
        unsafe {
            core.add_WebResourceRequested(
                &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                    if let Some(args) = args {
                        match check(&args, &state, private, &rules, &env) {
                            Ok(false) => {}
                            Ok(true) => state.increment(id),
                            Err(_) => {
                                reject(&args, &env).inspect_err(|_| post(Msg::FilterFault(id)))?;
                                state.increment(id);
                            }
                        }
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            core.cast::<ICoreWebView2_22>()?
                .AddWebResourceRequestedFilterWithRequestSourceKinds(
                    w!("*"),
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                    COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_DOCUMENT,
                )?;
            if workers {
                take_workers(view)?
            }
            let page = Rc::clone(page);
            let rules = Rc::clone(&self.active);
            core.cast::<ICoreWebView2_2>()?.add_DOMContentLoaded(
                &DOMContentLoadedEventHandler::create(Box::new(move |sender, _| {
                    if let Some(core) = sender {
                        let modes = page.visual.get();
                        if modes.enabled() && page.has_document() {
                            // Styling is optional. Never skip protection if the view is closing.
                            let _ = modes.on_document(&core);
                        }
                        if !page.paused() {
                            cosmetics(&core, &page, &rules, false)?
                        }
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        }
        Ok(())
    }
}

// No IPC bridge or page-provided command. A bounded snapshot selects generic
// rules. The reply contains CSS selector data only, encoded as a JSON string.
const SNAPSHOT: PCWSTR = include!(concat!(env!("OUT_DIR"), "/snapshot.rs"));

// Class tokens cannot contain a newline. The script excludes it from IDs.
// Decode two buffers instead of allocating a String per DOM token.
fn tokens(result: &str) -> [String; 2] {
    if result.len() > 512 * 1024 {
        return Default::default();
    }
    serde_json::from_str(result).unwrap_or_default()
}

fn cosmetics(core: &ICoreWebView2, page: &Rc<Page>, shared: &Shared, late: bool) -> Result<()> {
    // SAFETY: ExecuteScript completion owns its temporary core reference; no
    // long-lived event captures that reference. Navigation invalidates results.
    unsafe {
        let mut uri = PWSTR::null();
        core.Source(&mut uri)?;
        let url = take_pwstr(uri);
        if !address::allowed(&url) {
            return Ok(());
        }
        let (plan, owner) = {
            let active = shared.borrow();
            let Some(rules) = active.as_ref() else {
                return Ok(());
            };
            (rules.cosmetic_plan(&url), Rc::downgrade(rules))
        };
        let resources = match plan {
            CosmeticPlan::SiteOnly(css) => {
                // Site selectors also match future nodes. A generic-hide
                // exception needs neither a DOM snapshot nor a later scan.
                page.site_only.set(true);
                page.late.set(None);
                return apply_styles(core, &url, &css);
            }
            CosmeticPlan::Scan(resources) => resources,
        };
        let page = Rc::clone(page);
        let navigation = page.navigations.get();
        let rules = Rc::clone(shared);
        let doc = core.clone();
        core.ExecuteScript(
            SNAPSHOT,
            &ExecuteScriptCompletedHandler::create(Box::new(move |hr, result| {
                if hr.is_err() || page.paused() || page.navigations.get() != navigation {
                    return Ok(());
                }
                let mut uri = PWSTR::null();
                doc.Source(&mut uri)?;
                if url != take_pwstr(uri) {
                    return Ok(());
                }
                let mut hash = DefaultHasher::new();
                hash.write(result.as_bytes());
                let fingerprint = hash.finish();
                let previous = page.snapshot.replace(Some(fingerprint));
                if late && previous == Some(fingerprint) {
                    return Ok(());
                }
                let tokens = tokens(&result);
                let [classes, ids] = tokens.each_ref().map(|part| {
                    part.lines()
                        .take(2600)
                        .filter(|s| !s.is_empty() && s.len() <= 128)
                        .collect::<Vec<_>>()
                });
                let incremental = late && previous.is_some();
                let css = {
                    let active = rules.borrow();
                    let Some(current) = active.as_ref() else {
                        return Ok(());
                    };
                    if owner.ptr_eq(&Rc::downgrade(current)) {
                        current.styles(resources, &classes, &ids, incremental)
                    } else {
                        // A refresh may have changed the site's exceptions.
                        current.cosmetic(&url, &classes, &ids, false)
                    }
                };
                apply_styles(&doc, &url, &css)
            })),
        )
    }
}

fn apply_styles(core: &ICoreWebView2, url: &str, css: &str) -> Result<()> {
    if css.is_empty() {
        return Ok(());
    }
    if let Ok(encoded) = serde_json::to_string(&(url, css)) {
        let script = format!(
            r#"(() => {{
                const [url,css]={encoded};
                if(location.href!==url)return;
                const sheet=new CSSStyleSheet();
                sheet.replaceSync(css);
                document.adoptedStyleSheets=[...document.adoptedStyleSheets,sheet];
            }})()"#
        );
        // SAFETY: live controller on its UI thread, no callback retained.
        unsafe {
            core.ExecuteScript(&HSTRING::from(script), None)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_filters_preserve_the_full_target_and_the_original_source() {
        let rules = super::super::Rules::compile(vec![
            "||site.test^$removeparam=click\n||site.test/ads^$document".into(),
        ]);
        for url in [
            "https://site.test/ads?x=y",
            "https://site.test/start?click=1&state=ok",
            "http://127.0.0.1:8123/inicio",
            "https://[::1]:8443/ação?q=https://other.example/",
            "https://BÜCHER.example/ação",
            "https://site.test/",
            "https://site.test?next=/ads",
            "https://site.test/a\u{000c}",
            "invalid",
        ] {
            for method in ["GET", "POST"] {
                for policy in [Policy::Normal, Policy::Strict] {
                    assert_eq!(
                        rules.filter(url, "document", method, policy, |target| {
                            document_request(target, url, method)
                        }),
                        rules.decide(url, url, "document", method, policy),
                        "{url} {method} {policy:?}"
                    );
                }
            }
        }
        let source = "https://first.test/start";
        let target = "https://other.example/end";
        let request = document_request(target, source, "GET").unwrap();
        assert!(request.is_third_party);
    }

    #[test]
    fn accepted_redirect_preserves_the_authorization_until_consumed() {
        use crate::policy::Authorization;
        let page = Page::default();
        let login = "https://id.test/auth?client_id=a&response_type=code&state=s&redirect_uri=https%3A%2F%2Fapp.test%2F";
        assert!(page.start("https://app.test/start".into(), true));
        assert!(page.start(login.into(), true));
        assert!(page.start("https://id.test/wait".into(), true));
        assert!(!page.start("http://app.test/?code=x&state=s".into(), true));
        assert_eq!(page.navigation_count(), 3);
        assert_eq!(page.authorization.take(), Some(Authorization::Request));
        assert!(page.start("https://app.test/?code=x&state=s".into(), true));
        assert_eq!(page.authorization.take(), Some(Authorization::Return));
    }

    #[test]
    fn wasm_fetch_marks_only_the_document_that_needs_its_instance() {
        let page = Page::default();
        let site = "https://site.example/";
        assert!(page.start(site.into(), false));
        page.initial_get.set(true);
        page.commit(site);
        for path in [
            "index?src=module.wasm",
            "file.wasm.js",
            "a.wasm/map",
            "index#test.wasm",
            "é中",
        ] {
            page.note_fetch(&format!("{site}{path}"));
            assert!(page.can_reopen(), "{path}");
        }
        page.note_fetch("https://cdn.example/App.WASM?v=1#x");
        assert!(!page.can_reopen());
        page.note_fetch("https://site.example/other.json");
        assert!(!page.can_reopen());
        // An explicit release can recreate the document from its GET.
        assert!(page.can_reload_from_address());
        assert!(page.start(site.into(), false));
        page.commit(site);
        assert!(!page.can_reload_from_address());
        page.initial_get.set(true);
        assert!(
            !page.can_reload_from_address(),
            "preserve navigation history"
        );
    }
    #[test]
    fn private_prefetch_detection_requires_an_explicit_purpose() {
        assert!(is_prefetch("prefetch"));
        assert!(is_prefetch("prefetch;prerender"));
        assert!(is_prefetch(" Prefetch ;anonymous-client-ip"));
        assert!(!is_prefetch(""));
        assert!(!is_prefetch("navigate"));
        assert!(!is_prefetch("not-prefetch"));
    }

    #[test]
    fn private_compatibility_stays_in_one_tab_across_navigation() {
        let page = Page::default();
        assert_eq!(page.policy(true), Policy::Balanced);
        page.set_private_level(PrivateLevel::Compatible);
        assert!(!page.start("http://site.test/".into(), true));
        assert!(page.start("https://site.test/".into(), true));
        page.commit("https://site.test/");
        assert_eq!(page.policy(true), Policy::Compatible);
        assert!(!page.paused());
        assert_eq!(Page::default().policy(true), Policy::Balanced);
        assert_eq!(page.policy(false), Policy::Normal);
        page.set_private_level(PrivateLevel::Strict);
        assert_eq!(page.policy(true), Policy::Strict);
    }

    #[test]
    fn site_only_skips_late_scan_until_the_next_navigation() {
        let page = Page::default();
        assert!(page.start("https://example.org/".into(), false));
        page.site_only.set(true);
        page.updated.set(Some(Instant::now()));
        page.increment(1);
        assert_eq!(page.blocked(), 1);
        assert!(page.late_check().is_none());
        assert!(page.start("https://other.example/".into(), false));
        page.updated.set(Some(Instant::now()));
        page.increment(1);
        assert!(page.late_check().is_some());
    }

    #[test]
    fn compact_snapshot_keeps_token_boundaries_and_rejects_invalid_payloads() {
        let input =
            serde_json::to_string(&["ad-unit\ncaso-ç\naspas\"\na\\b", "id um\nid-dois"]).unwrap();
        let [classes, ids] = tokens(&input);
        assert_eq!(
            classes.lines().collect::<Vec<_>>(),
            ["ad-unit", "caso-ç", "aspas\"", "a\\b"]
        );
        assert_eq!(ids.lines().collect::<Vec<_>>(), ["id um", "id-dois"]);
        assert_eq!(tokens("null"), ["", ""]);
        assert_eq!(
            tokens(&serde_json::to_string(&["a".repeat(512 * 1024), String::new()]).unwrap()),
            ["", ""]
        );
    }

    #[test]
    fn retrying_an_attachment_does_not_turn_an_error_into_a_document() {
        let page = Page::default();
        let file = "https://downloads.example/archive";
        assert!(page.start(file.into(), false));
        page.commit(file);
        page.content_loading(true);
        // A retry that becomes a download never emits ContentLoading.
        assert!(page.start(file.into(), false));
        assert!(!page.has_document());
        assert_eq!(page.source.borrow().as_str(), "https://downloads.example");

        let site = "https://site.example/index";
        assert!(page.start(site.into(), false));
        page.commit(site);
        page.content_loading(false);
        assert!(page.start(file.into(), false));
        assert!(page.has_document());
        assert_eq!(page.source.borrow().as_str(), "https://site.example");
    }

    #[test]
    fn attempted_download_does_not_change_the_origin_used_for_subresources() {
        let page = Page::default();
        assert!(page.start("https://site.example/private/path".into(), true));
        page.commit("https://site.example/private/path");
        assert!(page.start("https://other.test/attachment".into(), true));
        assert_eq!(page.source.borrow().as_str(), "https://site.example");
        page.commit("https://other.test/new-page");
        assert_eq!(page.source.borrow().as_str(), "https://other.test");
    }
    #[test]
    fn exceptions_expire_on_origin_change_and_never_permit_http_private() {
        let page = Page::default();
        assert!(page.start("https://site.test/p".into(), false));
        page.toggle();
        assert!(page.start("https://site.test/q".into(), false) && page.paused());
        assert!(page.start("https://site.test:8443/q".into(), false) && !page.paused());
        assert!(!page.start("http://site.test/".into(), true));
    }
}
