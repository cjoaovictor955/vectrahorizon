//! UI-thread download manager. A page can request a transfer, but only an
//! explicit native action can choose its destination or reveal a completed file.
pub(crate) mod destination;

use crate::{Msg, Result, native::post, security};
use destination::Stage;
use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};
use webview2_com::{
    CoTaskMemPWSTR, DownloadStartingEventHandler, Microsoft::Web::WebView2::Win32::*,
    StateChangedEventHandler, take_pwstr,
};
use windows::core::{BOOL, HSTRING, Interface, PWSTR, Result as ComResult};
use wry::{WebView, WebViewExtWindows};

const PRIVATE_WAIT: Duration = Duration::from_secs(120);
const MAX_ACTIVE: usize = 8;
pub const VISIBLE_INTERVAL: Duration = Duration::from_millis(400);
const WATCHDOG: Duration = Duration::from_secs(4);
const CANCELLED: &str = "Cancelado";
const FAILED: &str = "Falha no download";
const STALE: &str = "Download indisponível.";

pub struct Row {
    pub id: u64,
    pub name: String,
    pub detail: String,
    pub progress: i32,
    pub primary: &'static str,
    pub secondary: &'static str,
    pub pending: bool,
    pub risky: bool,
}

#[derive(Default)]
pub struct Manager(Rc<RefCell<State>>);

#[derive(Default)]
struct State {
    tabs: HashSet<u64>,
    items: Vec<Item>,
    next: u64,
}

struct Item {
    id: u64,
    tab: u64,
    scope: Option<u64>,
    name: String,
    meter: Meter,
    phase: Phase,
}

enum Phase {
    Pending(Pending),
    Transfer(Transfer),
    Saved(PathBuf, Duration),
    Stopped(&'static str),
}

struct Pending {
    source_label: String,
    insecure: bool,
    kind: security::FileKind,
    expires: Option<Instant>,
    args: ICoreWebView2DownloadStartingEventArgs,
    operation: ICoreWebView2DownloadOperation,
    deferral: Option<ICoreWebView2Deferral>,
}

struct Transfer {
    started: Instant,
    operation: ICoreWebView2DownloadOperation,
    token: i64,
    changed: Rc<Cell<bool>>,
    stage: Option<Stage>,
    paused: Option<&'static str>,
}

impl Manager {
    pub fn attach(&self, view: &WebView, tab: u64, private: bool) -> ComResult<()> {
        let state = Rc::downgrade(&self.0);
        let handler = DownloadStartingEventHandler::create(Box::new(move |sender, args| {
            let Some(args) = args else {
                return Ok(());
            };
            // SAFETY: WebView2 calls us on its owning STA. Even a late callback
            // after shutdown or a failed deferral must not authorize a write.
            unsafe {
                if let Err(err) = args.SetCancel(true) {
                    args.DownloadOperation()?.Cancel()?;
                    return Err(err);
                }
                args.SetHandled(true)?;
            }
            #[cfg(feature = "dev-mcp")]
            if crate::mcp::ai_origin().is_ok_and(|origin| origin.is_some()) {
                return Ok(());
            }
            if let Some(state) = state.upgrade()
                && let Ok(mut state) = state.try_borrow_mut()
                && state.accepts(tab)
            {
                let id = state.next + 1;
                if let Some(item) = Item::request(args, sender.as_ref(), id, tab, private)? {
                    state.next = id;
                    let blocked = matches!(item.phase, Phase::Stopped(_));
                    state.push(item);
                    post(if blocked {
                        Msg::DownloadBlocked(tab)
                    } else {
                        Msg::Downloads
                    });
                }
            }
            Ok(())
        }));
        let core = view.webview().cast::<ICoreWebView2_4>()?;
        // SAFETY: the live view owns this handler. Only a Weak references the
        // manager, which in turn owns at most eight live operations.
        unsafe {
            core.add_DownloadStarting(&handler, &mut 0)?;
        }
        self.0.borrow_mut().tabs.insert(tab);
        Ok(())
    }

    pub fn has_active(&self, tab: Option<u64>) -> bool {
        self.0
            .borrow()
            .items
            .iter()
            .any(|i| i.active() && tab.is_none_or(|id| i.tab == id))
    }

    pub fn pending(&self, private_tab: Option<u64>) -> bool {
        self.0
            .borrow()
            .items
            .iter()
            .any(|i| i.scope == private_tab && matches!(i.phase, Phase::Pending(_)))
    }
    pub fn indicators(&self, private_tab: Option<u64>) -> (usize, bool) {
        self.0
            .borrow()
            .items
            .iter()
            .filter(|i| i.scope == private_tab && i.active())
            .fold((0, false), |(count, pending), i| {
                (count + 1, pending || matches!(i.phase, Phase::Pending(_)))
            })
    }

    #[cfg(feature = "dev-mcp")]
    pub fn count(&self, private_tab: Option<u64>) -> usize {
        self.indicators(private_tab).0
    }

    #[cfg(feature = "dev-mcp")]
    pub(super) fn test_stage(&self, id: u64) -> Option<PathBuf> {
        let state = self.0.borrow();
        let item = state.items.iter().find(|item| item.id == id)?;
        let Phase::Transfer(t) = &item.phase else {
            return None;
        };
        Some(t.stage.as_ref()?.file.parent()?.to_owned())
    }

    pub fn running(&self, scope: Option<u64>) -> bool {
        self.0.borrow().items.iter().any(|i| {
            i.scope == scope && matches!(&i.phase, Phase::Transfer(t) if t.paused.is_none())
        })
    }

    // Timer-only refresh. Structural changes (including pause and completion)
    // always go through the full panel to rebuild the available actions.
    pub fn update_progress(
        &self,
        scope: Option<u64>,
        mut update: impl FnMut(u64, i32, &str) -> bool,
    ) -> bool {
        let mut detail = String::new();
        self.0
            .borrow()
            .items
            .iter()
            .filter(|item| {
                item.scope == scope
                    && matches!(&item.phase, Phase::Transfer(t) if t.paused.is_none())
            })
            .all(|item| {
                item.meter.write_detail(&mut detail);
                update(item.id, item.meter.progress(), &detail)
            })
    }

    // The native sink only copies text. It must not pump messages while borrowed.
    pub fn visit_rows<E>(
        &self,
        scope: Option<u64>,
        mut sink: impl FnMut(Row) -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        for item in self
            .0
            .borrow()
            .items
            .iter()
            .rev()
            .filter(|i| i.scope == scope)
        {
            sink(item.row())?;
        }
        Ok(())
    }

    #[cfg(any(test, feature = "dev-mcp"))]
    pub fn rows(&self, scope: Option<u64>) -> Vec<Row> {
        let mut rows = Vec::new();
        self.visit_rows(scope, |row| {
            rows.push(row);
            Ok::<_, std::convert::Infallible>(())
        })
        .unwrap();
        rows
    }

    pub fn detach(&self, tab: u64) {
        self.0.borrow_mut().tabs.remove(&tab);
    }

    pub fn close_tab(&self, tab: u64) {
        self.detach(tab);
        self.0.borrow_mut().retain_items(|i| {
            if i.tab == tab && i.active() {
                i.phase = Phase::Stopped(CANCELLED);
            }
            i.scope != Some(tab)
        });
    }

    pub fn shutdown(&self) {
        let mut state = self.0.borrow_mut();
        state.tabs.clear();
        state.items = Vec::new();
    }

    pub fn clear(&self, private_tab: Option<u64>) {
        self.0
            .borrow_mut()
            .retain_items(|i| i.scope != private_tab || i.active());
    }

    #[cfg(feature = "dev-mcp")]
    pub fn private_deadline(&self) -> Option<Instant> {
        self.0
            .borrow()
            .items
            .iter()
            .filter_map(|item| match &item.phase {
                Phase::Pending(pending) => pending.expires,
                _ => None,
            })
            .min()
    }

    pub fn tick(&self, now: Instant, panel: bool, scope: Option<u64>) -> Activity {
        let mut activity = Activity::default();
        for item in &mut self.0.borrow_mut().items {
            if item.expire(now) {
                activity.changed = true;
                continue;
            }
            let visible = panel && item.scope == scope;
            if let Phase::Transfer(transfer) = &mut item.phase {
                let paused = transfer.paused;
                match transfer.refresh(&mut item.meter, visible) {
                    Ok(None) => activity.changed |= paused != transfer.paused,
                    Ok(Some(phase)) => {
                        item.phase = phase;
                        activity.changed = true;
                    }
                    Err(_) => {
                        item.phase = Phase::Stopped(FAILED);
                        activity.changed = true;
                    }
                }
            }
            let deadline = match &item.phase {
                Phase::Pending(p) => p.expires,
                Phase::Transfer(t) => t
                    .paused
                    .is_none()
                    .then(|| now + if visible { VISIBLE_INTERVAL } else { WATCHDOG }),
                _ => continue,
            };
            activity.record(item.tab, deadline);
        }
        activity
    }

    pub fn action(
        &self,
        id: u64,
        private_tab: Option<u64>,
        primary: bool,
        window: &tao::window::Window,
    ) -> Result<()> {
        let mut state = self.0.borrow_mut();
        let item = state.lookup(id, private_tab)?;
        if !primary {
            if item.active() {
                item.cancel()?;
            } else {
                state.retain_items(|i| i.id != id);
            }
        } else {
            match &item.phase {
                Phase::Transfer(transfer) => transfer.toggle()?,
                Phase::Stopped(_) => return Err(STALE.into()),
                #[cfg(not(feature = "dev-mcp"))]
                Phase::Pending(_) => {
                    let name = item.name.clone();
                    drop(state);
                    if private_tab.is_some() {
                        return Err(STALE.into());
                    }
                    let choice = destination::choose(window, &name)?;
                    let mut state = self.0.borrow_mut();
                    let item = state.lookup(id, private_tab)?;
                    if !matches!(item.phase, Phase::Pending(_)) {
                        return Err(STALE.into());
                    }
                    if let Some(path) = choice {
                        item.save(&path)?;
                    } else {
                        item.cancel()?;
                    }
                }
                #[cfg(not(feature = "dev-mcp"))]
                Phase::Saved(path, _) => {
                    let path = path.clone();
                    drop(state);
                    return destination::reveal(&path);
                }
                #[cfg(feature = "dev-mcp")]
                Phase::Pending(_) | Phase::Saved(..) => {
                    let _ = window;
                    return Err(
                        "Diálogos e Explorer desativados na versão de desenvolvimento.".into(),
                    );
                }
            }
        }
        post(Msg::Downloads);
        Ok(())
    }

    pub fn private_choice(&self, id: u64, tab: u64, location: usize) -> Result<Option<PathBuf>> {
        let mut state = self.0.borrow_mut();
        let item = state.lookup(id, Some(tab))?;
        if !matches!(item.phase, Phase::Pending(_)) {
            return Ok(None);
        }
        let name = item.name.clone();
        drop(state);
        Ok(Some(destination::local_choice(&name, location)?))
    }

    pub fn save_confirmed(
        &self,
        id: u64,
        private_tab: Option<u64>,
        destination: &Path,
    ) -> Result<()> {
        #[cfg(not(feature = "dev-mcp"))]
        if private_tab.is_none() {
            return Err(STALE.into());
        }
        #[cfg(feature = "dev-mcp")]
        if std::env::args_os().nth(1).as_deref() != Some(std::ffi::OsStr::new("--self-test")) {
            return Err(STALE.into());
        }
        let mut state = self.0.borrow_mut();
        let item = state.lookup(id, private_tab)?;
        if !matches!(item.phase, Phase::Pending(_)) {
            return Err(STALE.into());
        }
        #[cfg(feature = "dev-mcp")]
        if let Phase::Pending(pending) = &item.phase
            && !download_uri(&pending.operation)?.is_some_and(|uri| test_allowed(&uri, destination))
        {
            return Err(STALE.into());
        }
        item.save(destination)?;
        post(Msg::Downloads);
        Ok(())
    }
}

#[derive(Default)]
pub struct Activity {
    pub changed: bool,
    pub deadline: Option<Instant>,
    tabs: [u64; MAX_ACTIVE],
    len: usize,
}

impl Activity {
    fn record(&mut self, tab: u64, deadline: Option<Instant>) {
        // State::accepts caps the number of live operations, including pending ones.
        self.tabs[self.len] = tab;
        self.len += 1;
        if let Some(due) = deadline {
            self.deadline = Some(self.deadline.map_or(due, |old| old.min(due)));
        }
    }
    pub fn active(&self, tab: u64) -> bool {
        self.tabs[..self.len].contains(&tab)
    }
}

fn download_uri(operation: &ICoreWebView2DownloadOperation) -> ComResult<Option<String>> {
    let mut raw = PWSTR::null();
    // SAFETY: Uri returns a CoTaskMem-owned NUL-terminated UTF-16 string.
    unsafe { operation.Uri(&mut raw)? };
    Ok(bounded_uri(CoTaskMemPWSTR::from(raw)))
}

fn page_uri(view: &ICoreWebView2) -> Option<String> {
    let mut raw = PWSTR::null();
    // SAFETY: the event sender is live on its STA. Source is CoTaskMem-owned.
    // This context is advisory. A missing page must not cancel the request.
    unsafe { view.Source(&mut raw).ok()? };
    bounded_uri(CoTaskMemPWSTR::from(raw))
}

fn bounded_uri(uri: CoTaskMemPWSTR<'_>) -> Option<String> {
    // Bound the conversion before copying potentially large embedded data.
    // SAFETY: both WebView2 getters return NUL-terminated strings owned by uri.
    unsafe {
        let text = uri.as_ref();
        let ptr = text.as_pcwstr();
        if ptr.is_null() || ptr.len() > 65536 {
            return None;
        }
        String::from_utf16(ptr.as_wide()).ok()
    }
}

#[cfg(test)]
fn source_host(uri: &str, private: bool) -> Option<String> {
    source(uri, private, None).map(|(host, _)| host)
}
fn source(uri: &str, private: bool, page: Option<&str>) -> Option<(String, bool)> {
    let raw = uri.strip_prefix("blob:").unwrap_or(uri);
    if !raw.starts_with("https://") && (private || !raw.starts_with("http://")) {
        return None;
    }
    let url = crate::address::resolve(raw).ok()?;
    // Compare before truncating. A CDN can legitimately differ from the
    // current top-level page, so this observation never changes the policy.
    let other = page
        .and_then(|s| crate::address::web_url(s.strip_prefix("blob:").unwrap_or(s)).ok())
        .is_some_and(|page| page.origin() != url.origin());
    let host = match url.host()? {
        url::Host::Ipv4(_) | url::Host::Ipv6(_) if private => "IP oculto",
        _ => url.host_str()?,
    };
    // Keep the end of the ASCII/IDNA host so a misleading prefix cannot
    // push the real domain off the right edge of the confirmation row.
    let (prefix, limit) = if other {
        ("Outra origem • ", 22)
    } else {
        ("", 36)
    };
    let label = if host.len() > limit {
        format!("{prefix}…{}", host.get(host.len() - limit + 1..)?)
    } else {
        format!("{prefix}{host}")
    };
    Some((label, security::insecure(&url)))
}

#[cfg(feature = "dev-mcp")]
fn test_allowed(uri: &str, destination: &Path) -> bool {
    destination.parent() == Some(std::env::temp_dir().as_path())
        && destination
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.starts_with("vh-selftest-"))
        && url::Url::parse(uri).is_ok_and(|url| {
            url.username().is_empty()
                && url.password().is_none()
                && matches!(
                    (url.scheme(), url.host_str(), url.port()),
                    ("http", Some("localhost" | "127.0.0.1"), _)
                        | ("https", Some("fixture.invalid"), None)
                )
        })
}

impl State {
    fn retain_items(&mut self, keep: impl FnMut(&mut Item) -> bool) {
        self.items.retain_mut(keep);
        // Private tabs share this allocation. Leave headroom for ordinary
        // edits, but release peak capacity as entire histories disappear.
        if self.items.len() <= self.items.capacity() / 4 {
            self.items.shrink_to_fit();
        }
    }

    fn accepts(&self, tab: u64) -> bool {
        self.tabs.contains(&tab)
            && !self
                .items
                .iter()
                .any(|i| i.tab == tab && matches!(i.phase, Phase::Pending(_)))
            && self.items.iter().filter(|i| i.active()).count() < MAX_ACTIVE
    }

    fn push(&mut self, item: Item) {
        if self.items.iter().filter(|i| i.scope == item.scope).count() >= 64
            && let Some(index) = self
                .items
                .iter()
                .position(|i| i.scope == item.scope && !i.active())
        {
            self.items.remove(index);
        }
        self.items.push(item);
    }

    fn lookup(&mut self, id: u64, scope: Option<u64>) -> Result<&mut Item> {
        self.items
            .iter_mut()
            .find(|i| i.id == id && i.scope == scope)
            .ok_or_else(|| STALE.into())
    }
}

impl Item {
    fn active(&self) -> bool {
        matches!(self.phase, Phase::Pending(_) | Phase::Transfer(_))
    }

    fn expire(&mut self, now: Instant) -> bool {
        if !matches!(&self.phase, Phase::Pending(p) if p.expires.is_some_and(|at| at<=now)) {
            return false;
        }
        self.phase = Phase::Stopped(if self.cancel().is_ok() {
            "Pedido expirado • solicite o arquivo novamente"
        } else {
            "Falha ao cancelar • feche a aba privada"
        });
        true
    }

    fn request(
        args: ICoreWebView2DownloadStartingEventArgs,
        sender: Option<&ICoreWebView2>,
        id: u64,
        tab: u64,
        private: bool,
    ) -> ComResult<Option<Self>> {
        let mut ptr = PWSTR::null();
        let mut total = -1;
        // SAFETY: live event arguments on the UI STA. SetCancel(true) is
        // already in effect. A deferral alone does not stop network progress.
        let (name, pending) = unsafe {
            let operation = args.DownloadOperation()?;
            operation.Pause()?;
            args.ResultFilePath(&mut ptr)?;
            let raw = take_pwstr(ptr);
            let kind = security::classify(raw.rsplit(['\\', '/']).next().unwrap_or_default());
            let page = sender
                .filter(|_| kind != security::FileKind::Ordinary)
                .and_then(page_uri);
            let Some((source_label, insecure)) =
                download_uri(&operation)?.and_then(|uri| source(&uri, private, page.as_deref()))
            else {
                return Ok(None);
            };
            operation.TotalBytesToReceive(&mut total)?;
            let name = destination::suggestion(&raw);
            if let Some(reason) = security::blocked(insecure, kind) {
                // The event is still cancelled. No deferral, file or slot is retained.
                return Ok(Some(Self {
                    id,
                    tab,
                    scope: private.then_some(tab),
                    name,
                    meter: Meter::new(total),
                    phase: Phase::Stopped(reason),
                }));
            }
            let deferral = Some(args.GetDeferral()?);
            (
                name,
                Pending {
                    source_label,
                    insecure,
                    kind,
                    expires: private.then(|| Instant::now() + PRIVATE_WAIT),
                    args,
                    operation,
                    deferral,
                },
            )
        };
        Ok(Some(Self {
            id,
            tab,
            scope: private.then_some(tab),
            name,
            meter: Meter::new(total),
            phase: Phase::Pending(pending),
        }))
    }

    fn save(&mut self, path: &Path) -> Result<()> {
        if self.expire(Instant::now()) {
            post(Msg::Downloads);
            return Err("O tempo de confirmação acabou. Solicite o arquivo novamente.".into());
        }
        let name = path.file_name().and_then(|s| s.to_str()).ok_or(STALE)?;
        let Phase::Pending(request) = &self.phase else {
            return Err(STALE.into());
        };
        // Recheck after the native dialog: both policy and destination can change.
        if let Some(reason) = security::blocked(request.insecure, request.kind) {
            self.cancel()?;
            self.phase = Phase::Stopped(reason);
            post(Msg::Downloads);
            return Err(reason.into());
        }
        if let Some(reason) = security::blocked(false, security::classify(name)) {
            return Err(reason.into());
        }
        let stage = Stage::new(path)?;
        let Phase::Pending(pending) = std::mem::replace(&mut self.phase, Phase::Stopped(FAILED))
        else {
            return Err(STALE.into());
        };
        // The deferral is consumed even when the runtime rejects the path.
        // Refresh the badge and suspension policy on that failure path too.
        let transfer = pending.start(stage).inspect_err(|_| post(Msg::Downloads))?;
        self.meter.time = transfer.started;
        self.phase = Phase::Transfer(transfer);
        self.name = name.to_owned();
        Ok(())
    }

    fn cancel(&mut self) -> ComResult<()> {
        // SAFETY: explicit cancellation on the owning STA. Report a failure
        // to the caller, retaining the transfer if Cancel itself failed.
        unsafe {
            match &mut self.phase {
                Phase::Transfer(t) => {
                    t.operation.Cancel()?;
                    t.stage.take();
                }
                Phase::Pending(p) => {
                    p.args.SetCancel(true)?;
                    if let Some(deferral) = p.deferral.take()
                        && let Err(error) = deferral.Complete()
                    {
                        let _ = p.operation.Cancel();
                        self.phase = Phase::Stopped(FAILED);
                        post(Msg::Downloads);
                        return Err(error);
                    }
                }
                _ => return Ok(()),
            }
        }
        self.phase = Phase::Stopped(CANCELLED);
        Ok(())
    }

    fn row(&self) -> Row {
        let (detail, primary, progress) = match &self.phase {
            Phase::Pending(pending) => {
                let detail = if self.meter.total > 0 {
                    format!("{} • {}", pending.source_label, Size(self.meter.total))
                } else {
                    format!("{} • Tamanho desconhecido", pending.source_label)
                };
                (detail, "Salvar como…", -1)
            }
            Phase::Transfer(t) => {
                let (detail, primary) = if let Some(reason) = t.paused {
                    (format!("{reason} • {}", Size(self.meter.bytes)), "Retomar")
                } else {
                    (self.meter.detail(), "Pausar")
                };
                (detail, primary, self.meter.progress())
            }
            Phase::Saved(path, elapsed) => {
                debug_assert!(path.is_absolute());
                (
                    format!(
                        "Concluído • {} • {}",
                        Size(self.meter.bytes),
                        Elapsed(*elapsed)
                    ),
                    "Mostrar na pasta",
                    100,
                )
            }
            Phase::Stopped(reason) => ((*reason).to_owned(), "", -1),
        };
        Row {
            id: self.id,
            name: self.name.clone(),
            detail,
            progress,
            primary,
            secondary: if self.active() { "Cancelar" } else { "Remover" },
            pending: matches!(self.phase, Phase::Pending(_)),
            risky: matches!(&self.phase,Phase::Pending(p) if p.kind!=security::FileKind::Ordinary),
        }
    }
}

impl Pending {
    fn start(mut self, stage: Stage) -> Result<Transfer> {
        let mut token = 0;
        let changed = Rc::new(Cell::new(false));
        let notify = Rc::clone(&changed);
        let handler = StateChangedEventHandler::create(Box::new(move |_, _| {
            if !notify.replace(true) {
                post(Msg::Downloads);
            }
            Ok(())
        }));
        // SAFETY: all interfaces live on this STA. No callback references the
        // operation. On every early return, Drop cancels the outstanding work.
        unsafe {
            self.args
                .SetResultFilePath(&HSTRING::from(stage.file.as_path()))?;
            self.operation.add_StateChanged(&handler, &mut token)?;
            let transfer = Transfer {
                // Include pauses and final publication, but not the user's decision time.
                started: Instant::now(),
                operation: self.operation.clone(),
                token,
                changed,
                stage: Some(stage),
                paused: None,
            };
            self.args.SetCancel(false)?;
            if let Err(error) = self.deferral.take().ok_or(STALE)?.Complete() {
                let _ = self.args.SetCancel(true);
                return Err(error.into());
            }
            transfer.operation.Resume()?;
            Ok(transfer)
        }
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if let Some(deferral) = self.deferral.take() {
            // SAFETY: same STA. The default is already cancelled, even if
            // the runtime has disconnected before we complete the deferral.
            unsafe {
                let _ = self.args.SetCancel(true);
                if deferral.Complete().is_err() {
                    let _ = self.operation.Cancel();
                }
            }
        }
    }
}

impl Transfer {
    fn toggle(&self) -> ComResult<()> {
        // SAFETY: the operation outlives these calls on the owning STA.
        unsafe {
            if self.paused.is_some() {
                self.operation.Resume()?;
            } else {
                self.operation.Pause()?;
            }
        }
        self.changed.set(true);
        Ok(())
    }

    fn refresh(&mut self, meter: &mut Meter, visible: bool) -> ComResult<Option<Phase>> {
        if !self.changed.replace(false) && self.paused.is_some() {
            return Ok(None);
        }
        let mut state = COREWEBVIEW2_DOWNLOAD_STATE::default();
        let mut bytes = 0;
        // SAFETY: transfer owns the interface, outputs live until each synchronous call returns.
        unsafe {
            self.operation.State(&mut state)?;
            if !visible && state == COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS {
                if self.paused.take().is_some() {
                    meter.reset_rate(Instant::now());
                }
                return Ok(None);
            }
            self.operation.BytesReceived(&mut bytes)?;
            if meter.total <= 0 && state == COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS {
                self.operation.TotalBytesToReceive(&mut meter.total)?;
            }
            meter.sample(bytes, Instant::now());
            match state {
                COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS => {
                    if self.paused.take().is_some() {
                        meter.reset_rate(Instant::now());
                    }
                }
                COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED => {
                    let phase = match self.stage.take().map(Stage::publish) {
                        Some(Ok(path)) => Phase::Saved(path, self.started.elapsed()),
                        _ => Phase::Stopped("Falha ao salvar • confira o destino"),
                    };
                    return Ok(Some(phase));
                }
                COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED => {
                    let mut reason = COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON::default();
                    self.operation.InterruptReason(&mut reason)?;
                    if reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_PAUSED {
                        self.paused = Some("Pausado");
                    } else {
                        let mut resumable = BOOL::default();
                        self.operation.CanResume(&mut resumable)?;
                        if !resumable.as_bool() {
                            return Ok(Some(Phase::Stopped(interruption(reason))));
                        }
                        self.paused = Some(match interruption(reason) {
                            FAILED => "Interrompido",
                            detail => detail,
                        });
                    }
                    meter.reset_rate(Instant::now());
                }
                _ => return Ok(Some(Phase::Stopped(FAILED))),
            }
        }
        Ok(None)
    }
}

fn interruption(reason: COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON) -> &'static str {
    match reason {
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_CANCELED => CANCELLED,
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_ACCESS_DENIED => "Acesso negado",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_NO_SPACE => "Espaço insuficiente",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_TOO_LARGE => {
            "Arquivo grande demais para o destino"
        }
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_NAME_TOO_LONG => "Caminho muito longo",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_DISCONNECTED
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_FAILED => "Conexão perdida",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_TIMEOUT => "Tempo de conexão esgotado",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_CERTIFICATE_PROBLEM => "Certificado inválido",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_UNAUTHORIZED
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_FORBIDDEN => "Servidor negou o acesso",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_CONTENT_LENGTH_MISMATCH
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_TOO_SHORT
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_HASH_MISMATCH => {
            "Arquivo incompleto ou alterado"
        }
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_MALICIOUS
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_BLOCKED_BY_POLICY
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_SECURITY_CHECK_FAILED => {
            "Bloqueado por segurança"
        }
        _ => FAILED,
    }
}

impl Drop for Transfer {
    fn drop(&mut self) {
        // SAFETY: unregister before cancellation. The staging directory is
        // released after this destructor, never before the cancellation call.
        unsafe {
            let _ = self.operation.remove_StateChanged(self.token);
            if self.stage.is_some() {
                let _ = self.operation.Cancel();
            }
        }
    }
}

struct Meter {
    time: Instant,
    bytes: i64,
    baseline: i64,
    total: i64,
    speed: f64,
    waiting: bool,
}

impl Meter {
    fn new(total: i64) -> Self {
        Self {
            time: Instant::now(),
            bytes: 0,
            baseline: 0,
            total,
            speed: 0.,
            waiting: false,
        }
    }

    fn reset_rate(&mut self, now: Instant) {
        self.time = now;
        self.baseline = self.bytes;
        self.speed = 0.;
        self.waiting = false;
    }

    fn sample(&mut self, bytes: i64, now: Instant) {
        let elapsed = now.duration_since(self.time).as_secs_f64();
        let restarted = bytes < self.bytes;
        self.bytes = bytes.max(0);
        if restarted || (self.bytes == self.baseline && elapsed >= 3.) {
            self.reset_rate(now);
            self.waiting = !restarted;
            return;
        }
        if self.bytes != self.baseline {
            self.waiting = false;
        }
        // A state change can be followed immediately by a timer event.
        // Accumulate short samples instead of extrapolating from a few ms.
        if elapsed < 0.25 || self.bytes == self.baseline {
            return;
        }
        let current = (self.bytes - self.baseline) as f64 / elapsed;
        self.speed = if self.speed == 0. {
            current
        } else {
            0.7 * self.speed + 0.3 * current
        };
        self.time = now;
        self.baseline = self.bytes;
    }

    fn progress(&self) -> i32 {
        if self.total > 0 {
            ((self.bytes as f64 * 100. / self.total as f64) as i32).min(99)
        } else {
            -1
        }
    }

    fn detail(&self) -> String {
        let mut detail = String::new();
        self.write_detail(&mut detail);
        detail
    }

    fn write_detail(&self, detail: &mut String) {
        use std::fmt::Write;
        detail.clear();
        detail.reserve(68);
        write!(detail, "{}", Size(self.bytes)).unwrap();
        if self.total > 0 {
            write!(detail, " de {}", Size(self.total)).unwrap();
        }
        if self.total > 0 && self.bytes == self.total {
            detail.push_str(" • Finalizando");
        } else if self.waiting {
            detail.push_str(" • Aguardando dados");
        } else if self.speed >= 1. {
            write!(detail, " • {}/s", Size(self.speed as i64)).unwrap();
            if self.total > self.bytes {
                let seconds = ((self.total - self.bytes) as f64 / self.speed).ceil() as u64;
                match seconds {
                    0..=59 => write!(detail, " • ~{seconds} s"),
                    60..=3599 => write!(detail, " • ~{} min {:02} s", seconds / 60, seconds % 60),
                    _ => {
                        let minutes = seconds.div_ceil(60);
                        let hours = minutes / 60;
                        match minutes % 60 {
                            0 => write!(detail, " • ~{hours} h"),
                            rest => write!(detail, " • ~{hours} h {rest:02} min"),
                        }
                    }
                }
                .unwrap();
            }
        }
    }
}

struct Elapsed(Duration);

impl std::fmt::Display for Elapsed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let seconds = self.0.as_secs();
        match seconds {
            0 => f.write_str("menos de 1 s"),
            1..=59 => write!(f, "{seconds} s"),
            60..=3599 => write!(f, "{} min {:02} s", seconds / 60, seconds % 60),
            _ => write!(f, "{} h {:02} min", seconds / 3600, seconds / 60 % 60),
        }
    }
}

struct Size(i64);

impl std::fmt::Display for Size {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let bytes = self.0.max(0) as u64;
        if bytes < 1000 {
            return write!(f, "{bytes} B");
        }
        // Round once from bytes, avoiding temporary strings and float conversion.
        let mut divisor = 100;
        for unit in ["kB", "MB", "GB", "TB", "PB", "EB"] {
            let tenths = (bytes + divisor / 2) / divisor;
            if tenths < 10_000 {
                return write!(f, "{},{} {unit}", tenths / 10, tenths % 10);
            }
            divisor *= 1000;
        }
        write!(f, "{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn finished(id: u64, tab: u64, private: bool) -> Item {
        Item {
            id,
            tab,
            scope: private.then_some(tab),
            name: format!("arquivo-{id}"),
            meter: Meter::new(100),
            phase: Phase::Stopped("Cancelado"),
        }
    }

    #[test]
    fn scope_deadlines_and_simultaneous_activity_are_independent() {
        let now = Instant::now();
        let mut activity = Activity::default();
        assert!(!activity.active(0));
        for tab in 0..MAX_ACTIVE as u64 {
            let due = match tab {
                1 => Some(now + WATCHDOG),
                2 => Some(now + VISIBLE_INTERVAL),
                3 => Some(now + PRIVATE_WAIT),
                _ => None,
            };
            activity.record(tab, due);
        }
        assert_eq!(activity.deadline, Some(now + VISIBLE_INTERVAL));
        assert!((0..MAX_ACTIVE as u64).all(|i| activity.active(i)));
        assert!(!activity.active(MAX_ACTIVE as u64));
        let manager = Manager::default();
        manager.0.borrow_mut().items.push(finished(1, 1, false));
        let idle = manager.tick(now, true, None);
        assert!(idle.deadline.is_none() && !idle.active(1));
        assert!(manager.update_progress(None, |_, _, _| panic!("registro encerrado")));
    }

    #[test]
    fn saved_row_keeps_duration_and_reveal_action_in_its_private_scope() {
        let manager = Manager::default();
        let mut item = finished(8, 4, true);
        item.meter.bytes = 100;
        item.phase = Phase::Saved(
            PathBuf::from(r"C:\dados\arquivo-8"),
            Duration::from_secs(63),
        );
        manager.0.borrow_mut().items.push(item);
        assert!(manager.rows(None).is_empty());
        assert!(manager.rows(Some(5)).is_empty());
        let row = manager.rows(Some(4)).pop().unwrap();
        assert_eq!(row.detail, "Concluído • 100 B • 1 min 03 s");
        assert_eq!(row.primary, "Mostrar na pasta");
        assert_eq!(row.progress, 100);
        manager.close_tab(4);
        assert!(manager.rows(Some(4)).is_empty());
    }

    #[test]
    fn byte_units_and_eta_round_once() {
        assert_eq!(Size(999).to_string(), "999 B");
        assert_eq!(Size(1_048_576).to_string(), "1,0 MB");
        assert_eq!(Size(999_999).to_string(), "1,0 MB");
        assert_eq!(Size(12_345_000).to_string(), "12,3 MB");
        assert_eq!(Size(i64::MAX).to_string(), "9,2 EB");
        let mut meter = Meter::new(91_000_000);
        meter.sample(1_000_000, meter.time + Duration::from_secs(1));
        assert_eq!(meter.detail(), "1,0 MB de 91,0 MB • 1,0 MB/s • ~1 min 30 s");
    }

    #[test]
    fn long_download_eta_rounds_up_to_minutes_instead_of_whole_hours() {
        for (remaining, expected) in [
            (3599, "~59 min 59 s"),
            (3600, "~1 h"),
            (3601, "~1 h 01 min"),
            (5400, "~1 h 30 min"),
            (7199, "~2 h"),
            (7200, "~2 h"),
        ] {
            let mut meter = Meter::new(remaining + 1);
            meter.sample(1, meter.time + Duration::from_secs(1));
            let detail = meter.detail();
            assert!(detail.ends_with(expected), "{remaining} s: {detail}");
        }
    }

    #[test]
    fn completed_duration_uses_elapsed_time_without_eta_rounding() {
        for (millis, expected) in [
            (999, "menos de 1 s"),
            (1000, "1 s"),
            (59_999, "59 s"),
            (60_000, "1 min 00 s"),
            (3_599_999, "59 min 59 s"),
            (3_600_000, "1 h 00 min"),
            (3_660_001, "1 h 01 min"),
        ] {
            assert_eq!(Elapsed(Duration::from_millis(millis)).to_string(), expected);
        }
    }

    #[test]
    fn waiting_replaces_stale_eta_until_the_next_byte() {
        let mut meter = Meter::new(4096);
        let start = meter.time;
        meter.sample(1024, start + Duration::from_secs(1));
        meter.sample(1024, start + Duration::from_millis(3999));
        assert!(meter.detail().ends_with("~3 s"));
        for seconds in [4, 5, 7] {
            meter.sample(1024, start + Duration::from_secs(seconds));
            assert_eq!(meter.detail(), "1,0 kB de 4,1 kB • Aguardando dados");
        }
        meter.sample(1025, start + Duration::from_millis(7001));
        assert_eq!(meter.detail(), "1,0 kB de 4,1 kB");
        meter.sample(2048, start + Duration::from_secs(8));
        assert!(meter.detail().ends_with("~2 s"));
    }

    #[test]
    fn waiting_for_first_byte_and_resetting_after_pause_need_no_known_size() {
        let mut meter = Meter::new(-1);
        let now = meter.time + Duration::from_secs(3);
        meter.sample(0, now);
        assert_eq!(meter.detail(), "0 B • Aguardando dados");
        meter.reset_rate(now);
        assert_eq!(meter.detail(), "0 B");
        meter.sample(100, now + Duration::from_secs(1));
        assert_eq!(meter.detail(), "100 B • 100 B/s");
    }

    #[test]
    fn reaching_announced_size_does_not_report_publication() {
        let mut meter = Meter::new(1024);
        let start = meter.time;
        for seconds in [1, 5] {
            meter.sample(1024, start + Duration::from_secs(seconds));
            assert_eq!(meter.detail(), "1,0 kB de 1,0 kB • Finalizando");
            assert_eq!(meter.progress(), 99);
        }
        meter.sample(0, start + Duration::from_secs(6));
        assert_eq!(meter.detail(), "0 B de 1,0 kB");
    }

    #[test]
    fn progress_buffer_reuse_clears_the_previous_size_speed_and_eta() {
        let mut buffer = String::new();
        let mut first = Meter::new(5401);
        first.sample(1, first.time + Duration::from_secs(1));
        first.write_detail(&mut buffer);
        assert_eq!(buffer, "1 B de 5,4 kB • 1 B/s • ~1 h 30 min");
        let storage = buffer.as_ptr();
        let mut next = Meter::new(-1);
        next.sample(65, next.time + Duration::from_millis(10));
        next.write_detail(&mut buffer);
        assert_eq!(buffer, "65 B");
        assert_eq!(buffer.as_ptr(), storage);
    }

    #[test]
    fn download_origin_compares_full_web_origins_before_abbreviating() {
        let page = Some("https://EXAMPLE.org:443/account?secret=page");
        assert_eq!(
            source("blob:https://example.org/id", true, page),
            Some(("example.org".into(), false))
        );
        for (uri, label, insecure) in [
            (
                "https://cdn.example.org/file?secret=token",
                "Outra origem • cdn.example.org",
                false,
            ),
            (
                "https://example.org:8443/file",
                "Outra origem • example.org",
                false,
            ),
            (
                "http://example.org/file",
                "Outra origem • example.org",
                true,
            ),
            (
                "blob:https://cdn.example.org/uuid",
                "Outra origem • cdn.example.org",
                false,
            ),
        ] {
            assert_eq!(source(uri, false, page), Some((label.into(), insecure)));
        }
        assert_eq!(
            source("https://192.0.2.10/private", true, page),
            Some(("Outra origem • IP oculto".into(), false))
        );
        let suffix = "subdominio.muito.longo.exemplo.org";
        let label = source(
            &format!("https://cdn.{suffix}/file"),
            true,
            Some(&format!("https://app.{suffix}/page")),
        )
        .unwrap()
        .0;
        assert!(label.starts_with("Outra origem • …") && label.ends_with(".exemplo.org"));
    }

    #[test]
    fn unknown_or_non_web_page_does_not_imply_cross_origin() {
        for page in [
            None,
            Some("about:blank"),
            Some("data:,opaque"),
            Some("invalid"),
        ] {
            assert_eq!(
                source("https://cdn.example.org/file", true, page),
                Some(("cdn.example.org".into(), false))
            );
        }
    }

    #[test]
    fn private_confirmation_redacts_direct_ips_including_blob_sources() {
        for uri in [
            "https://192.0.2.10:8443/file?token=private",
            "blob:https://[2001:db8::1]/id",
        ] {
            assert_eq!(source_host(uri, true).as_deref(), Some("IP oculto"));
        }
        assert_eq!(
            source_host("https://192.0.2.10/file", false).as_deref(),
            Some("192.0.2.10")
        );
    }

    #[test]
    fn blob_transport_and_private_policy_cannot_be_confused() {
        assert_eq!(
            source("blob:http://example.org/id", false, None),
            Some(("example.org".into(), true))
        );
        assert!(source("blob:http://example.org/id", true, None).is_none());
        assert!(source("http://user@example.org/file", false, None).is_none());
        assert_eq!(
            source("https://example.org/doc", true, None),
            Some(("example.org".into(), false))
        );
    }

    #[test]
    fn separates_private_history_and_keeps_normal_items_after_close() {
        let manager = Manager::default();
        manager.0.borrow_mut().items = vec![
            finished(1, 10, false),
            finished(2, 11, true),
            finished(3, 12, true),
            finished(4, 13, false),
        ];
        let ids = |scope| manager.rows(scope).iter().map(|r| r.id).collect::<Vec<_>>();
        assert_eq!(ids(None), [4, 1]);
        assert_eq!(ids(Some(11)), [2]);
        assert_eq!(ids(Some(12)), [3]);
        manager.close_tab(10);
        manager.close_tab(11);
        assert_eq!(ids(None), [4, 1]);
        assert!(ids(Some(11)).is_empty());
        manager.clear(None);
        assert!(ids(None).is_empty());
        assert_eq!(ids(Some(12)), [3]);
        manager.shutdown();
        assert!(ids(Some(12)).is_empty());
    }

    #[test]
    fn scoped_lookup_denies_cross_tab_actions() {
        let mut state = State::default();
        state.items.push(finished(1, 99, true));
        assert!(state.lookup(1, None).is_err());
        assert!(state.lookup(1, Some(98)).is_err());
        assert!(state.lookup(1, Some(99)).is_ok());
        assert!(state.lookup(2, Some(99)).is_err());
    }

    #[test]
    fn progress_handles_unknown_size_restart_and_overflow() {
        let mut meter = Meter::new(-1);
        let start = meter.time;
        meter.sample(1024, start + Duration::from_secs(1));
        assert_eq!(meter.progress(), -1);
        assert_eq!(meter.speed, 1024.);
        meter.total = 4096;
        assert_eq!(meter.progress(), 25);
        assert!(meter.detail().contains("3 s"));
        meter.sample(0, start + Duration::from_secs(2));
        assert_eq!(meter.speed, 0.);
        assert_eq!(meter.progress(), 0);
        meter.sample(i64::MAX, start + Duration::from_secs(3));
        assert_eq!(meter.progress(), 99);
    }

    #[test]
    fn frequent_events_do_not_spike_speed_or_keep_a_stale_eta() {
        let mut meter = Meter::new(4096);
        let start = meter.time;
        meter.sample(1024, start + Duration::from_millis(1));
        assert_eq!(meter.speed, 0.);
        meter.sample(1024, start + Duration::from_secs(1));
        assert_eq!(meter.speed, 1024.);
        meter.sample(1024, start + Duration::from_secs(6));
        assert_eq!(meter.speed, 0.);
    }

    #[test]
    fn pending_source_is_host_only_and_private_downloads_require_https() {
        assert_eq!(
            source_host("https://Exemplo.org:8443/arquivo?t=token#id", true).as_deref(),
            Some("exemplo.org")
        );
        assert_eq!(
            source_host("blob:https://example.org/123", true).as_deref(),
            Some("example.org")
        );
        assert_eq!(
            source_host("http://localhost:233/test", false).as_deref(),
            Some("localhost")
        );
        for uri in [
            "http://example.org/arquivo",
            "blob:http://example.org/123",
            "data:image/png;base64,secret",
            "https://user:password@example.org/",
            "file:///C:/arquivo",
            "blob:null/123",
            "http://localhost:233/test",
        ] {
            assert_eq!(source_host(uri, true), None);
        }
        let long = "https://banco.example.org.um.subdominio.muito.longo.exemplo.org/secret";
        let host = source_host(long, true).unwrap();
        assert!(host.starts_with('…') && host.ends_with(".exemplo.org"));
        assert!(!host.contains("secret"));
    }

    #[test]
    fn private_history_releases_peak_storage_without_losing_other_scopes() {
        let manager = Manager::default();
        {
            let mut state = manager.0.borrow_mut();
            state.push(finished(1, 1, false));
            for tab in 2..=17 {
                for index in 0..64 {
                    state.push(finished(tab * 64 + index, tab, true));
                }
            }
        }
        let reserved = || manager.0.borrow().items.capacity() * size_of::<Item>();
        let peak = reserved();
        for tab in 2..=16 {
            manager.close_tab(tab);
        }
        let remaining = reserved();
        assert_eq!(manager.rows(Some(17)).len(), 64);
        assert!(
            remaining < peak,
            "still reserved {remaining} of {peak} bytes"
        );
        manager.clear(Some(17));
        assert_eq!(manager.rows(None)[0].id, 1);
        assert!(reserved() < remaining);
        manager.clear(None);
        assert_eq!(reserved(), 0);
    }

    #[test]
    fn history_limit_is_scoped() {
        let mut state = State::default();
        state.items.push(finished(1, 4, true));
        for id in 2..=66 {
            state.push(finished(id, 1, false));
        }
        assert_eq!(state.items.len(), 65);
        assert!(state.lookup(1, Some(4)).is_ok());
        assert!(state.lookup(2, None).is_err());
        assert!(state.lookup(66, None).is_ok());
    }

    #[cfg(feature = "dev-mcp")]
    #[test]
    fn test_downloads_require_an_exact_local_origin_and_temporary_filename() {
        let dir = std::env::temp_dir();
        let path = dir.join("vh-selftest-99.bin");
        for uri in [
            "http://127.0.0.1:991/a",
            "http://localhost/b",
            "https://fixture.invalid/download",
        ] {
            assert!(test_allowed(uri, &path));
        }
        for uri in [
            "https://fixture.invalid.example",
            "http://user:passwd@localhost",
            "https://fixture.invalid:9999",
            "file:///C:/x",
            "http://localhost.invalid/",
        ] {
            assert!(!test_allowed(uri, &path));
        }
        assert!(!test_allowed("http://localhost/", &dir.join("out.bin")));
        assert!(!test_allowed(
            "http://localhost/",
            &dir.join("another/vh-selftest-99.bin")
        ));
    }
}
