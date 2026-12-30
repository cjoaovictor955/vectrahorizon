//! Windows x64 C ABI. All calls and window handles belong to Tao's UI thread.
//! Strings are borrowed UTF-16, NUL-terminated, copied synchronously by the shell.
mod choice_page;
use crate::{Browser, Msg, Panel, policy::Mode};
pub(crate) use choice_page::{ChoicePage, Pick};
use std::{
    cell::{Cell, OnceCell},
    rc::Rc,
};
use tao::{event_loop::EventLoopProxy, platform::windows::WindowExtWindows, window::Window};

#[repr(C)]
struct DownloadRow {
    id: u64,
    name: *const u16,
    detail: *const u16,
    primary: *const u16,
    secondary: *const u16,
    progress: i32,
    flags: i32,
}

unsafe extern "C" {
    fn vh_dns(
        selected: i32,
        system: i32,
        confirmation: i32,
        enabled: i32,
        waiting: i32,
        status: *const u16,
        details: *const u16,
    ) -> i32;
    fn vh_init(hwnd: isize, integrated: i32) -> i32;
    fn vh_customize() -> i32;
    #[cfg(feature = "dev-mcp")]
    fn vh_test_style() -> i32;
    #[cfg(feature = "dev-mcp")]
    fn vh_test_work_filter() -> i32;
    #[cfg(feature = "dev-mcp")]
    fn vh_test_download_pages() -> i32;
    fn vh_done();
    fn vh_tab_count(count: i32, removed: i32) -> i32;
    fn vh_tab(index: i32, title: *const u16, flags: i32, id: u64) -> i32;
    fn vh_update_tab(index: i32, title: *const u16, flags: i32, id: u64) -> i32;
    fn vh_swap_tabs(a: i32, b: i32) -> i32;
    fn vh_refresh_order(index: i32, id: u64) -> i32;
    fn vh_group(index: i32, id: i32, name: *const u16, color: i32, collapsed: i32) -> i32;
    fn vh_edit_group(at: i32, name: *mut u16, color: *mut i32, rename: i32) -> i32;
    #[cfg(feature = "dev-mcp")]
    fn vh_test_edit() -> i32;
    #[cfg(feature = "dev-mcp")]
    fn vh_test_shield() -> i32;
    #[cfg(feature = "dev-mcp")]
    fn vh_test_overlay(visible: i32) -> i32;
    #[cfg(feature = "dev-mcp")]
    fn vh_test_paint(timings: *mut f64, count: i32, area: *mut f64, bytes: *mut usize) -> i32;
    #[cfg(feature = "dev-mcp")]
    fn vh_test_motion(timings: *mut f64, area: *mut f64) -> i32;
    #[cfg(feature = "dev-mcp")]
    fn vh_test_drag() -> i32;
    #[cfg(feature = "dev-mcp")]
    fn vh_test_link_drop() -> i32;
    #[cfg(feature = "dev-mcp")]
    fn vh_test_strip(phase: i32, timings: *mut f64) -> i32;
    #[cfg(feature = "dev-mcp")]
    fn vh_test_home_switch(prepare: i32) -> i32;
    #[cfg(feature = "dev-mcp")]
    fn vh_test_close_hover(prepare: i32) -> i32;
    #[cfg(feature = "dev-mcp")]
    fn vh_test_link(x: i32, y: i32) -> f64;
    #[cfg(feature = "dev-mcp")]
    fn vh_tab_matches(index: i32, title: *const u16, flags: i32) -> i32;
    fn vh_zoom(percent: i32);
    fn vh_show(
        index: i32,
        home: i32,
        loading: i32,
        mode: i32,
        readable: i32,
        url: *const u16,
        site: *const u16,
    ) -> i32;
    fn vh_read(out: *mut u16, capacity: i32) -> i32;
    fn vh_panel(
        kind: i32,
        status: *const u16,
        blocked: u32,
        paused: i32,
        count: u32,
        pending: i32,
        private_level: i32,
        restore_tabs: i32,
    ) -> i32;
    fn vh_row(row: *const DownloadRow) -> i32;
    fn vh_progress(id: u64, progress: i32, detail: *const u16) -> i32;
    fn vh_counter(blocked: u32);
    #[cfg(not(feature = "dev-mcp"))]
    fn vh_update_notice(version: *const u16, installed: i32, selected: i32);
    #[cfg(not(feature = "dev-mcp"))]
    fn vh_update_status(message: *const u16, busy: i32);
    fn vh_guard(enabled: i32) -> i32;
    fn vh_locked() -> i32;
    fn vh_set_path(text: *const u16) -> i32;
    fn vh_path(out: *mut u16, capacity: i32) -> i32;
    fn vh_editing() -> i32;
    fn vh_unlock();
    fn vh_focus_panel();
    #[cfg(not(feature = "dev-mcp"))]
    fn vh_confirm() -> i32;
    fn vh_key(key: u32) -> i32;
    fn vh_queue_modifier() -> i32;
    fn vh_focus();
    fn vh_root_focused() -> i32;
    fn vh_menu(kind: i32, preference: i32) -> i32;
    fn vh_choices(rows: *const ChoiceRow, count: usize) -> i32;
    fn vh_state() -> i32;
    fn vh_pressure() -> i32;
    #[cfg(not(feature = "dev-mcp"))]
    fn vh_error(text: *const u16);
}
thread_local! {
    static EVENTS: OnceCell<EventLoopProxy<Msg>> = const {OnceCell::new()};
}

// SAFETY: this executable owns the symbol. No foreign pointers, locks or direct
// browser operations in a Win32 callback. Late events may race event-loop exit.
#[unsafe(no_mangle)]
extern "C" fn vh_action(action: i32) {
    post(Msg::Command(action));
}
// SAFETY: fixed-width values only. Rust resolves both IDs after the Win32 callback.
#[unsafe(no_mangle)]
extern "C" fn vh_arrange(source: u64, target: u64, op: i32) {
    post(Msg::Arrange(source, target, op));
}

// SAFETY: the native drop target holds one locked HGLOBAL containing len
// initialized UTF-16 units, aligned and read-only until this call returns.
#[unsafe(no_mangle)]
unsafe extern "C" fn vh_drop_link(tab: u64, private: i32, ptr: *const u16, len: usize) -> i32 {
    if ptr.is_null() || !(1..=16_384).contains(&len) {
        return 0;
    }
    // SAFETY: the bounded slice borrows the locked allocation only for decoding.
    let Ok(raw) = String::from_utf16(unsafe { std::slice::from_raw_parts(ptr, len) }) else {
        return 0;
    };
    let Some(url) = crate::address::dropped(&raw, private != 0) else {
        return 0;
    };
    #[cfg(feature = "dev-mcp")]
    if !crate::mcp::ai_allows(url.as_str()) {
        return 0;
    }
    if crate::google::blocked_request(url.as_str()) {
        return 0;
    }
    post(Msg::Dropped(tab, url));
    1
}
// SAFETY: stable integer IDs only. Rust rechecks the visible scope when dequeued.
#[unsafe(no_mangle)]
extern "C" fn vh_download_action(id: u64, primary: i32) {
    post(Msg::DownloadAction(id, primary != 0));
}
pub(crate) fn proxy() -> crate::Result<EventLoopProxy<Msg>> {
    EVENTS
        .with(|events| events.get().cloned())
        .ok_or_else(|| "Janela indisponível.".into())
}
pub fn post(message: Msg) {
    let _ = EVENTS.try_with(|events| {
        if let Some(proxy) = events.get() {
            let _ = proxy.send_event(message);
        }
    });
}
#[cfg(not(feature = "dev-mcp"))]
pub(super) fn update_notice(version: &str, installed: bool, selected: bool) {
    // SAFETY: the Tao UI thread passes canonical ASCII version digits and dots,
    // copied as terminated UTF-16 by the shell before this call returns.
    unsafe { vh_update_notice(wide(version).as_ptr(), installed.into(), selected.into()) }
}
#[cfg(not(feature = "dev-mcp"))]
pub(super) fn update_status(message: &str, busy: bool) {
    // SAFETY: the UI thread copies the terminated UTF-16 text before returning.
    unsafe { vh_update_status(wide(message).as_ptr(), busy.into()) }
}
pub(super) fn wide(s: &str) -> Vec<u16> {
    let mut out = Vec::new();
    write_wide(&mut out, s);
    out
}

fn write_wide(out: &mut Vec<u16>, s: &str) {
    out.clear();
    out.reserve_exact(s.len() + 1);
    out.extend(s.encode_utf16().take_while(|&x| x != 0));
    out.push(0);
}

// Most toolbar updates have no panel text. The native side needs an empty
// string in those cases; a null pointer would mean "keep the previous value".
fn panel_text(s: &str) -> std::borrow::Cow<'static, [u16]> {
    if s.is_empty() {
        std::borrow::Cow::Borrowed(&[0])
    } else {
        std::borrow::Cow::Owned(wide(s))
    }
}

#[repr(C)]
struct ChoiceRow {
    title: *const u16,
    hint: *const u16,
    action: i32,
    flags: i32,
}
const _: () = assert!(size_of::<ChoiceRow>() == 24 && align_of::<ChoiceRow>() == 8);

pub(crate) struct Choice {
    title: Vec<u16>,
    hint: Vec<u16>,
    flags: i32,
    enabled: bool,
}

impl Choice {
    pub(crate) fn new(title: &str, hint: &str) -> Self {
        Self {
            title: wide(title),
            hint: wide(hint),
            flags: 0,
            enabled: true,
        }
    }
    pub(crate) fn heading(title: &str, hint: &str) -> Self {
        Self {
            enabled: false,
            ..Self::new(title, hint).detail()
        }
    }
    pub(crate) fn divider(mut self) -> Self {
        self.flags |= 1;
        self
    }
    pub(crate) fn checked(mut self, on: bool) -> Self {
        if on {
            self.flags |= 2;
        }
        self
    }
    pub(crate) fn detail(mut self) -> Self {
        self.flags |= 4;
        self
    }
    // The percent stays in the accessible label. Native drawing reads the
    // optional meter from the upper bits, without parsing localized text.
    pub(crate) fn volume_meter(mut self, percent: u16) -> Self {
        self.flags |= 16 | (i32::from(percent.min(500)) << 8);
        self
    }
    pub(crate) fn bookmark(mut self) -> Self {
        self.flags |= 8;
        self
    }
}

// One-based index, including headings. Zero means dismissed.
pub(crate) fn choices(items: &[Choice]) -> crate::Result<usize> {
    if !(1..=64).contains(&items.len()) {
        return Err("Quantidade de opções inválida.".into());
    }
    let rows: Vec<_> = items
        .iter()
        .enumerate()
        .map(|(i, item)| ChoiceRow {
            title: item.title.as_ptr(),
            hint: item.hint.as_ptr(),
            action: if item.enabled { i as i32 + 1 } else { 0 },
            flags: item.flags,
        })
        .collect();
    // SAFETY: x64 C ABI. All UTF-16 buffers and rows are borrowed through the
    // synchronous call on the creating STA. No Rust reference is retained.
    let selected = unsafe { vh_choices(rows.as_ptr(), rows.len()) };
    if selected == 0 || rows.iter().any(|row| row.action == selected) {
        Ok(selected as usize)
    } else {
        Err("Não foi possível abrir as opções.".into())
    }
}
#[cfg(not(feature = "dev-mcp"))]
pub fn error(text: &str) {
    // SAFETY: temporary string lives through the modal call.
    unsafe { vh_error(wide(text).as_ptr()) }
}
pub fn shortcut(key: u32) -> i32 {
    // SAFETY: scalar virtual key, queried on the UI thread.
    unsafe { vh_key(key) }
}
pub fn queue_modifier() -> bool {
    // SAFETY: scalar result, queried on the thread dispatching NewWindowRequested.
    unsafe { vh_queue_modifier() != 0 }
}
type CachedTab = (Rc<str>, i32, u64, Option<Rc<crate::tabs::Group>>);
fn content_matches(slot: &CachedTab, tab: &crate::Tab, flags: i32) -> bool {
    slot.2 == tab.id && slot.1 == flags && Rc::ptr_eq(&slot.0, &tab.title)
}
fn group_matches(slot: &CachedTab, tab: &crate::Tab) -> bool {
    match (&slot.3, &tab.group) {
        (Some(a), Some(b)) => Rc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}
pub struct Shell {
    rendered_tab: Cell<Option<u64>>,
    header: Cell<u32>,
    // Immutable titles share the tab's existing allocation. No string
    // pointers are retained across the C boundary.
    strip: Cell<Vec<CachedTab>>,
}
fn tab_flags(t: &crate::Tab) -> i32 {
    let (save, duplicate) = t.link_actions();
    i32::from(t.reader.is_none() && t.sleep.asleep())
        | (i32::from(t.protected) << 1)
        | (i32::from(t.private) << 2)
        | (i32::from(t.reader.is_some()) << 3)
        | (i32::from(t.queued.is_some()) << 4)
        | (i32::from(t.reader.as_ref().is_some_and(|r| r.automatic)) << 5)
        | (i32::from(t.parked.is_some()) << 6)
        | (i32::from(t.interrupted) << 8)
        | (i32::from(t.audio && !t.private) << 9)
        | (i32::from(t.muted && !t.private) << 10)
        | (i32::from(t.mix == crate::audio::Mix::Solo) << 15)
        | (i32::from(t.mix == crate::audio::Mix::Quiet) << 16)
        | (i32::from(!t.private && t.sound_controls()) << 17)
        | (i32::from(duplicate) << 18)
        | (i32::from(t.pinned) << 19)
        | (i32::from(t.pane.is_some()) << 20)
        | (i32::from(t.game) << 21)
        | (i32::from(save) << 22)
        | (i32::from(t.can_pair()) << 23)
        | (i32::from(t.home()) << 11)
        | (i32::from(t.vpn.active()) << 12)
        | (t.vpn.tor().map_or(0, |s| s.status() as i32) << 13)
        | (i32::from(
            !t.private
                && t.reader.is_none()
                && t.view.is_some()
                && !t.loading
                && t.page.has_document()
                && t.url.starts_with("https://"),
        ) << 7)
}
impl Shell {
    pub fn start(window: &Window, events: EventLoopProxy<Msg>) -> Result<Self, &'static str> {
        EVENTS
            .with(|cell| cell.set(events))
            .map_err(|_| "Interface já inicializada")?;
        let owner = Self {
            rendered_tab: Cell::new(None),
            header: Cell::new(0),
            strip: Cell::default(),
        };
        // SAFETY: parent outlives the shell in Browser and remains on this thread.
        if unsafe { vh_init(window.hwnd(), i32::from(!window.is_decorated())) } == 0 {
            return Err("Falha ao iniciar a interface do Windows");
        }
        Ok(owner)
    }
    pub fn update_download(&self, id: u64, progress: i32, detail: &str) -> bool {
        let detail = wide(detail);
        // SAFETY: the shell copies the terminated string synchronously on the UI thread.
        unsafe { vh_progress(id, progress, detail.as_ptr()) != 0 }
    }
    pub fn update_tab(&self, index: usize, tab: &crate::Tab) -> bool {
        let flags = tab_flags(tab);
        let mut strip = self.strip.take();
        let Some(slot) = strip.get_mut(index) else {
            return false;
        };
        // A local update cannot move owners or change the native group layout.
        if slot.2 != tab.id || !group_matches(slot, tab) {
            self.strip.set(strip);
            return false;
        }
        // vh_update_tab invalidates even when the event has no visible effect.
        if content_matches(slot, tab, flags) {
            self.strip.set(strip);
            return true;
        }
        let title = (!Rc::ptr_eq(&slot.0, &tab.title)).then(|| wide(&tab.title));
        // SAFETY: null keeps the current title, otherwise borrowed until this call returns.
        if unsafe {
            vh_update_tab(
                index as i32,
                title.as_ref().map_or(std::ptr::null(), |t| t.as_ptr()),
                flags,
                tab.id,
            )
        } == 0
        {
            return false;
        }
        if title.is_some() {
            slot.0 = tab.title.clone();
        }
        slot.1 = flags;
        self.strip.set(strip);
        true
    }
    pub fn refresh_order(&self, tabs: &[crate::Tab], active: usize) -> Result<bool, &'static str> {
        if self.rendered_tab.get() != Some(tabs[active].id) {
            return Ok(false);
        }
        self.sync_strip(tabs)?;
        // SAFETY: UI thread. The native window checks both index and stable ID.
        Ok(unsafe { vh_refresh_order(active as i32, tabs[active].id) != 0 })
    }
    fn sync_strip(&self, tabs: &[crate::Tab]) -> Result<(), &'static str> {
        // On any partial failure leave the cache empty: the next frame must
        // retransmit every slot, including indices reused after closing tabs.
        let mut strip = self.strip.take();
        if !(1..=128).contains(&tabs.len()) {
            return Err("Quantidade de abas inválida");
        }
        if strip.len() != tabs.len() {
            // An active index can stay unchanged when its tab closes. Match
            // stable IDs, even for adjacent tabs with identical titles.
            let removed = if strip.len() == tabs.len() + 1 {
                strip
                    .iter()
                    .zip(tabs)
                    .position(|(old, new)| old.2 != new.id)
                    .unwrap_or(tabs.len()) as i32
            } else {
                -1
            };
            // SAFETY: bounded count and slot or -1. Native code owns its copy.
            if unsafe { vh_tab_count(tabs.len() as i32, removed) } == 0 {
                return Err("Memória insuficiente para as abas");
            }
            if removed >= 0 {
                strip.remove(removed as usize);
            }
        }
        strip.truncate(tabs.len());
        let mut text = Vec::new();
        for (i, tab) in tabs.iter().enumerate() {
            let flags = tab_flags(tab);
            // Only a structural edit changes the ID in an existing slot.
            // Swap owners in both caches, keeping favicon pixels and titles intact.
            if strip.get(i).is_some_and(|slot| slot.2 != tab.id)
                && let Some(j) = (i + 1..strip.len()).find(|&j| strip[j].2 == tab.id)
            {
                // SAFETY: both indices are within the synchronized native strip.
                if unsafe { vh_swap_tabs(i as i32, j as i32) } == 0 {
                    return Err("Falha ao mover a aba");
                }
                strip.swap(i, j);
            }
            let old = strip.get(i);
            let group_changed = old.is_none_or(|slot| !group_matches(slot, tab));
            if group_changed {
                let group = tab.group.as_deref();
                let name = group.map_or(std::ptr::null(), |g| {
                    write_wide(&mut text, &g.name);
                    text.as_ptr()
                });
                // SAFETY: the native copy finishes before text is reused. ID 0 clears it.
                if unsafe {
                    vh_group(
                        i as i32,
                        group.map_or(0, |g| g.id.into()),
                        name,
                        group.map_or(0, |g| g.color.into()),
                        i32::from(group.is_some_and(|g| g.collapsed)),
                    )
                } == 0
                {
                    return Err("Falha ao atualizar o grupo");
                }
            }
            if old.is_some_and(|slot| content_matches(slot, tab, flags)) {
                if group_changed {
                    strip[i].3 = tab.group.clone();
                }
                continue;
            }
            let replaced = old.is_none_or(|slot| slot.2 != tab.id);
            let title = if replaced || old.is_some_and(|v| !Rc::ptr_eq(&v.0, &tab.title)) {
                write_wide(&mut text, &tab.title);
                text.as_ptr()
            } else {
                std::ptr::null()
            };
            // SAFETY: null keeps this tab's title. The shell copies text before reuse.
            if unsafe { vh_tab(i as i32, title, flags, tab.id) } == 0 {
                return Err("Falha ao atualizar o título da aba");
            }
            if replaced {
                tab.page.icon.show(i);
            }
            let next = (tab.title.clone(), flags, tab.id, tab.group.clone());
            if let Some(slot) = strip.get_mut(i) {
                *slot = next;
            } else {
                strip.push(next);
            }
        }
        self.strip.set(strip);
        Ok(())
    }
    #[cfg(feature = "dev-mcp")]
    pub fn test_edit(&self) -> bool {
        // SAFETY: the offline test runs on the shell's own thread with an empty address bar.
        unsafe { vh_test_edit() != 0 }
    }
    #[cfg(feature = "dev-mcp")]
    pub fn test_shield(&self) -> bool {
        // SAFETY: synchronous messages to our own toolbar on the UI thread.
        unsafe { vh_test_shield() != 0 }
    }
    #[cfg(feature = "dev-mcp")]
    pub fn test_overlay(&self, visible: bool) -> bool {
        // SAFETY: queries our child window synchronously on the UI thread.
        unsafe { vh_test_overlay(visible.into()) != 0 }
    }
    #[cfg(feature = "dev-mcp")]
    pub fn test_paint(&self) -> bool {
        const SAMPLES: usize = 21;
        let mut times = [0.0; SAMPLES * 3];
        let mut area = 0.0;
        let mut bytes = [0usize; 2];
        // SAFETY: the UI thread fills three groups of SAMPLES, one area and two sizes synchronously.
        if unsafe {
            vh_test_paint(
                times.as_mut_ptr(),
                SAMPLES as i32,
                &mut area,
                bytes.as_mut_ptr(),
            )
        } == 0
        {
            return false;
        }
        println!(
            "Início · pixels RGB idênticos · bitmap completo {} bytes · faixa {} bytes",
            bytes[0], bytes[1]
        );
        for (label, group) in ["Início", "Atalhos", "Barra"]
            .into_iter()
            .zip(times.as_chunks_mut::<SAMPLES>().0)
        {
            group.sort_by(f64::total_cmp);
            println!(
                "{label} · pintura nativa · mediana {:.3} ms · p95 {:.3} ms",
                group[SAMPLES / 2],
                group[19]
            );
        }
        println!(
            "Maior região de atualização dos atalhos = {:.2}%",
            area * 100.
        );
        area > 0. && area < 0.25
    }
    #[cfg(feature = "dev-mcp")]
    pub fn test_motion(&self) -> bool {
        let mut times = [0.; 24];
        let mut area = 0.;
        // SAFETY: the synchronous test writes three sequences of eight frames and one area.
        if unsafe { vh_test_motion(times.as_mut_ptr(), &mut area) } == 0 {
            return false;
        }
        times.sort_by(f64::total_cmp);
        println!(
            "Indicador · mediana {:.3} ms · p95 {:.3} ms · área máxima {:.3}%",
            (times[11] + times[12]) / 2.,
            times[22],
            area * 100.
        );
        area > 0. && area < 0.01
    }
    #[cfg(feature = "dev-mcp")]
    pub fn test_drag(&self) -> bool {
        // SAFETY: synchronous UI-thread test with three disposable tabs.
        unsafe { vh_test_drag() != 0 }
    }
    #[cfg(feature = "dev-mcp")]
    pub fn test_link_drop(&self) -> bool {
        // SAFETY: the UI thread owns the native panel and the OLE apartment.
        unsafe { vh_test_link_drop() != 0 }
    }
    #[cfg(feature = "dev-mcp")]
    pub fn test_strip(&self, phase: i32) -> bool {
        let mut samples = [0.; 10];
        // SAFETY: ten writable f64 slots, only borrowed during the UI-thread call.
        if unsafe { vh_test_strip(phase, samples.as_mut_ptr()) } == 0 {
            return false;
        }
        if samples[0] > 0. {
            samples.sort_by(f64::total_cmp);
            println!(
                "Abas · fase {phase} · mediana {:.3} ms · máximo {:.3} ms",
                (samples[4] + samples[5]) / 2.,
                samples[9]
            );
        }
        true
    }
    #[cfg(feature = "dev-mcp")]
    pub fn test_home_switch(&self, prepare: bool) -> bool {
        // SAFETY: the test uses only the UI thread and the shell's own client coordinates.
        unsafe { vh_test_home_switch(prepare.into()) != 0 }
    }
    #[cfg(feature = "dev-mcp")]
    pub fn test_close_hover(&self, prepare: bool) -> bool {
        // SAFETY: Runs synchronously on the UI thread with a boolean argument.
        unsafe { vh_test_close_hover(prepare.into()) != 0 }
    }
    #[cfg(feature = "dev-mcp")]
    pub fn test_reader_paint(&self, hit: (i32, i32)) -> bool {
        let mut times = [0.0; 20];
        let mut worst = 0.0_f64;
        for (i, ms) in times.iter_mut().enumerate() {
            let (x, y) = if i % 2 == 0 { hit } else { (-1, -1) };
            let start = std::time::Instant::now();
            // SAFETY: only passes physical coordinates to our own panel on the UI thread.
            let area = unsafe { vh_test_link(x, y) };
            *ms = start.elapsed().as_secs_f64() * 1000.;
            if !area.is_finite() || area <= 0. {
                return false;
            }
            worst = worst.max(area);
        }
        times.sort_by(f64::total_cmp);
        println!(
            "Link de leitura · mediana {:.3} ms · maior superfície {:.2}%",
            (times[9] + times[10]) / 2.,
            worst * 100.
        );
        worst < 0.35
    }
    #[cfg(feature = "dev-mcp")]
    pub fn tab_matches(&self, index: usize, tab: &crate::Tab) -> bool {
        // SAFETY: the native comparison only borrows the terminated title for this call.
        unsafe { vh_tab_matches(index as i32, wide(&tab.title).as_ptr(), tab_flags(tab)) != 0 }
    }
    pub fn viewport(&self, window: &Window) -> wry::Rect {
        let size = window.inner_size();
        let h = self.header.get();
        wry::Rect {
            position: tao::dpi::PhysicalPosition::new(0, h as i32).into(),
            size: tao::dpi::PhysicalSize::new(size.width, size.height.saturating_sub(h)).into(),
        }
    }
    pub fn sync(&self, browser: &Browser, update_url: bool) -> Result<(), &'static str> {
        let tabs = &browser.tabs;
        let active = browser.active;
        let current = browser.current();
        let scope = browser.scope();
        let status = if browser.panel == Panel::Protection {
            browser.filters.status()
        } else {
            String::new()
        };
        // Keep a draft only when the last successful frame belongs to this
        // same tab. A failed activation or a reused index may cross profiles.
        let same_tab = self.rendered_tab.take() == Some(current.id);
        let address = (update_url || !same_tab).then(|| panel_text(&current.url));
        if let Some(reader) = &current.reader
            && !browser.panel.covers_page()
        {
            reader.show(current.id);
        } else {
            crate::reader::hide();
        }
        // SAFETY: up to 128 tabs; native side copies each string within the call.
        unsafe {
            let dns = browser.dns_display();
            if vh_dns(
                dns.selected,
                dns.windows.into(),
                dns.confirmation,
                dns.enabled.into(),
                dns.waiting.into(),
                panel_text(&dns.status).as_ptr(),
                panel_text(&dns.details).as_ptr(),
            ) == 0
            {
                return Err("Falha ao preparar o seletor de DNS.");
            }
            let (transfers, pending) = browser.downloads.indicators(scope);
            if vh_panel(
                match browser.panel {
                    Panel::Page => 0,
                    Panel::Downloads => 1,
                    Panel::Protection => 2,
                    Panel::Save(_) => 3,
                    Panel::Privacy => 4,
                    Panel::Dns => 5,
                    Panel::Settings => 6,
                },
                panel_text(&status).as_ptr(),
                current.blocked(),
                (current.reader.is_none() && current.page.paused()).into(),
                transfers as u32,
                pending.into(),
                if current.private {
                    current.page.private_level()
                } else {
                    browser.private_default
                } as i32,
                browser.restore_tabs.into(),
            ) == 0
            {
                return Err("Falha ao preparar o painel.");
            }
            if browser.panel == Panel::Downloads {
                // vh_row copies all four strings before returning. Keep the
                // buffers local to this frame, including in private windows.
                let mut name = Vec::new();
                let mut detail = Vec::new();
                let mut primary = Vec::new();
                let mut secondary = Vec::new();
                browser.downloads.visit_rows(scope, |row| {
                    write_wide(&mut name, &row.name);
                    write_wide(&mut detail, &row.detail);
                    write_wide(&mut primary, row.primary);
                    write_wide(&mut secondary, row.secondary);
                    if vh_row(&DownloadRow {
                        id: row.id,
                        name: name.as_ptr(),
                        detail: detail.as_ptr(),
                        primary: primary.as_ptr(),
                        secondary: secondary.as_ptr(),
                        progress: row.progress,
                        flags: i32::from(row.pending) | (i32::from(row.risky) << 1),
                    }) == 0
                    {
                        return Err("Falha ao exibir downloads.");
                    }
                    Ok(())
                })?;
            }
            self.sync_strip(tabs)?;
            let m = match browser.mode {
                Mode::Economy => 0,
                Mode::Adaptive => 1,
                Mode::Fast => 2,
            };
            let site = browser.site.as_ref().map(|s| wide(&s.origin));
            vh_zoom(current.page.navigation.zoom_percent().into());
            let height = vh_show(
                active as i32,
                i32::from(current.home()),
                i32::from(current.loading),
                m,
                // Reader eligibility belongs to the active toolbar only.
                i32::from(current.can_read()),
                address.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
                site.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
            );
            if height <= 0 {
                return Err("O Windows não confirmou a atualização da interface.");
            }
            self.rendered_tab.set(Some(current.id));
            self.header.set(height as u32);
            Ok(())
        }
    }
    pub fn exclude_capture(&self, enabled: bool) -> Result<(), &'static str> {
        // SAFETY: the owned top-level HWND remains alive until this shell drops.
        if unsafe { vh_guard(enabled.into()) } == 0 {
            return Err("O Windows não confirmou a alteração da proteção contra captura.");
        }
        Ok(())
    }
    pub fn confirm_cancel(&self) -> bool {
        // SAFETY: modal dialog on the creating thread. No dialog during MCP.
        #[cfg(not(feature = "dev-mcp"))]
        unsafe {
            vh_confirm() != 0
        }
        #[cfg(feature = "dev-mcp")]
        false
    }
    pub fn zoom(&self, percent: u16) {
        // SAFETY: UI thread only, no borrowed buffers.
        unsafe { vh_zoom(percent.into()) }
    }
    pub fn editing(&self) -> bool {
        // SAFETY: reads a flag belonging to this STA window.
        unsafe { vh_editing() != 0 }
    }
    pub fn locked(&self) -> bool {
        // SAFETY: reads a flag belonging to this STA window.
        unsafe { vh_locked() != 0 }
    }
    pub fn unlock(&self) {
        // SAFETY: toggles only this window's privacy cover.
        unsafe { vh_unlock() }
    }
    pub fn counter(&self, blocked: u32) {
        // SAFETY: value copied synchronously while shell is live.
        unsafe { vh_counter(blocked) }
    }
    pub fn focus_panel(&self) {
        // SAFETY: live shell and child controls on the UI thread.
        unsafe { vh_focus_panel() }
    }
    pub fn set_path(&self, path: &str) -> Result<(), &'static str> {
        if path.encode_utf16().count() >= 1024 {
            return Err("O caminho é longo demais.");
        }
        // SAFETY: the separate destination edit copies this string immediately.
        if unsafe { vh_set_path(wide(path).as_ptr()) } == 0 {
            return Err("Não foi possível editar o destino.");
        }
        Ok(())
    }
    pub fn path(&self) -> Option<String> {
        let mut data = [0u16; 1024];
        // SAFETY: length includes room for the terminating NUL.
        let n = unsafe { vh_path(data.as_mut_ptr(), data.len() as i32) };
        String::from_utf16(data.get(..usize::try_from(n).ok()?)?).ok()
    }
    pub fn input(&self) -> Option<String> {
        let mut data = vec![0u16; 16385];
        // SAFETY: capacity is in UTF-16 elements, includes the terminator.
        let n = unsafe { vh_read(data.as_mut_ptr(), data.len() as i32) };
        let text = data.get(..usize::try_from(n).ok()?)?;
        String::from_utf16(text).ok()
    }
    // SAFETY: these calls use the current shell's initialized UI handles only.
    pub fn focus(&self) {
        unsafe { vh_focus() }
    }
    pub fn root_focused(&self) -> bool {
        unsafe { vh_root_focused() != 0 }
    }
    pub fn group_editor(
        &self,
        at: usize,
        name: &str,
        color: u8,
        rename: bool,
    ) -> crate::Result<Option<(String, u8)>> {
        let mut buf = [0u16; 33];
        for (dest, unit) in buf[..32].iter_mut().zip(name.encode_utf16()) {
            *dest = unit;
        }
        let mut index = i32::from(color);
        // SAFETY: synchronous modal editor borrows exactly 33 UTF-16 units and one i32.
        match unsafe { vh_edit_group(at as i32, buf.as_mut_ptr(), &mut index, rename.into()) } {
            0 => Ok(None),
            1 => {
                let len = buf
                    .iter()
                    .position(|&v| v == 0)
                    .ok_or("Nome de grupo incompleto")?;
                Ok(Some((
                    String::from_utf16(&buf[..len])?,
                    u8::try_from(index)?,
                )))
            }
            _ => Err("Não foi possível abrir o editor de grupos.".into()),
        }
    }
    pub fn menu(&self, kind: i32, preference: i32) -> i32 {
        // SAFETY: synchronously owns the menu on the UI thread. Only scalar action IDs cross the ABI.
        unsafe { vh_menu(kind, preference) }
    }
    pub fn customize(&self) -> crate::Result<()> {
        // SAFETY: the shell and owned editor live on this same UI thread.
        if unsafe { vh_customize() } == 0 {
            return Err("Não foi possível abrir Personalizar.".into());
        }
        Ok(())
    }
    #[cfg(feature = "dev-mcp")]
    pub fn test_panels(&self) -> crate::Result<()> {
        // SAFETY: called from the self-test on the UI thread. Both fixtures
        // own all their rows and destroy their controls before returning.
        if unsafe { vh_test_work_filter() } == 0 {
            return Err("Falha na filtragem ou seleção do link em Trabalho.".into());
        }
        if unsafe { vh_test_download_pages() } == 0 {
            return Err("Falha na paginação ou no foco em Downloads.".into());
        }
        Ok(())
    }
    #[cfg(feature = "dev-mcp")]
    pub fn test_style(&self) -> bool {
        // SAFETY: exercise the editor on its own UI thread, with no retained pointers.
        unsafe { vh_test_style() != 0 }
    }
    pub fn state(&self) -> i32 {
        unsafe { vh_state() }
    }
    pub fn pressure(&self) -> bool {
        unsafe { vh_pressure() != 0 }
    }
}
impl Drop for Shell {
    fn drop(&mut self) {
        crate::reader::hide();
        // SAFETY: unique owner; all native children are destroyed before parent.
        unsafe { vh_done() }
    }
}

#[cfg(test)]
mod strip_tests {
    use super::*;

    #[test]
    fn cached_strip_distinguishes_hidden_audio_from_visible_changes() {
        let mut tab = crate::Tab::new(1, 0, true);
        tab.title = "Janela 🪟".into();
        let slot = (tab.title.clone(), tab_flags(&tab), tab.id, None);
        tab.audio = true;
        assert!(content_matches(&slot, &tab, tab_flags(&tab)));
        assert!(group_matches(&slot, &tab));
        tab.id += 1;
        assert!(!content_matches(&slot, &tab, tab_flags(&tab)));
        tab.id = slot.2;
        tab.private = false;
        assert!(!content_matches(&slot, &tab, tab_flags(&tab)));
        tab.private = true;
        tab.title = "Outro título".into();
        assert!(!content_matches(&slot, &tab, tab_flags(&tab)));
        tab.group = Some(crate::tabs::Group::new(1, "Equipe", 0, false).unwrap());
        assert!(!group_matches(&slot, &tab));
    }

    #[test]
    fn wide_buffer_replaces_previous_text_without_leaking_a_suffix() {
        let mut buffer = wide("Primeira transferência 🪟");
        let capacity = buffer.capacity();
        for text in ["Ação 🚀", "", "fim\0ignorado", "Á"] {
            write_wide(&mut buffer, text);
            let expected = text.split('\0').next().unwrap();
            assert!(
                buffer
                    .iter()
                    .copied()
                    .eq(expected.encode_utf16().chain([0]))
            );
            assert_eq!(buffer.capacity(), capacity);
        }
    }
}

#[cfg(test)]
mod shortcut_tests {
    use super::shortcut;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SetKeyboardState, VIRTUAL_KEY, VK_CONTROL, VK_F9, VK_LCONTROL, VK_LMENU, VK_LWIN, VK_MENU,
        VK_NEXT, VK_PRIOR, VK_RMENU, VK_SHIFT, VK_TAB,
    };

    // Use a disposable thread's local key table. No key events are sent to Windows.
    fn keys(modifiers: &[VIRTUAL_KEY], key: u8) -> i32 {
        let mut state = [0; 256];
        for k in modifiers {
            state[usize::from(k.0)] = 0x80;
        }
        // SAFETY: the entire input-state table is initialized and remains live for the call.
        unsafe { SetKeyboardState(&state) }.expect("test thread keyboard state");
        shortcut(u32::from(key))
    }

    #[test]
    fn only_plain_control_defers_a_link() {
        std::thread::spawn(|| {
            for modifiers in [
                &[][..],
                &[VK_CONTROL, VK_SHIFT],
                &[VK_CONTROL, VK_MENU],
                &[VK_CONTROL, VK_MENU, VK_RMENU],
                &[VK_CONTROL, VK_LWIN],
            ] {
                keys(modifiers, b'0');
                assert!(!super::queue_modifier());
            }
            keys(&[VK_CONTROL], b'0');
            assert!(super::queue_modifier());
        })
        .join()
        .unwrap();
    }

    #[test]
    fn altgr_and_text_combinations_never_invoke_browser_commands() {
        std::thread::spawn(|| {
            let altgr = &[VK_CONTROL, VK_LCONTROL, VK_MENU, VK_RMENU];
            assert_eq!(
                keys(altgr, b'W'),
                0,
                "AltGr+W types ? on Brazilian keyboards"
            );
            for mask in [
                altgr.as_slice(),
                &[VK_MENU, VK_RMENU],
                &[VK_CONTROL, VK_MENU],
                &[VK_CONTROL, VK_MENU, VK_SHIFT],
                &[VK_CONTROL, VK_LWIN],
            ] {
                for k in (b'A'..=b'Z').chain(b'0'..=b'9') {
                    assert_eq!(
                        keys(mask, k),
                        0,
                        "unexpected shortcut for {}",
                        char::from(k)
                    );
                }
            }
            assert_eq!(keys(&[VK_MENU, VK_LMENU], b'W'), 0);
            assert_eq!(keys(&[VK_CONTROL, VK_SHIFT], b'W'), 0);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn documented_shortcuts_require_their_exact_modifiers() {
        std::thread::spawn(|| {
            for (k, action) in [
                (b'W', 2),
                (b'T', 1),
                (b'J', 24),
                (b'D', 85),
                (b'P', 89),
                (b'R', 5),
                (b'L', 6),
                (b'E', 6),
                (b'K', 6),
                (VK_TAB.0 as u8, 9),
                (VK_NEXT.0 as u8, 9),
                (VK_PRIOR.0 as u8, 10),
                (b'1', 1000),
                (b'8', 1007),
                (b'9', 55),
                (b'0', 0),
            ] {
                assert_eq!(keys(&[VK_CONTROL], k), action);
            }
            for (k, action) in [
                (b'A', 52),
                (b'N', 22),
                (b'O', 86),
                (b'S', 87),
                (b'T', 67),
                (b'B', 25),
                (b'L', 38),
                (b'D', 40),
                (b'P', 8),
                (VK_PRIOR.0 as u8, 69),
                (VK_NEXT.0 as u8, 70),
                (VK_TAB.0 as u8, 10),
            ] {
                assert_eq!(keys(&[VK_CONTROL, VK_SHIFT], k), action);
            }
            assert_eq!(keys(&[VK_MENU, VK_LMENU], b'F'), 13);
            assert_eq!(keys(&[VK_MENU, VK_LMENU], b'D'), 6);
            assert_eq!(keys(&[], VK_F9.0 as u8), 39);
            assert_eq!(keys(&[VK_CONTROL], VK_F9.0 as u8), 0);
        })
        .join()
        .unwrap();
    }
}
