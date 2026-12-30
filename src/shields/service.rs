use super::{Rules, catalog};
use crate::Msg;
use std::{
    cell::RefCell,
    path::PathBuf,
    rc::Rc,
    thread,
    time::{Duration, Instant},
};
use tao::event_loop::EventLoopProxy;

// A pending DOM scan holds only a Weak reference to this ruleset. Updating
// or releasing protection can free it even if the renderer is unresponsive.
pub(super) type Shared = Rc<RefCell<Option<Rc<Rules>>>>;

// A full list compilation leaves many short-lived parser allocations behind.
// Ask only our process heap to decommit unused LFH pages. Never trim live
// working sets, touch a renderer, or wait on the UI thread for this hint.
fn reclaim_parser_memory() -> windows::core::Result<()> {
    use windows::Win32::System::{
        Memory::{GetProcessHeap, HeapOptimizeResources, HeapSetInformation},
        SystemServices::{
            HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION, HEAP_OPTIMIZE_RESOURCES_INFORMATION,
        },
    };
    let info = HEAP_OPTIMIZE_RESOURCES_INFORMATION {
        Version: HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION,
        Flags: 0,
    };
    // SAFETY: process-owned heap, synchronous read of a versioned stack value.
    unsafe {
        HeapSetInformation(
            Some(GetProcessHeap()?),
            HeapOptimizeResources,
            Some(std::ptr::from_ref(&info).cast()),
            std::mem::size_of_val(&info),
        )
    }
}
#[derive(Debug)]
pub enum Update {
    Loaded {
        rules: Box<Rules>,
        after: Duration,
        refreshing: bool,
    },
    Refreshed {
        rules: Option<Box<Rules>>,
        failed: usize,
        after: Duration,
    },
    Failed,
}

pub struct Service {
    pub(super) active: Shared,
    path: PathBuf,
    events: EventLoopProxy<Msg>,
    busy: bool,
    errors: usize,
    next: Option<Instant>,
    compiled: super::compiled::Cache,
}
impl Service {
    pub fn new(path: PathBuf, events: EventLoopProxy<Msg>) -> Self {
        Self {
            active: Rc::default(),
            path,
            events,
            busy: false,
            errors: 0,
            next: None,
            compiled: Default::default(),
        }
    }
    pub fn ready(&self) -> bool {
        self.active.borrow().is_some()
    }
    pub(crate) fn loading(&self) -> bool {
        self.busy
    }
    pub fn count(&self) -> usize {
        self.active.borrow().as_ref().map_or(0, |rules| rules.lists)
    }
    pub fn reader_url(&self, input: &url::Url) -> Option<url::Url> {
        self.active.borrow().as_ref()?.reader_url(input)
    }
    pub fn status(&self) -> String {
        let n = self.count();
        let total = catalog::LISTS.len();
        match (self.busy, self.errors, n) {
            (true, _, 0) => "Preparando filtros…".into(),
            (true, _, _) => format!("{n} de {total} listas  ·  Atualizando…"),
            (false, 0, 0) if !self.ready() => "Ativação ao navegar".into(),
            (false, _, 0) => "Proteção básica  ·  Sem listas locais".into(),
            (false, 0, _) => format!("{n} de {total} listas ativas"),
            (_, errors, _) => format!("{n} de {total} listas  ·  Falhas ao atualizar ({errors})"),
        }
    }

    // The first navigation waits for *local* policy only. No browser URL or
    // per-tab state ever crosses into the update worker.
    pub fn load(&mut self) -> crate::Result<()> {
        if !self.busy && !self.ready() {
            self.spawn(false, false)?
        }
        Ok(())
    }
    pub fn deadline(&self) -> Option<Instant> {
        if self.busy || !self.ready() {
            None
        } else {
            Some(self.next.unwrap_or_else(Instant::now))
        }
    }
    pub fn refresh(&mut self, force: bool) -> crate::Result<()> {
        if !self.busy && (force || self.deadline().is_some_and(|at| at <= Instant::now())) {
            self.next = Some(Instant::now() + Duration::from_secs(3600));
            self.spawn(true, force)?;
        }
        Ok(())
    }
    fn spawn(&mut self, refresh: bool, force: bool) -> crate::Result<()> {
        let events = self.events.clone();
        let dir = self.path.clone();
        let first = !self.ready();
        let cache = self.compiled.clone();
        thread::Builder::new()
            .name("filtros".into())
            .stack_size(4 * 1024 * 1024)
            .spawn(move || {
                let (update, compiled) = std::panic::catch_unwind(|| {
                    // A live engine can still carry digests for its next
                    // retirement. Only a real parse needs the heap hint.
                    let mut compiled = false;
                    let mut prepare = || {
                        let loaded = cache.load(&dir);
                        compiled |= loaded.compiled && loaded.rules.lists != 0;
                        Box::new(loaded.rules)
                    };
                    if first {
                        let rules = prepare();
                        let after = if rules.lists == catalog::LISTS.len() {
                            catalog::next_check(&dir)
                        } else {
                            Duration::ZERO
                        };
                        let local = Update::Loaded {
                            rules,
                            after,
                            refreshing: refresh,
                        };
                        if !refresh {
                            return (local, compiled);
                        }
                        // Even a forced refresh on the empty home screen must
                        // make local filtering available before network I/O.
                        if events.send_event(Msg::Filters(local)).is_err() {
                            return (Update::Failed, false);
                        }
                    }
                    let update = match catalog::refresh(&dir, force) {
                        Ok(result) => Update::Refreshed {
                            rules: (result.changed != 0).then(prepare),
                            failed: result.failed,
                            after: if result.failed == 0 {
                                catalog::next_check(&dir).max(Duration::from_secs(60))
                            } else {
                                Duration::from_secs(3600)
                            },
                        },
                        Err(_) => Update::Failed,
                    };
                    (update, compiled)
                })
                .unwrap_or((Update::Failed, false));
                // Closing the window may race the last validated subscription.
                let _ = events.send_event(Msg::Filters(update));
                if compiled {
                    // Optional OS hint. An unavailable heap policy needs no retry.
                    let _ = reclaim_parser_memory();
                }
            })?;
        self.busy = true;
        Ok(())
    }
    pub fn accept(&mut self, update: Update) -> crate::Result<()> {
        self.busy = false;
        let rules = match update {
            Update::Loaded {
                rules,
                after,
                refreshing,
            } => {
                self.busy = refreshing;
                self.next = Some(Instant::now() + after);
                Some(rules)
            }
            Update::Refreshed {
                rules,
                failed,
                after,
            } => {
                self.next = Some(Instant::now() + after);
                self.errors = failed;
                rules
            }
            Update::Failed => {
                self.next = Some(Instant::now() + Duration::from_secs(3600));
                self.errors = catalog::LISTS.len();
                if !self.ready() {
                    return Err(
                        "Não foi possível preparar o bloqueador. Navegação interrompida.".into(),
                    );
                }
                None
            }
        };
        if let Some(next) = rules {
            *self.active.borrow_mut() = Some(Rc::from(next))
        }
        Ok(())
    }
    pub fn release(&mut self) {
        if !self.busy
            && let Some(rules) = self.active.borrow_mut().take()
            && let Ok(rules) = Rc::try_unwrap(rules)
        {
            self.compiled.retire(self.path.clone(), rules);
        }
    }
}
