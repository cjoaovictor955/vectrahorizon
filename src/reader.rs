//! Lightweight browsing uses its own navigation history.
//! The reader fetches content independently of any WebView retained by the tab.
mod browser;
mod document;
mod paint;
mod routing;
pub(crate) use routing::{Preferences, article};
#[cfg(test)]
mod tests;
mod transport;

use crate::Msg;
use document::Document;
pub(crate) use paint::{advance, deadline};
#[cfg(feature = "dev-mcp")]
pub(crate) use paint::{first_hit, first_paint_us};
use std::{
    cell::Cell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use tao::event_loop::EventLoopProxy;
use url::Url;

const MAX_HISTORY: usize = 32;
const MAX_HOPS: usize = 4;
const MAX_WORKERS: usize = 3;
const BLOCKED: &str = "O filtro de proteção bloqueou este endereço.";
const INVALID: &str =
    "Use um site HTTPS público, como exemplo.com/artigo. Para pesquisar, saia da leitura.";

pub fn address(text: &str) -> Result<Url, &'static str> {
    let raw = text.trim();
    let absolute = raw
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"));
    if !absolute
        && (raw.contains(char::is_whitespace)
            || !raw
                .split(['/', '?', '#'])
                .next()
                .is_some_and(|s| s.contains('.')))
    {
        return Err(INVALID);
    }
    crate::address::resolve(raw)
        .ok()
        .filter(transport::allowed)
        .ok_or(INVALID)
}

struct Visit {
    url: Url,
    scroll: i32,
}

struct Page {
    doc: Rc<Document>,
    scroll: Cell<i32>,
    jump: Cell<Option<usize>>,
}

#[derive(Debug)]
pub struct LinkAction {
    tab: u64,
    generation: u64,
    index: usize,
    background: bool,
}

struct Pending {
    cancel: Arc<AtomicBool>,
    started: Instant,
    redirects: usize,
    dispatched: bool,
}

impl Drop for Pending {
    fn drop(&mut self) {
        // This flag only requests cancellation. The event queue publishes
        // content; a cancelled result can never mutate a later navigation.
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[derive(Debug)]
enum Reply {
    Document(Document),
    Redirect(Url),
}

#[derive(Debug)]
pub struct Completion {
    tab: u64,
    cancel: Arc<AtomicBool>,
    result: Result<Reply, &'static str>,
}

pub struct Loader {
    events: EventLoopProxy<Msg>,
    pub(super) busy: usize,
}

impl Loader {
    pub fn new(events: EventLoopProxy<Msg>) -> Self {
        Self { events, busy: 0 }
    }

    fn launch(
        &mut self,
        tab: u64,
        job: &mut Pending,
        url: Url,
        provider: Option<crate::dns::Provider>,
    ) -> std::io::Result<()> {
        let events = self.events.clone();
        let cancel = job.cancel.clone();
        thread::Builder::new()
            .name("leitura".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(|| fetch(&url, &cancel, provider))
                    .unwrap_or(Err("Não foi possível interpretar esta página."));
                // Even cancelled jobs return their slot. Only shutdown can close the queue.
                let _ = events.send_event(Msg::Read(Box::new(Completion {
                    tab,
                    cancel,
                    result,
                })));
            })?;
        job.dispatched = true;
        self.busy += 1;
        Ok(())
    }
}

fn fetch(
    url: &Url,
    cancel: &AtomicBool,
    provider: Option<crate::dns::Provider>,
) -> Result<Reply, &'static str> {
    let mut doc = match transport::fetch(url, cancel, provider)? {
        transport::Response::Redirect(next) => return Ok(Reply::Redirect(next)),
        transport::Response::Html(text) => document::html(url, &text, cancel)?,
        transport::Response::Plain(text) => document::plain(&text),
    };
    if doc.blocks.is_empty() {
        return Err("Esta página não apresentou texto legível.");
    }
    if doc.title.is_empty() {
        doc.title = url.host_str().unwrap_or("Leitura").to_owned();
    }
    Ok(Reply::Document(doc))
}

// The WebView may still emit title and address changes while covered.
// Keep them separate from the URL and document being read.
pub(crate) struct CoveredSite {
    pub(crate) url: String,
    pub(crate) title: Rc<str>,
}

#[derive(Default)]
pub struct Reader {
    pub(crate) automatic: bool,
    pub(crate) site: Option<CoveredSite>,
    history: Vec<Visit>,
    cursor: usize,
    generation: u64,
    page: Option<Rc<Page>>,
    pending: Option<Pending>,
    error: Option<&'static str>,
}

impl Reader {
    fn invalidate_links(&mut self) {
        // A tab can re-enter reading before a queued click is delivered.
        thread_local! {
            static GENERATION: Cell<u64> = const { Cell::new(0) };
        }
        self.generation = GENERATION.get().wrapping_add(1);
        GENERATION.set(self.generation);
    }

    fn url(&self) -> Option<&Url> {
        self.history.get(self.cursor).map(|h| &h.url)
    }
    fn loading(&self) -> bool {
        self.pending.is_some()
    }
    fn save_position(&mut self) {
        if let (Some(visit), Some(page)) = (self.history.get_mut(self.cursor), self.page.as_ref()) {
            visit.scroll = page.scroll.get();
        }
    }
    fn begin(&mut self) {
        self.error = None;
        self.invalidate_links();
        self.page = None;
        self.pending = Some(Pending {
            cancel: Arc::default(),
            started: Instant::now(),
            redirects: 0,
            dispatched: false,
        });
    }

    fn navigate(&mut self, url: Url) {
        self.save_position();
        let local = self.error.is_none()
            && self.page.is_some()
            && self
                .url()
                .is_some_and(|old| same_document(old, &url) && old.fragment() != url.fragment());
        self.history.truncate(self.cursor + 1);
        if self.history.len() >= MAX_HISTORY {
            self.history.remove(0);
        }
        self.history.push(Visit { url, scroll: 0 });
        self.cursor = self.history.len() - 1;
        if local {
            self.invalidate_links();
            self.restore(true)
        } else {
            self.begin()
        }
    }
    fn go(&mut self, delta: isize) {
        let Some(next) = self
            .cursor
            .checked_add_signed(delta)
            .filter(|&i| i < self.history.len())
        else {
            return;
        };
        self.save_position();
        let local = self.error.is_none()
            && self.page.is_some()
            && same_document(&self.history[self.cursor].url, &self.history[next].url);
        self.cursor = next;
        if local {
            self.invalidate_links();
            self.restore(false)
        } else {
            self.begin()
        }
    }
    fn restore(&self, anchor: bool) {
        if let (Some(visit), Some(page)) = (self.history.get(self.cursor), self.page.as_ref()) {
            page.scroll.set(visit.scroll);
            let target = visit
                .url
                .fragment()
                .filter(|_| anchor)
                .and_then(|f| percent_encoding::percent_decode_str(f).decode_utf8().ok())
                .and_then(|id| page.doc.anchors.get(id.as_ref()))
                .copied();
            page.jump.set(target);
        }
    }
    fn display(&mut self, doc: Document) {
        self.display_shared(Rc::new(doc));
    }
    fn display_shared(&mut self, doc: Rc<Document>) {
        self.pending = None;
        self.page = Some(Rc::new(Page {
            doc,
            scroll: Cell::new(0),
            jump: Cell::new(None),
        }));
        self.restore(self.history.get(self.cursor).is_some_and(|h| h.scroll == 0));
    }

    fn branch(&self, url: Url) -> Self {
        let mut copy = Self {
            automatic: self.automatic,
            ..Self::default()
        };
        let local = self.url().is_some_and(|old| same_document(old, &url));
        copy.navigate(url);
        if local && let Some(page) = &self.page {
            // Same document, independent history and scroll, no second request.
            copy.display_shared(page.doc.clone());
        }
        copy
    }
    fn fail(&mut self, reason: &'static str) {
        self.error = Some(reason);
        self.display(Document::notice("Não foi possível ler", reason));
    }
    fn accept(&mut self, reply: Completion) {
        let Some(job) = self
            .pending
            .as_mut()
            .filter(|p| Arc::ptr_eq(&p.cancel, &reply.cancel))
        else {
            return;
        };
        match reply.result {
            Ok(Reply::Document(doc)) => self.display(doc),
            Err(reason) => self.fail(reason),
            Ok(Reply::Redirect(next)) => {
                let current = &mut self.history[self.cursor].url;
                if job.redirects >= MAX_HOPS || same_document(current, &next) {
                    self.fail("A página redirecionou muitas vezes.");
                } else if !same_site(current, &next) {
                    self.fail("O site redirecionou para outro domínio. Abra o site completo para continuar.");
                } else if self.automatic
                    && (next.domain() != current.domain() || !routing::article(&next))
                {
                    self.fail("O redirecionamento saiu da leitura automática. Use Site completo para continuar.");
                } else {
                    *current = next;
                    job.redirects += 1;
                    job.dispatched = false;
                }
            }
        }
    }

    pub fn blocked(&self) -> u32 {
        u32::from(self.error == Some(BLOCKED))
    }
    pub fn show(&self, tab: u64) {
        paint::bind(self.page.as_ref(), tab, self.generation);
    }
    #[cfg(feature = "dev-mcp")]
    pub fn blocks(&self) -> usize {
        self.page
            .as_ref()
            .filter(|_| self.error.is_none())
            .map_or(0, |p| p.doc.blocks.len())
    }
    #[cfg(feature = "dev-mcp")]
    pub fn error(&self) -> Option<&'static str> {
        self.error
    }
    #[cfg(feature = "dev-mcp")]
    pub(crate) fn scrolled(&self) -> bool {
        self.page.as_ref().is_some_and(|p| p.scroll.get() > 0)
    }
}

#[cfg(feature = "dev-mcp")]
pub(crate) fn check_keyboard(background: bool) -> crate::Result<()> {
    if paint::vh_reader_input(5, 9, 0).flags & 1 == 0
        || paint::vh_reader_input(5, 13, if background { 2 } else { 0 }).flags & 1 == 0
    {
        return Err("O leitor não recebeu as teclas.".into());
    }
    Ok(())
}

pub fn hide() {
    paint::bind(None, 0, 0)
}

fn same_document(a: &Url, b: &Url) -> bool {
    a[..url::Position::AfterQuery] == b[..url::Position::AfterQuery]
}

fn same_site(a: &Url, b: &Url) -> bool {
    fn bare(url: &Url) -> Option<&str> {
        let host = url.host_str()?;
        Some(host.strip_prefix("www.").unwrap_or(host))
    }
    transport::allowed(b) && bare(a) == bare(b)
}
