#![cfg_attr(not(feature = "dev-mcp"), windows_subsystem = "windows")]

#[cfg(feature = "dev-mcp")]
mod mcp;
#[cfg(feature = "dev-mcp")]
mod selftest;

mod address;
mod apps;
mod audio;
mod cold;
mod dns;
mod downloads;
mod extensions;
mod favicon;
mod favorites;
mod gaming;
mod google;
mod motion;
mod native;
mod picture;
mod policy;
mod privacy;
mod reader;
mod security;
mod session;
mod shields;
mod site_controls;
mod site_visual;
mod snapshot;
mod split;
mod standby;
mod tabs;
#[cfg(not(feature = "dev-mcp"))]
mod updates;
mod vpn;
mod warp;
mod web;
mod work;

use policy::{Mode, Usage, WindowState};
use std::{
    rc::Rc,
    time::{Duration, Instant},
};
use tao::{
    dpi::{LogicalSize, PhysicalSize},
    event::{Event, StartCause, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    platform::windows::{IconExtWindows, WindowBuilderExtWindows},
    window::{Icon, Theme, Window, WindowBuilder},
};
use wry::{WebContext, WebView};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Debug)]
enum Msg {
    #[cfg(feature = "dev-mcp")]
    Shutdown,
    #[cfg(feature = "dev-mcp")]
    Dev(mcp::Request),
    #[cfg(feature = "dev-mcp")]
    Check(selftest::Step),
    Command(i32),
    #[cfg(not(feature = "dev-mcp"))]
    UpdateChecked(updates::Outcome),
    Site(Box<site_controls::Reply>),
    Extensions(extensions::Reply),
    Snapshot(Box<snapshot::Reply>),
    Warp(u64, std::result::Result<(), &'static str>),
    TorState,
    Arrange(u64, u64, i32),
    Dropped(u64, url::Url),
    Picture(picture::Shown),
    Dns(Box<dns::Update>),
    ProfileReleased(Instant),
    Read(Box<reader::Completion>),
    ReaderLayout,
    ReadLink(reader::LinkAction),
    LinkMenu {
        tab: u64,
        source: String,
        target: String,
        mode: web::LinkMode,
    },
    Title(u64, String),
    Favicon(u64),
    Zoom(u64),
    PaneFocused(u64),
    Location(u64, String),
    Loading(u64),
    Audio(u64, bool),
    StaticProbeReady,
    Suspended(u64, bool),
    ProcessLost(u64),
    Open(u64, String),
    Downloads,
    DownloadBlocked(u64),
    DownloadAction(u64, bool),
    Filters(shields::Update),
    FilterFault(u64),
    Blocked(u64),
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Panel {
    #[default]
    Page,
    Downloads,
    Protection,
    Save(u64),
    Privacy,
    Dns,
    Settings,
}

impl Panel {
    fn covers_page(self) -> bool {
        matches!(self, Self::Save(_))
    }
}

#[derive(Default, PartialEq)]
enum Sleep {
    #[default]
    Awake,
    Pending,
    WakeRequested,
    Sleeping,
    Refused,
}
impl Sleep {
    fn pending(&self) -> bool {
        matches!(self, Self::Pending | Self::WakeRequested)
    }
    fn asleep(&self) -> bool {
        matches!(self, Self::Sleeping)
    }
}
struct Tab {
    id: u64,
    pinned: bool,
    pane: Option<split::Side>,
    game: bool,
    frame_meter: bool,
    volume: u16,
    volume_origin: Option<url::Origin>,
    group: Option<Rc<tabs::Group>>,
    // This target has never been requested. Only activation consumes it.
    queued: Option<url::Url>,
    restore_full: bool,
    parked: Option<url::Url>,
    probe: Option<cold::Probe>,
    restored: bool,
    interrupted: bool,
    picture: Option<Rc<picture::Watch>>,
    view: Option<WebView>,
    reader: Option<Box<reader::Reader>>,
    route: Option<Rc<dns::Bridge>>,
    // The controller must be released before cleanup of its private data.
    session: Option<privacy::Session>,
    private: bool,
    vpn: vpn::Route,
    muted: bool,
    mix: audio::Mix,
    page: Rc<shields::Page>,
    workers: bool,
    awaiting_rules: bool,
    awaiting_profile: bool,
    downloading: bool,
    title: Rc<str>,
    url: String,
    usage: Usage,
    hidden_at: Duration,
    background_load: Duration,
    quick_idle: bool,
    sleep: Sleep,
    standby: standby::Standby,
    confirmation: policy::Confirmation,
    // Only for a user-opened popup's first navigation, scoped to its opener's document.
    opener: Option<(u64, u32)>,
    recovery: Option<standby::Recovery>,
    protected: bool,
    audio: bool,
    loading: bool,
    visible: bool,
    bounds: Option<wry::Rect>,
}
impl Tab {
    fn new(id: u64, now: u64, private: bool) -> Self {
        let page = Rc::new(shields::Page::default());
        page.visual.set(site_visual::Modes::initial(private));
        Self {
            id,
            pinned: false,
            pane: None,
            game: false,
            frame_meter: false,
            volume: 100,
            volume_origin: None,
            group: None,
            queued: None,
            restore_full: false,
            parked: None,
            probe: None,
            restored: false,
            interrupted: false,
            picture: None,
            view: None,
            reader: None,
            route: None,
            private,
            session: None,
            vpn: vpn::Route::Direct,
            muted: false,
            mix: audio::Mix::Normal,
            page,
            workers: false,
            awaiting_rules: false,
            awaiting_profile: false,
            downloading: false,
            title: if private { "Aba privada" } else { "Nova aba" }.into(),
            url: String::new(),
            usage: Usage::new(now),
            hidden_at: Duration::from_secs(now),
            background_load: Duration::ZERO,
            quick_idle: false,
            sleep: Sleep::Awake,
            standby: standby::Standby::default(),
            confirmation: policy::Confirmation::default(),
            opener: None,
            recovery: None,
            protected: false,
            audio: false,
            loading: false,
            visible: false,
            bounds: None,
        }
    }
    fn home(&self) -> bool {
        self.url.is_empty()
    }
    fn clear_pending_address(&mut self) {
        self.queued = None;
        self.restore_full = false;
        self.parked = None;
    }
    fn uses_filters(&self) -> bool {
        self.view.is_some() || self.awaiting_profile || self.reader.is_some() && !self.home()
    }
    // The first render after load_site already shows a loading indicator.
    // A later navigation can reset the shield counter or change an exception,
    // so keep the full refresh for those and for nonstandard views.
    fn initial_load_visible(&self) -> bool {
        self.loading
            && self.visible
            && !self.private
            && self.pane.is_none()
            && !self.game
            && self.sleep == Sleep::Awake
            && self.page.navigation_count() == 1
            && !self.page.has_document()
            && !self.page.error_page()
            && !self.page.paused()
            && self.page.blocked() == 0
    }
    fn load_finished(&mut self, selected: bool, at: Duration) {
        if !self.confirmation.waiting() {
            self.opener = None;
        }
        self.recovery =
            (selected && !self.private && self.view.is_some() && !self.confirmation.waiting())
                .then(|| standby::Recovery::new(Instant::now()));
        if !selected {
            // A late navigation needs time to settle. Only switching tabs
            // changes which document was visited most recently.
            self.background_load = at;
            self.quick_idle = false;
        }
        self.page.loaded();
    }
    fn idle_since(&self) -> Duration {
        self.hidden_at.max(self.background_load)
    }
    fn begin_idle(&mut self, at: Duration) {
        self.hidden_at = at;
        self.quick_idle = false;
    }
    fn idle_pattern(
        &mut self,
        pair: &policy::Alternation,
        rank: usize,
        pages: usize,
    ) -> policy::ReturnTime {
        // Forgetting a pair on focus loss must not extend a short deadline.
        // Only the shorter limit sticks, and only for this idle period.
        if self.quick_idle {
            return policy::ReturnTime::Quick;
        }
        let expected = pair.expected(self.id, rank, pages);
        self.quick_idle = expected == policy::ReturnTime::Quick;
        expected
    }
    fn can_sleep(&self, selected: bool) -> bool {
        !self.visible && self.can_idle(selected)
    }
    fn may_release(&self) -> bool {
        self.sleep.asleep() && self.probe.as_ref().is_some_and(cold::Probe::approved)
    }
    // Apply only to ordinary first visits. Eligibility for suspension is
    // checked separately, including audio, split view and active transfers.
    fn brief_visit(&self) -> bool {
        !self.private
            && !self.pinned
            && !self.awaiting_profile
            && !self.awaiting_rules
            && self.background_load <= self.hidden_at
            && self.usage.brief()
            && self.page.has_document()
    }
    fn hide(&mut self) -> Result<()> {
        if self.visible
            && self.reader.is_none()
            && let Some(v) = &self.view
        {
            if self.private {
                web::mute(v, true)?;
            }
            v.set_visible(false)?;
        }
        self.visible = false;
        Ok(())
    }
    fn can_idle(&self, selected: bool) -> bool {
        self.view.is_some()
            && self.reader.is_none()
            && !self.loading
            && self.controller_idle(selected)
    }
    fn controller_idle(&self, selected: bool) -> bool {
        !self.standby.reduced() && self.controller_available(selected)
    }
    fn controller_available(&self, selected: bool) -> bool {
        !self.confirmation.waiting() && self.controller_quiet(selected)
    }
    fn controller_quiet(&self, selected: bool) -> bool {
        self.pane.is_none()
            && !self.game
            && self.mix != audio::Mix::Solo
            && !self.interrupted
            && !self.page.navigation.busy()
            && !self.downloading
            && policy::eligible(selected, self.protected, self.audio)
    }
    fn can_time_return(&self) -> bool {
        !self.standby.reduced() && self.can_leave_for_return()
    }
    // LOW is a valid source for the deferred handoff, never a destination.
    // A failed restoration must still prevent the optimization.
    fn can_leave_for_return(&self) -> bool {
        self.view.is_some() && !self.confirmation.waiting() && self.has_return_document()
    }
    // A waiting page is already awake. It can be presented before restoring
    // the outgoing memory target, but must never participate in early Resume,
    // alternation tracking or suspension while it waits.
    fn accepts_handoff(&self) -> bool {
        let ready = if self.confirmation.waiting() {
            self.sleep == Sleep::Awake && !self.visible
        } else {
            self.sleep.asleep()
        };
        ready && !self.standby.reduced() && self.has_return_document()
    }
    fn has_return_document(&self) -> bool {
        !self.private
            && !self.awaiting_profile
            && !self.awaiting_rules
            && !matches!(self.standby, standby::Standby::RestoreFailed)
            && self.reader.is_none()
            && !self.loading
            && self.controller_quiet(false)
            && self.page.has_document()
    }
    fn load(&mut self, target: &str) -> Result<()> {
        self.reset_standby();
        if let Some(view) = &self.view {
            if self.interrupted && !self.private {
                // The existing controller survived a renderer failure and may
                // have missed a change in audio focus during recovery.
                if let Err(e) = web::mute(view, self.mix.silent(self.muted)) {
                    self.loading = false;
                    return Err(e.into());
                }
            }
            self.awaiting_rules = false;
            self.page.navigation.request();
            if let Err(e) = view.load_url(target) {
                self.page.navigation.finish_request();
                self.loading = false;
                return Err(e.into());
            }
            self.interrupted = false;
        }
        Ok(())
    }
    fn request_sleep(&mut self, inspect: bool) {
        if let Some(v) = &self.view {
            // A suspended document cannot be inspected at its release deadline.
            if inspect {
                self.probe = cold::Probe::start(self, v);
            }
            self.sleep = if web::suspend(v, self.id).is_ok() {
                Sleep::Pending
            } else {
                self.probe = None;
                Sleep::Refused
            };
        }
    }
    fn wake(&mut self) -> Result<()> {
        self.reset_standby();
        self.probe = None;
        if self.sleep.pending() {
            // Showing a view may resume it before TrySuspend's reply arrives.
            // Remember this visit even if the tab is hidden again by then.
            self.sleep = Sleep::WakeRequested;
            return Ok(());
        }
        if self.sleep.asleep()
            && let Some(view) = &self.view
        {
            web::resume(view)?;
        }
        self.sleep = Sleep::Awake;
        Ok(())
    }
}

struct Browser {
    // Drop views and child controls before destroying their parent HWND.
    downloads: downloads::Manager,
    tabs: Vec<Tab>,
    site: Option<apps::Site>,
    sessions: privacy::Sessions,
    filters: shields::Service,
    preparation_until: Option<Instant>,
    reading_filters_until: Option<Instant>,
    reader_loader: reader::Loader,
    reading_sites: reader::Preferences,
    dns: dns::Settings,
    retiring: Option<web::Retiring>,
    panel: Panel,
    progress_at: Option<Instant>,
    ctx: WebContext,
    graphics: std::cell::OnceCell<gaming::Graphics>,
    shell: native::Shell,
    window: Window,
    active: usize,
    next_id: u64,
    start: Instant,
    last_switch: u64,
    next_park: u64,
    cold_wakeup: Option<u64>,
    alternation: policy::Alternation,
    focused_since: Option<u64>,
    unfocused_since: Option<u64>,
    minimized: Option<u64>,
    external_game: bool,
    wide_pane: Option<split::Side>,
    mode: Mode,
    private_default: shields::PrivateLevel,
    restore_tabs: bool,
    closed: Vec<session::Closed>,
    session_dir: Option<std::path::PathBuf>,
    sleep_candidates: Vec<policy::Candidate>,
    connecting: bool,
    vpn_ready: Option<(u64, std::result::Result<(), &'static str>)>,
    #[cfg(not(feature = "dev-mcp"))]
    update: updates::Tracker,
    capturing: Option<u64>,
    exit: bool,
    #[cfg(feature = "dev-mcp")]
    testing: bool,
    #[cfg(feature = "dev-mcp")]
    online_test: bool,
    #[cfg(feature = "dev-mcp")]
    pending_selection: Option<(u64, mcp::Request)>,
    #[cfg(feature = "dev-mcp")]
    ai: bool,
}
impl Browser {
    fn now(&self) -> u64 {
        self.start.elapsed().as_secs()
    }
    fn current(&self) -> &Tab {
        &self.tabs[self.active]
    }

    fn scope(&self) -> Option<u64> {
        self.current().private.then_some(self.current().id)
    }
    fn auto_update(&self) -> bool {
        #[cfg(feature = "dev-mcp")]
        if self.testing || self.ai {
            return false;
        }
        !self.current().private && self.tabs.iter().any(|t| !t.private && t.uses_filters())
    }
    fn record_focus(&mut self, now: u64) {
        if self.current().private {
            self.focused_since = None;
            return;
        }
        if let Some(since) = self.focused_since.take() {
            self.tabs[self.active]
                .usage
                .record(now, now.saturating_sub(since));
        }
    }

    fn visibility(&mut self) -> Result<()> {
        let now = self.now();
        let state = self.shell.state();
        // Opening an internal panel stops page usage accounting, but the
        // window can still be in the foreground.
        if state == 0 {
            self.unfocused_since = None;
        } else {
            self.unfocused_since.get_or_insert(now);
        }
        if state == 2 {
            self.minimized.get_or_insert(now);
        } else {
            if self.minimized.is_some() {
                self.external_game = false;
            }
            self.minimized = None;
        }
        if state == 0 && self.panel == Panel::Page && !self.shell.locked() {
            // One retry on genuine foreground entry, never a polling loop.
            if self.focused_since.is_none()
                && self.current().visible
                && matches!(self.current().standby, standby::Standby::RestoreFailed)
            {
                self.tabs[self.active].reset_standby();
            }
            self.focused_since.get_or_insert(now);
        } else {
            self.record_focus(now);
        }
        if self.focused_since.is_none() || !matches!(self.mode, Mode::Economy) {
            self.alternation = policy::Alternation::default();
        }
        let visible = self.minimized.is_none() && !self.panel.covers_page() && !self.shell.locked();
        self.show_page(self.active, visible, state)?;
        if let Some(i) = self.peer() {
            self.show_page(i, visible, state)?;
        }
        Ok(())
    }
    fn show_page(&mut self, index: usize, visible: bool, state: i32) -> Result<()> {
        let t = &mut self.tabs[index];
        if !visible
            || t.interrupted
            || t.home()
            || t.awaiting_rules
            || t.awaiting_profile
            || (t.reader.is_none() && t.view.is_none())
        {
            return t.hide();
        }
        if t.visible {
            return Ok(());
        }
        if t.reader.is_some() {
            t.visible = true;
            return Ok(());
        }
        // IsVisible(true) resumes a suspended WebView2. Keep explicit wake
        // for pending replies and low targets, including retry on activation.
        let suspended = t.sleep.asleep();
        if !suspended && (state == 0 || t.sleep != Sleep::Awake || t.standby.reduced()) {
            t.wake()?;
        }
        if let Some(v) = &t.view {
            v.set_visible(true)?;
            if suspended {
                t.probe = None;
                t.sleep = Sleep::Awake;
            }
            if t.private {
                web::mute(v, t.muted)?;
            }
            t.visible = true;
        }
        if suspended && !self.shell.update_tab(index, t) {
            self.shell.sync(self, false)?;
        }
        Ok(())
    }

    fn release_idle_filters(&mut self) {
        if self.panel == Panel::Protection
            || self.preparation_until.is_some()
            || !self.filters.ready()
            || self.filters.loading()
        {
            self.reading_filters_until = None;
            return;
        }
        // An article has no scripts or subresources. Keep the lists warm for
        // quick follows, then free them even while the user is still reading.
        // Every remote link, redirect and reload goes through dispatch_readers.
        if self.tabs.iter().any(Tab::uses_filters) {
            if !matches!(self.mode, Mode::Economy)
                || self.reader_loader.busy != 0
                || self.tabs.iter().any(|t| {
                    t.view.is_some() || t.loading || t.awaiting_profile || t.awaiting_rules
                })
            {
                self.reading_filters_until = None;
                return;
            }
            let now = Instant::now();
            let deadline = self
                .reading_filters_until
                .get_or_insert(now + Duration::from_secs(15));
            if *deadline > now {
                return;
            }
        }
        self.reading_filters_until = None;
        self.filters.release();
    }
    fn window_changed(&mut self) -> Result<()> {
        if self.shell.state() != 0 {
            self.preparation_until = None;
        }
        self.render(false, false)
    }
    fn render(&mut self, update_url: bool, focus: bool) -> Result<()> {
        if self.panel == Panel::Downloads
            && !self.window.is_minimized()
            && let Some(due) = self.progress_at
            && due > Instant::now() + downloads::VISIBLE_INTERVAL
            && self.downloads.running(self.scope())
        {
            self.progress_at = Some(due.min(Instant::now() + downloads::VISIBLE_INTERVAL));
        }
        if self.site.is_some() {
            self.check_site_origin();
        }
        if self.panel != Panel::Dns {
            self.dns.dismiss();
        }
        if update_url || self.panel != Panel::Page || !self.current().home() {
            self.preparation_until = None;
        }
        self.release_idle_filters();
        let peer = self.validate_panes();
        if self.current().game && !self.current().can_pair() {
            self.stop_game()?;
        }
        self.shell.sync(self, update_url)?;
        if !self.panel.covers_page()
            && !self.shell.locked()
            && !self.window.is_minimized()
            && self.current().reader.is_none()
            && self.current().view.is_some()
        {
            let rect = self.shell.viewport(&self.window);
            for index in std::iter::once(self.active).chain(peer) {
                self.tabs[index].place(rect, self.wide_pane)?;
            }
        }
        // Leave the previous frame visible during the native update, then
        // hide the old controller before the next one can resume drawing.
        for (index, tab) in self.tabs.iter_mut().enumerate() {
            if peer.is_none() && tab.pane.is_some() {
                tab.pane = None;
            }
            if index != self.active && Some(index) != peer && tab.visible {
                tab.hide()?;
            }
        }
        self.visibility()?;
        if self.panel == Panel::Page
            && !self.shell.locked()
            && self
                .vpn_ready
                .is_some_and(|(id, _)| id == self.current().id)
            && let Some((_, result)) = self.vpn_ready.take()
        {
            return self.finish_vpn(result);
        }
        if !cfg!(feature = "dev-mcp") && focus && self.shell.state() == 0 {
            if self.panel != Panel::Page || self.shell.locked() {
                self.shell.focus_panel();
            } else if self.current().home() || self.current().interrupted {
                self.shell.focus()
            } else if self.current().reader.is_some() {
                self.shell.focus_panel();
            } else if let Some(v) = &self.current().view {
                v.focus()?
            }
        }
        Ok(())
    }

    fn select(&mut self, index: usize) -> Result<()> {
        if index >= self.tabs.len() {
            return Ok(());
        }
        let previous = self.active;
        let switching = previous != index
            && self.tabs[index].sleep.asleep()
            && self.tabs[index].can_time_return()
            && self.current().visible
            && self.current().can_leave_for_return()
            && self.panel == Panel::Page
            && !self.shell.locked()
            && self.minimized.is_none()
            && matches!(self.mode, Mode::Economy);
        // foreground records the new visit. Read the previous one first.
        let resume = switching
            && standby::recent_switch(
                self.start.elapsed(),
                self.tabs[index].hidden_at,
                self.focused_since.is_none()
                    && matches!(self.current().standby, standby::Standby::Low),
                self.tabs[index].brief_visit(),
            );
        self.foreground(index)?;
        // Only a committed selection starts the renderer. The next HWND
        // stays hidden until the address, bounds and previous view are ready.
        // Resume is optional: IsVisible still wakes it on a failed call.
        if resume {
            let _ = self.tabs[index].wake();
        }
        let result = self.activate();
        if result.is_err() && switching && !self.tabs[index].visible {
            // Do not strand an invisible, awake controller as the selected
            // page if native layout failed. Restore the last live document.
            self.foreground(previous)?;
            self.render(true, true)?;
        }
        result
    }
    fn foreground(&mut self, index: usize) -> Result<()> {
        if self.active != index && self.current().game {
            self.stop_game()?;
        }
        if self.current().pane.is_some() && self.tabs[index].pane.is_none() {
            self.end_split();
        }
        tabs::expand(&mut self.tabs, index);
        let at = self.start.elapsed();
        let now = at.as_secs();
        if index != self.active {
            let from = &self.tabs[self.active];
            let to = &self.tabs[index];
            if matches!(self.mode, Mode::Economy)
                && self.focused_since.is_some()
                && from.can_time_return()
                && to.can_time_return()
            {
                self.alternation
                    .switch(from.id, to.id, at.saturating_sub(to.hidden_at));
            } else {
                self.alternation = policy::Alternation::default();
            }
            let defer_restore = matches!(from.standby, standby::Standby::Low)
                && to.view.is_some()
                && to.accepts_handoff();
            self.record_focus(now);
            // Don't block presentation of the next document on an outgoing
            // LOW -> NORMAL call. The existing tab_deadline handoff restores
            // it after hiding and always before TrySuspend.
            let previous = &mut self.tabs[self.active];
            if defer_restore {
                previous.recovery = None;
            } else {
                previous.reset_standby();
            }
            self.tabs[self.active].begin_idle(at);
            self.active = index;
            // An appended tab already starts with the same initial weight as
            // the first tab. Only returning to a document earns another visit.
            if !self.current().private
                && (!self.current().home() || self.current().parked.is_some())
            {
                self.tabs[index].usage.visit(now);
            }
        }
        self.panel = Panel::Page;
        self.last_switch = now;
        Ok(())
    }
    // A link already has a destination. Painting an intermediate start page
    // during WebView2's nested message loop would briefly flash it on screen.
    fn open_link(&mut self, url: url::Url, full: bool) -> Result<()> {
        google::check(&url)?;
        let index = self.append_tab(self.current().private)?;
        self.foreground(index)?;
        let navigation = if full {
            self.navigate_site(url)
        } else {
            self.open_destination(url)
        };
        if let Err(error) = navigation {
            self.render(true, true)?;
            return Err(error);
        }
        Ok(())
    }
    fn activate(&mut self) -> Result<()> {
        if let Some(target) = self.tabs[self.active].parked.take() {
            // A parked site must return to its original engine even if the
            // user changed the reading preference while it was away.
            self.tabs[self.active].restored = true;
            if let Err(error) = self.navigate_site(target.clone()) {
                if self.current().view.is_none() && self.current().home() {
                    self.tabs[self.active].parked = Some(target);
                }
                self.render(true, false)?;
                return Err(error);
            }
            return Ok(());
        }
        if let Some(target) = self.tabs[self.active].queued.take() {
            let full = std::mem::take(&mut self.tabs[self.active].restore_full);
            let result = if self.current().reader.is_some() {
                self.read_url(target.clone())
            } else if full {
                self.navigate_site(target.clone())
            } else {
                self.open_destination(target.clone())
            };
            if let Err(e) = result {
                let tab = &mut self.tabs[self.active];
                if tab.view.is_none() && tab.home() && !tab.awaiting_profile {
                    tab.queued = Some(target);
                    tab.restore_full = full;
                }
                self.render(true, true)?;
                return Err(e);
            }
            return Ok(());
        }
        self.render(true, true)
    }
    fn queue_tab(&mut self, input: &str, from_edit: bool) -> Result<()> {
        if self.current().private || self.panel != Panel::Page || self.shell.locked() {
            return Err("Use uma aba comum para guardar links em espera.".into());
        }
        let url =
            address::resolve(input).map_err(|_| "Endereço inválido para uma aba em espera.")?;
        google::check(&url)?;
        if url.as_str().len() > 16384 {
            return Err("O endereço é longo demais para uma aba em espera.".into());
        }
        let index = self.append_tab(false)?;
        let tab = &mut self.tabs[index];
        tab.title = url.host_str().unwrap_or("Em espera").into();
        tab.queued = Some(url);
        self.render(from_edit, from_edit)
    }
    fn add(&mut self) -> Result<()> {
        self.add_mode(self.current().private)
    }
    fn add_mode(&mut self, private: bool) -> Result<()> {
        let index = self.append_tab(private)?;
        self.select(index)
    }
    fn append_tab(&mut self, private: bool) -> Result<usize> {
        if self.tabs.len() >= 128 {
            return Err("Limite de 128 abas atingido.".into());
        }
        if private && !self.tabs.iter().any(|t| t.private) {
            self.shell.exclude_capture(true)?;
        }
        self.expand_site();
        let mut tab = Tab::new(self.next_id, self.now(), private);
        if private {
            tab.vpn = self.current().vpn.clone();
        }
        if private {
            tab.page.set_private_level(self.private_default);
        }
        self.tabs.push(tab);
        self.next_id += 1;
        Ok(self.tabs.len() - 1)
    }
    fn close(&mut self, index: usize) -> Result<()> {
        if index >= self.tabs.len() {
            return Ok(());
        }
        let tab = &self.tabs[index];
        if self.downloads.has_active(Some(tab.id)) && !self.shell.confirm_cancel() {
            return Ok(());
        }
        if self.tabs.len() == 1 {
            self.save_session(true);
            self.exit = true;
            return Ok(());
        }
        self.end_solo_if_owner(index)?;
        self.handoff_workers(index)?;
        self.finish_confirmation(index);
        if self.tabs[index].pane.is_some() {
            self.end_split();
        }
        self.downloads.close_tab(self.tabs[index].id);
        let changed = self.active == index;
        let closing_public = !self.tabs[index].private;
        if changed {
            self.focused_since = None;
            self.panel = Panel::Page;
        }
        self.alternation.forget(self.tabs[index].id);
        self.remember_closed(index);
        if self.capturing == Some(self.tabs[index].id) {
            self.capturing = None;
        }
        if self
            .vpn_ready
            .is_some_and(|(id, _)| id == self.tabs[index].id)
        {
            self.vpn_ready = None;
        }
        self.tabs.remove(index);
        if index < self.active || self.active == self.tabs.len() {
            self.active -= 1
        }
        if changed {
            // Avoid exposing a private neighbour when a regular tab is available.
            if closing_public
                && self.current().private
                && let Some((next, _)) = self
                    .tabs
                    .iter()
                    .enumerate()
                    .filter(|(_, tab)| !tab.private)
                    .min_by_key(|(i, _)| i.abs_diff(index))
            {
                self.active = next;
            }
            self.last_switch = self.now();
            self.activate()
        } else {
            self.render(false, false)
        }
    }

    // No document was committed. Drop the idle controller and its attachments,
    // preserving the tab identity and completed download records.
    fn detach_empty_view(&mut self, index: usize) -> Result<()> {
        self.end_solo_if_owner(index)?;
        self.handoff_workers(index)?;
        let tab = &mut self.tabs[index];
        self.downloads.detach(tab.id);
        tab.picture = None;
        tab.view = None;
        tab.standby = standby::Standby::default();
        tab.route = None;
        tab.session = None;
        let level = tab.page.private_level();
        let visual = tab.page.visual.get();
        tab.page = Rc::default();
        tab.confirmation = policy::Confirmation::default();
        tab.opener = None;
        tab.page.visual.set(visual);
        tab.page.set_private_level(level);
        tab.bounds = None;
        tab.visible = false;
        tab.workers = false;
        tab.interrupted = false;
        tab.sleep = Sleep::Awake;
        tab.audio = false;
        tab.title = if tab.private {
            "Aba privada"
        } else {
            "Nova aba"
        }
        .into();
        Ok(())
    }

    fn cancel_pending(&mut self, index: usize) -> Result<()> {
        let t = &mut self.tabs[index];
        // Clear the request before any fallible work. A late notification
        // from the filter worker or the old DNS profile must never start it.
        t.awaiting_profile = false;
        t.awaiting_rules = false;
        t.loading = false;
        if !t.page.has_document() {
            t.url.clear();
            self.detach_empty_view(index)?;
        }
        Ok(())
    }
    fn handoff_workers(&mut self, index: usize) -> Result<()> {
        let tab = &self.tabs[index];
        if !tab.workers || tab.private {
            return Ok(());
        }
        if let Some((_, next)) = self
            .tabs
            .iter_mut()
            .enumerate()
            .find(|(i, t)| *i != index && !t.private && t.view.is_some())
            && let Some(view) = next.view.as_ref()
        {
            shields::take_workers(view)?;
            next.workers = true;
        } else if let Some(view) = &self.tabs[index].view {
            self.retiring = Some(web::Retiring::watch(
                view,
                self.tabs[index].route.is_some(),
            )?);
        }
        Ok(())
    }

    fn release_profile(&mut self, deadline: Instant) -> Result<()> {
        if self
            .retiring
            .as_ref()
            .is_none_or(|r| r.deadline != deadline)
        {
            return Ok(());
        }
        self.retiring = None;
        // Resume the remaining requests in their original tabs. No extra
        // focus changes, even if the user has switched panels or tabs.
        let mut first_error = None;
        let mut changed = false;
        for index in 0..self.tabs.len() {
            if !self.tabs[index].awaiting_profile {
                continue;
            }
            changed = true;
            self.tabs[index].awaiting_profile = false;
            let url = url::Url::parse(&self.tabs[index].url)?;
            if let Err(e) = self.load_site(index, &url) {
                let t = &mut self.tabs[index];
                t.loading = false;
                t.title = "Falha ao abrir o site".into();
                first_error.get_or_insert(e);
            }
        }
        if changed {
            self.render(false, false)?;
        }
        first_error.map_or(Ok(()), Err)
    }

    fn navigate(&mut self, text: &str) -> Result<()> {
        if self.current().reader.is_some() {
            return self.read_url(reader::address(text)?);
        }
        let url = address::resolve(text)
            .map_err(|_| "Endereço inválido. Use HTTP, HTTPS ou uma pesquisa.")?;
        google::check(&url)?;
        self.open_destination(url)?;
        // A new address typed by the user supersedes a previous sign-in.
        self.finish_confirmation(self.active);
        self.tabs[self.active].confirmation.foreground();
        Ok(())
    }
    fn navigate_site(&mut self, url: url::Url) -> Result<()> {
        google::check(&url)?;
        if !security::allows_page(&url) {
            return Err("VectraSecurity bloqueou a página HTTP. Tente usar https://.".into());
        }
        #[cfg(feature = "dev-mcp")]
        if self.ai && !mcp::ai_allows(url.as_str()) {
            return Err("Origem fora do projeto em teste.".into());
        }
        let private = self.current().private;
        if private && url.scheme() != "https" {
            return Err("Na aba privada, use um endereço HTTPS.".into());
        }
        self.filters.load()?;
        if !private && let Some(previous) = &self.retiring {
            // Even the same custom provider gets a new loopback port.
            if previous.custom
                || self.dns.provider.is_some()
                || self.tabs.iter().any(|t| t.awaiting_profile)
            {
                let t = &mut self.tabs[self.active];
                t.clear_pending_address();
                t.awaiting_profile = true;
                t.interrupted = false;
                t.url = url.to_string();
                t.title = "Aplicando DNS…".into();
                t.loading = true;
                self.panel = Panel::Page;
                return self.render(true, false);
            }
            self.retiring = None;
        }
        self.load_site(self.active, &url)?;
        self.tabs[self.active].clear_pending_address();
        self.panel = Panel::Page;
        self.render(true, true)
    }

    fn load_site(&mut self, index: usize, url: &url::Url) -> Result<()> {
        let private = self.tabs[index].private;
        let vpn = &self.tabs[index].vpn;
        if vpn.active() && !private {
            return Err("A VectraVPN requer uma aba isolada.".into());
        }
        if self.tabs[index].view.is_none() {
            let group = if private {
                None
            } else {
                self.tabs.iter().find(|t| !t.private && t.view.is_some())
            };
            let first = group.is_none();
            let route = match group {
                None if vpn.active() => Some(Rc::new(dns::Bridge::vpn(vpn.tor().cloned())?)),
                Some(other) => other.route.clone(),
                None => self
                    .dns
                    .provider
                    .map(|p| dns::Bridge::start(p, private).map(Rc::new))
                    .transpose()?,
            };
            let proxy = route.as_ref().map(|b| b.arguments());
            let args = proxy.as_deref().unwrap_or_else(|| google::resolver_rules());
            #[cfg(feature = "dev-mcp")]
            let args = if self.testing && !self.online_test && route.is_none() {
                r#"--host-resolver-rules="MAP * ~NOTFOUND, EXCLUDE 127.0.0.1""#
            } else {
                args
            };
            // Only a disposable, single-origin local project can opt into
            // experimental WebNN. Preserve DNS arguments and process isolation.
            #[cfg(feature = "dev-mcp")]
            let webnn_args = (self.ai && !private && mcp::webnn_enabled()).then(|| {
                format!(
                    "{args} --enable-features=WebMachineLearningNeuralNetwork,\
                     WebNNCompilerProcess,WebNNLiteRTGpuInRenderer"
                )
            });
            #[cfg(feature = "dev-mcp")]
            let args = webnn_args.as_deref().unwrap_or(args);
            #[cfg(feature = "dev-mcp")]
            let isolated = private || self.ai;
            #[cfg(not(feature = "dev-mcp"))]
            let isolated = private;
            let mut session = if isolated {
                Some(self.sessions.create(args)?)
            } else {
                None
            };
            // Share the environment and route from the same live regular tab.
            // The lookup above already excludes isolated private controllers.
            let shared = group.and_then(|tab| tab.view.as_ref());
            // WebView2 selects the compositor once for the shared environment.
            // Keep isolated sessions and the runtime fallback on their defaults.
            let graphics;
            let args = if shared.is_none()
                && !isolated
                && let Some(option) = self.graphics().arguments()
            {
                graphics = format!("{args} {option}");
                &graphics
            } else {
                args
            };
            let mix = audio::for_new_view(private, &self.tabs);
            let tab = &self.tabs[index];
            let id = tab.id;
            let workers = shared.is_none();
            if !isolated && shared.is_none() {
                // A home page, a reader or a private tab must not initialize
                // a normal WebView2 profile just to display a native window.
                std::fs::create_dir_all(self.ctx.data_directory().ok_or("Perfil comum ausente.")?)?;
            }
            let bounds = self.shell.viewport(&self.window);
            let view = web::create(
                tab,
                &self.window,
                &mut self.ctx,
                shared,
                session.as_mut(),
                bounds,
                args,
            )?;
            if first && let Some(bridge) = &route {
                bridge.bind(&view)?;
            }
            if tab.muted || mix == audio::Mix::Quiet {
                web::mute(&view, true)?;
            }
            self.filters
                .attach(&view, id, &tab.page, private, workers)?;
            self.downloads.attach(&view, id, private)?;
            #[cfg(feature = "dev-mcp")]
            if (self.testing && !self.online_test)
                || std::env::args_os()
                    .nth(1)
                    .is_some_and(|a| a == "--game-bench")
            {
                selftest::fixture(&view)?
            }
            let picture = picture::Watch::attach(&self.tabs, tab.page.navigation.process());
            let t = &mut self.tabs[index];
            t.mix = mix;
            t.picture = picture;
            t.workers = workers;
            t.route = route;
            t.view = Some(view);
            t.bounds = Some(bounds);
            t.session = session;
        }
        let t = &mut self.tabs[index];
        // A redirect, attachment or cancellation can leave the old document
        // visible. Only SourceChanged can change its displayed address.
        if !t.page.has_document() {
            t.url = url.to_string();
            if !private {
                t.title = url.host_str().unwrap_or("Página").into();
            }
        }
        t.loading = true;
        t.awaiting_rules = !self.filters.ready();
        if !t.awaiting_rules {
            t.load(url.as_str())?
        }
        Ok(())
    }
    fn private_destination(&mut self, id: u64, location: usize) -> Result<bool> {
        let Some(tab) = self.scope() else {
            return Ok(false);
        };
        let Some(path) = self.downloads.private_choice(id, tab, location)? else {
            return Ok(false);
        };
        self.shell
            .set_path(path.to_str().ok_or("Nome de pasta inválido.")?)?;
        self.panel = Panel::Save(id);
        self.render(false, true)?;
        Ok(true)
    }
    fn command(&mut self, cmd: i32) -> Result<()> {
        let count = self.tabs.len();
        if self.shell.locked() && !matches!(cmd,2|9|10|14|21..=23|29|55|1000..=1127|2000..=2127) {
            return Ok(());
        }
        if let Panel::Save(id) = self.panel {
            match cmd {
                30 => {
                    let path = self
                        .shell
                        .path()
                        .ok_or("Digite o caminho completo do arquivo.")?;
                    let tab = self.scope().ok_or("Sessão privada encerrada.")?;
                    self.downloads
                        .save_confirmed(id, Some(tab), std::path::Path::new(&path))?;
                    self.panel = Panel::Downloads;
                    return self.render(false, true);
                }
                31..=33 => {
                    self.private_destination(id, (cmd - 31) as usize)?;
                    return Ok(());
                }
                11 | 24 => {
                    self.panel = Panel::Downloads;
                    return self.render(false, true);
                }
                7 => return Ok(()),
                _ => {}
            }
        }
        match cmd {
            1 => return self.add(),
            2 => return self.close(self.active),
            68..=70 => return self.tab_action(self.active, cmd),
            95 => return self.release_suspended_menu(),
            100 => return self.game_menu(self.active),
            101 => return self.work_menu(self.active),
            108 if matches!(self.panel, Panel::Page | Panel::Settings) => {
                return self.visual_menu();
            }
            #[cfg(not(feature = "dev-mcp"))]
            104 => {
                if let Some(update) = &mut self.update.notice {
                    update.toggle();
                }
                return Ok(());
            }
            106 if self.panel == Panel::Settings
                && !self.current().private
                && self.site.is_none() =>
            {
                security::configure()?;
                return self.render(false, false);
            }
            #[cfg(not(feature = "dev-mcp"))]
            105 if self.panel == Panel::Settings
                && !self.current().private
                && self.site.is_none() =>
            {
                return self.update.start(&storage()?, updates::Trigger::Manual);
            }
            103 if (self.panel == Panel::Settings
                || (self.panel == Panel::Page
                    && self.current().home()
                    && self.current().reader.is_none()))
                && !self.current().private
                && self.site.is_none() =>
            {
                self.panel = Panel::Page;
                self.render(false, false)?;
                return self.shell.customize();
            }
            11 | 12
                if self.panel == Panel::Page
                    && (self.current().awaiting_profile || self.current().awaiting_rules) =>
            {
                self.cancel_pending(self.active)?;
                return self.render(true, true);
            }
            3..=5 | 12 if self.current().reader.is_some() && !self.current().home() => {
                return self.reader_command(cmd);
            }
            5 if self.current().interrupted
                && self.panel == Panel::Page
                && !self.shell.locked() =>
            {
                // Explicit GET of the displayed address. Never replay a POST.
                let url = url::Url::parse(&self.current().url)?;
                return self.navigate_site(url);
            }
            3..=5 | 12 if self.current().interrupted => {}
            3..=5 | 12 if !self.current().home() => {
                if let Some(view) = &self.current().view {
                    match cmd {
                        3 if view.can_go_back()? => view.go_back()?,
                        4 if view.can_go_forward()? => view.go_forward()?,
                        5 => view.reload()?,
                        12 => web::stop(view)?,
                        _ => {}
                    }
                }
            }
            6 => {
                if self.panel != Panel::Page || self.site.is_some() {
                    self.expand_site();
                    self.panel = Panel::Page;
                    self.render(true, false)?;
                }
                self.shell.focus()
            }
            7 | 50 => {
                if cmd == 50
                    && (self.current().private
                        || self.current().reader.is_some()
                        || self.panel != Panel::Page)
                {
                    return Ok(());
                }
                let input = self
                    .shell
                    .input()
                    .ok_or("Endereço longo ou texto inválido.")?;
                if !input.trim().is_empty() {
                    if cmd == 50 {
                        return self.queue_tab(&input, true);
                    }
                    return self.navigate(&input);
                }
            }
            8 if self.current().reader.is_none() => {
                let t = &mut self.tabs[self.active];
                t.protected = !t.protected;
                self.alternation.forget(t.id);
                return self.render(false, false);
            }
            9 => return self.select((self.active + 1) % count),
            10 => return self.select((self.active + count - 1) % count),
            11 => {
                self.panel = Panel::Page;
                return self.render(true, true);
            }
            13 | 52 | 53 => {
                let choice = self
                    .reading_choice()
                    .map_or(-1, |(_, enabled)| i32::from(enabled));
                match self.shell.menu(cmd, choice) {
                    -1 => return Err("Falha ao abrir o menu.".into()),
                    0 => (),
                    action => return self.command(action),
                }
            }
            14 => return self.window_changed(),
            15..=17 => {
                self.mode = match cmd {
                    15 => Mode::Economy,
                    16 => Mode::Adaptive,
                    _ => Mode::Fast,
                };
                return self.render(false, false);
            }
            18 => return self.navigate("https://www.google.com/"),
            19 => return self.navigate("https://www.youtube.com/"),
            20 => return self.navigate("https://github.com/"),
            21 if self.shell.root_focused() => return self.render(false, true),
            22 => return self.add_mode(true),
            23 => return self.add_mode(false),
            24 | 25 => {
                let target = if cmd == 24 {
                    Panel::Downloads
                } else {
                    Panel::Protection
                };
                self.panel = if self.panel == target {
                    Panel::Page
                } else {
                    target
                };
                if self.panel == Panel::Protection && !self.current().private {
                    self.filters.load()?;
                }
                return self.render(false, true);
            }
            26 if !self.current().private => {
                self.filters.refresh(true)?;
                return self.render(false, false);
            }
            27 if !self.current().private
                && self.current().reader.is_none()
                && self.current().page.has_document() =>
            {
                if let Some(view) = &self.current().view {
                    web::toggle_lists(self.current(), view)?;
                }
                self.panel = Panel::Page;
                return self.render(false, true);
            }
            28 => {
                self.downloads.clear(self.scope());
                return self.render(false, false);
            }
            29 if self.shell.locked() && self.shell.state() == 0 => {
                self.shell.unlock();
                return self.render(true, true);
            }
            34 => {
                self.panel = Panel::Privacy;
                return self.render(false, true);
            }
            35 if self.panel == Panel::Privacy => {
                self.add()?;
                return self.navigate("https://privacy.microsoft.com/pt-br/privacystatement");
            }
            36 if self.panel == Panel::Page && !self.shell.editing() => {
                return self.render(true, false);
            }
            38 | 39 => return self.toggle_reader(),
            40 if self.current().vpn.active() => return self.vpn_menu(),
            40..=49 if !self.current().vpn.active() => return self.dns_command(cmd),
            83 if self.panel == Panel::Page => return site_controls::show(self),
            84 if !matches!(self.panel, Panel::Save(_)) => return self.vpn_menu(),
            90 if !matches!(self.panel, Panel::Save(_)) => return self.open_tor(),
            85..=89 if self.panel == Panel::Page && !self.current().private => {
                #[cfg(feature = "dev-mcp")]
                if self.ai {
                    return Ok(());
                }
                return match cmd {
                    85 => favorites::add(self),
                    86 => favorites::browse(self),
                    87 => snapshot::show(self),
                    89 => snapshot::print(self),
                    _ => extensions::show(self),
                };
            }
            // The first user edit is a signal only. It never carries text,
            // prepares a WebView, performs DNS or authorizes a list refresh.
            51 if self.current().home()
                && !self.current().private
                && self.panel == Panel::Page
                && self.preparation_until.is_none()
                && !self.filters.ready()
                && !self.tabs.iter().any(Tab::uses_filters) =>
            {
                self.filters.load()?;
                let dwell = if matches!(self.mode, Mode::Economy) {
                    6
                } else {
                    12
                };
                self.preparation_until = Some(Instant::now() + Duration::from_secs(dwell));
            }
            54 => return self.toggle_reading_choice(),
            55 => return self.select(count - 1),
            56 => return self.install_site(),
            65 if self.panel == Panel::Page && self.current().reader.is_none() => {
                return web::set_zoom(self.current(), 1.0);
            }
            67 if !self.current().private && self.panel == Panel::Page => {
                return self.reopen_closed();
            }
            66 if self.panel == Panel::Settings => {
                let enabled = !self.restore_tabs;
                if let Some(dir) = &self.session_dir {
                    session::set_enabled(dir, enabled)?;
                }
                self.restore_tabs = enabled;
                if !enabled {
                    self.closed.clear();
                }
                return self.render(false, false);
            }
            61 if !matches!(self.panel, Panel::Save(_)) => {
                self.panel = if self.panel == Panel::Settings {
                    Panel::Page
                } else {
                    Panel::Settings
                };
                return self.render(false, true);
            }
            62..=64 if self.panel == Panel::Settings => {
                use shields::PrivateLevel;
                let level = match cmd {
                    62 => PrivateLevel::Strict,
                    63 => PrivateLevel::Balanced,
                    _ => PrivateLevel::Compatible,
                };
                // Only future requests change. Never automatically replay a form POST.
                if self.current().private {
                    self.current().page.set_private_level(level);
                } else {
                    self.private_default = level;
                }
                return self.render(false, false);
            }
            59 if !matches!(self.panel, Panel::Page | Panel::Save(_)) => {
                self.panel = Panel::Page;
                return self.render(false, false);
            }
            57 if self.site.is_some() => {
                self.expand_site();
                return self.render(true, true);
            }
            1000..=1127 => return self.select((cmd - 1000) as usize),
            2000..=2127 => return self.close((cmd - 2000) as usize),
            _ => {}
        }
        Ok(())
    }
    fn process_lost(&mut self, id: u64) -> Result<()> {
        let Some(index) = self
            .tabs
            .iter()
            .position(|tab| tab.id == id && tab.view.is_some())
        else {
            return Ok(());
        };
        let nav = &self.tabs[index].page.navigation;
        let Some(failure) = nav.take_failure() else {
            // A late notification from a controller that has already detached.
            return Ok(());
        };
        let process = nav.process();
        let lost_solo = self.tabs.iter().any(|tab| {
            tab.mix == audio::Mix::Solo
                && (tab.id == id
                    || (failure == web::Failure::Browser
                        && tab.page.navigation.process() == process))
        });
        if failure == web::Failure::Browser {
            // One notification per controller, shared browser. Retire the
            // entire failed group together, without touching another profile.
            let now = self.now();
            for tab in &mut self.tabs {
                if tab.view.is_none() || tab.page.navigation.process() != process {
                    continue;
                }
                self.alternation.forget(tab.id);
                self.downloads.close_tab(tab.id);
                let mut fresh = Tab::new(self.next_id, now, tab.private);
                fresh.vpn = tab.vpn.clone();
                fresh.muted = tab.muted;
                fresh.pinned = tab.pinned;
                fresh.volume = tab.volume;
                fresh.volume_origin = tab.volume_origin.take();
                fresh.page.set_private_level(tab.page.private_level());
                fresh.page.visual.set(tab.page.visual.get());
                self.next_id += 1;
                fresh.protected = tab.protected;
                fresh.group = tab.group.take();
                std::mem::swap(&mut fresh.usage, &mut tab.usage);
                std::mem::swap(&mut fresh.url, &mut tab.url);
                fresh.interrupted = !fresh.home();
                if fresh.interrupted {
                    fresh.title = "Página interrompida".into();
                }
                *tab = fresh;
            }
            if matches!(self.panel, Panel::Save(_)) && !self.downloads.pending(self.scope()) {
                self.panel = Panel::Downloads;
            }
        } else {
            // A renderer crash leaves the controller and the download manager
            // usable. Keep them, but never display or reload the failed page.
            self.alternation.forget(id);
            let tab = &mut self.tabs[index];
            tab.reader = None;
            tab.loading = false;
            tab.awaiting_rules = false;
            tab.audio = false;
            tab.probe = None;
            tab.sleep = Sleep::Awake;
            tab.confirmation.finish();
            tab.opener = None;
            tab.reset_standby();
            tab.interrupted = !tab.home();
            if tab.interrupted {
                tab.title = "Página interrompida".into();
                tab.page.content_loading(true);
            }
        }
        if lost_solo {
            self.route_audio(None)?;
        }
        self.render(false, false)
    }

    fn begin_confirmation(&mut self, index: usize) {
        let now = self.start.elapsed();
        let tab = &mut self.tabs[index];
        let selected = index == self.active
            && tab.reader.is_none()
            && self.panel == Panel::Page
            && self.minimized.is_none()
            && !self.shell.locked();
        if !tab.confirmation.begin(now, selected) {
            return;
        }
        // A user-initiated popup can redirect to the provider. Protect the
        // waiting document too, but never wake an already suspended opener.
        if let Some((id, navigation)) = tab.opener.take()
            && let Some(parent) = self.tabs.iter_mut().find(|t| t.id == id)
            && !parent.private
            && parent.view.is_some()
            && !parent.interrupted
            && parent.page.navigation_count() == navigation
            && parent.sleep == Sleep::Awake
            && parent.confirmation.begin(now, true)
        {
            parent.reset_standby();
            self.tabs[index].opener = Some((id, navigation));
        }
    }

    fn finish_confirmation(&mut self, index: usize) {
        let tab = &mut self.tabs[index];
        let interval = tab.confirmation;
        tab.confirmation.finish();
        if let Some((id, navigation)) = tab.opener.take()
            && interval.waiting()
            && let Some(parent) = self.tabs.iter_mut().find(|t| t.id == id)
            && parent.page.navigation_count() == navigation
            && parent.confirmation == interval
        {
            parent.confirmation.finish();
        }
    }

    fn message(&mut self, msg: Msg) -> Result<()> {
        let id = match msg {
            // Recalculate the next deadline even if TrySuspend completed
            // before the asynchronous static-document check.
            Msg::StaticProbeReady => return Ok(()),
            #[cfg(feature = "dev-mcp")]
            Msg::Shutdown => {
                self.exit = true;
                return Ok(());
            }
            #[cfg(feature = "dev-mcp")]
            Msg::Dev(request) => {
                request.execute(self);
                return Ok(());
            }
            #[cfg(feature = "dev-mcp")]
            Msg::Check(step) => {
                step.apply(self);
                return Ok(());
            }
            Msg::Command(cmd) => return self.command(cmd),
            #[cfg(not(feature = "dev-mcp"))]
            Msg::UpdateChecked(outcome) => {
                self.update.complete(outcome);
                return Ok(());
            }
            Msg::PaneFocused(id) => return self.focus_pane(id),
            Msg::Site(reply) => return reply.apply(self),
            Msg::Extensions(reply) => return reply.apply(self),
            Msg::Snapshot(reply) => return reply.apply(self),
            Msg::Warp(tab, result) => return self.vpn_connected(tab, result),
            Msg::TorState => {
                if self.current().vpn.tor().is_some() {
                    self.render(false, false)?;
                }
                return Ok(());
            }
            Msg::Arrange(source, target, op) => return self.arrange(source, target, op),
            Msg::Dropped(tab, url) => {
                if self.current().id != tab
                    || self.shell.locked()
                    || self.panel != Panel::Page
                    || self.site.is_some()
                    || (self.current().private && url.scheme() != "https")
                {
                    return Ok(());
                }
                return self.open_link(url, false);
            }
            Msg::Zoom(id) => {
                let tab = self.current();
                if tab.id == id && tab.view.is_some() && tab.reader.is_none() {
                    self.shell.zoom(tab.page.navigation.zoom_percent());
                }
                return Ok(());
            }
            Msg::Picture(window) => {
                window.hide_button(&self.tabs);
                return Ok(());
            }
            Msg::ProcessLost(id) => return self.process_lost(id),
            Msg::ProfileReleased(deadline) => return self.release_profile(deadline),
            Msg::Dns(result) => {
                self.dns.accept(*result);
                return self.render(false, false);
            }
            Msg::Read(reply) => return self.reader_done(*reply),
            Msg::ReaderLayout => return Ok(()),
            Msg::ReadLink(link) => return self.read_link(link),
            Msg::LinkMenu {
                tab,
                source,
                target,
                mode,
            } => return self.link_menu(tab, &source, &target, mode),
            Msg::Filters(update) => {
                if let Err(e) = self.filters.accept(update) {
                    self.preparation_until = None;
                    self.readers_failed();
                    let mut changed = false;
                    let mut detach_error = None;
                    for index in 0..self.tabs.len() {
                        if self.tabs[index].awaiting_rules || self.tabs[index].awaiting_profile {
                            changed |= index == self.active;
                            // A failed WebView handoff must not leave other requests
                            // armed for the next filter or profile notification.
                            if let Err(problem) = self.cancel_pending(index) {
                                detach_error.get_or_insert(problem);
                            }
                        }
                    }
                    self.render(changed && !self.shell.editing(), false)?;
                    if let Some(problem) = detach_error {
                        return Err(format!("{e} Falha ao liberar uma página. {problem}").into());
                    }
                    return Err(e);
                }
                if self.panel != Panel::Protection && !self.tabs.iter().any(Tab::uses_filters) {
                    self.release_idle_filters();
                    return Ok(());
                }
                let before = self
                    .current()
                    .reader
                    .as_ref()
                    .map(|_| self.current().url.clone());
                self.dispatch_readers();
                let mut first_error = None;
                for t in self.tabs.iter_mut().filter(|t| t.awaiting_rules) {
                    let url = t.url.clone();
                    if let Err(e) = t.load(&url) {
                        first_error.get_or_insert(e);
                    }
                }
                let changed = before.is_some_and(|url| self.current().url != url);
                self.render(changed && !self.shell.editing(), false)?;
                return first_error.map_or(Ok(()), Err);
            }
            Msg::Downloads => return self.check_downloads(true),
            Msg::DownloadBlocked(id) => {
                if let Some(i) = self.tabs.iter().position(|t| t.id == id) {
                    if !self.tabs[i].page.has_document() && !self.downloads.has_active(Some(id)) {
                        self.tabs[i].url.clear();
                        self.tabs[i].loading = false;
                        self.detach_empty_view(i)?;
                    }
                    if i == self.active && self.panel == Panel::Page && !self.shell.editing() {
                        self.panel = Panel::Downloads;
                    }
                    return self.render(false, false);
                }
                return Ok(());
            }
            Msg::DownloadAction(id, primary) => {
                if self.panel == Panel::Downloads && !self.shell.locked() {
                    if primary && self.private_destination(id, 0)? {
                        return Ok(());
                    }
                    self.downloads
                        .action(id, self.scope(), primary, &self.window)?;
                    self.check_downloads(true)?;
                }
                return Ok(());
            }
            Msg::Favicon(id) => {
                if let Some(index) = self.tabs.iter().position(|t| t.id == id && !t.private) {
                    self.tabs[index].page.icon.show(index);
                }
                return Ok(());
            }
            Msg::FilterFault(id)
            | Msg::Blocked(id)
            | Msg::Location(id, _)
            | Msg::Title(id, _)
            | Msg::Loading(id)
            | Msg::Suspended(id, _)
            | Msg::Audio(id, _)
            | Msg::Open(id, _) => id,
        };
        let Some(index) = self.tabs.iter().position(|t| t.id == id) else {
            return Ok(());
        };
        let external = self.external_play();
        let t = &mut self.tabs[index];
        let selected = index == self.active && t.reader.is_none();
        // Only WebView events reach this branch. A detached direct download
        // can still have notifications in the queue after returning home.
        if t.view.is_none() || t.interrupted {
            return Ok(());
        }
        if matches!(msg, Msg::Location(..) | Msg::Loading(_)) {
            let event = t.page.authorization.take();
            if t.page.error_page() && !t.page.navigation.busy() {
                self.finish_confirmation(index);
            } else if let Some(event) = event {
                match event {
                    policy::Authorization::Request => self.begin_confirmation(index),
                    policy::Authorization::Return => self.finish_confirmation(index),
                }
            }
        }
        let t = &mut self.tabs[index];
        let sleeping = t.sleep.asleep();
        let strip_changed = matches!(msg, Msg::Title(..) | Msg::Audio(..) | Msg::Loading(..));
        let active_load = selected && matches!(msg, Msg::Loading(..));
        let mut restore_volume = false;
        let mut update_url = false;
        match msg {
            Msg::Title(_, s) if !t.private && !s.is_empty() => {
                if let Some(site) = t.reader.as_mut().and_then(|r| r.site.as_mut()) {
                    site.title = s.into();
                    return Ok(());
                }
                if t.title.as_ref() == s {
                    return Ok(());
                }
                t.title = s.into()
            }
            Msg::Location(_, url) if address::allowed(&url) => {
                t.reset_volume_for(&url);
                if let Some(site) = t.reader.as_mut().and_then(|r| r.site.as_mut()) {
                    site.url = url;
                    return Ok(());
                }
                t.url = url;
                if !selected || self.shell.editing() {
                    return Ok(());
                }
                update_url = true;
            }
            Msg::Loading(_) if !t.awaiting_rules => {
                let Some(on) = t.page.navigation.take_change() else {
                    return Ok(());
                };
                self.alternation.forget(t.id);
                let already_shown = on
                    && selected
                    && self.panel == Panel::Page
                    && self.site.is_none()
                    && t.initial_load_visible();
                if t.reader.is_none() {
                    t.loading = on;
                }
                if on {
                    if t.frame_meter {
                        t.meter(false)?;
                    }
                    t.wake()?;
                    if already_shown {
                        return Ok(());
                    }
                } else {
                    t.load_finished(selected, self.start.elapsed());
                    restore_volume = t.volume != 100;
                    if matches!(t.vpn, vpn::Route::Warp)
                        && t.url == vpn::TRACE
                        && let Some(view) = &t.view
                    {
                        view.evaluate_script(include_str!("vpn/trace.js"))?;
                    }
                    if t.vpn.tor().is_some()
                        && t.url == vpn::tor::CHECK
                        && let Some(view) = &t.view
                    {
                        view.evaluate_script(include_str!("vpn/check.js"))?;
                    }
                }
            }
            Msg::Audio(_, on) => {
                if t.audio == on {
                    return Ok(());
                }
                t.audio = on;
                if on {
                    self.alternation.forget(t.id);
                    t.wake()?;
                }
            }
            Msg::Suspended(_, ok) if t.sleep.pending() => {
                let wake = t.sleep == Sleep::WakeRequested
                    || (t.reader.is_none() && !t.can_sleep(selected && !external));
                t.sleep = if ok {
                    Sleep::Sleeping
                } else {
                    // No release can follow a rejected suspension. Invalidate
                    // even a late probe result for this document.
                    t.probe = None;
                    Sleep::Refused
                };
                if wake {
                    t.wake()?
                }
            }
            Msg::Open(_, url) if selected && !self.shell.locked() && self.panel == Panel::Page => {
                let opener = (!t.private).then(|| (id, t.page.navigation_count()));
                self.open_link(url::Url::parse(&url)?, false)?;
                self.tabs[self.active].opener = opener;
                return Ok(());
            }
            Msg::Blocked(_) if selected => {
                self.shell.counter(t.page.blocked());
                return Ok(());
            }
            Msg::FilterFault(_) => {
                if let Some(view) = t.view.as_ref() {
                    web::stop(view)?
                }
                return Err("Falha ao interceptar um pedido. A navegação foi interrompida.".into());
            }
            _ => return Ok(()),
        }
        // Title and sleep indicators are confined to the tab strip. Leave
        // the address edit, panels, article layout and WebView bounds alone.
        if restore_volume {
            self.apply_volume(index)?;
            return self.render(false, false);
        }
        if !update_url && !active_load {
            if !strip_changed && sleeping == t.sleep.asleep() {
                return Ok(());
            }
            if self.shell.update_tab(index, t) {
                return Ok(());
            }
        }
        self.render(update_url, false)
    }
    fn check_downloads(&mut self, notify: bool) -> Result<()> {
        self.check_downloads_at(notify, Instant::now())
    }
    fn check_downloads_at(&mut self, notify: bool, now: Instant) -> Result<()> {
        let visible = self.panel == Panel::Downloads && !self.window.is_minimized();
        let activity = self.downloads.tick(now, visible, self.scope());
        let notify = notify || activity.changed;
        let dismiss = matches!(self.panel, Panel::Save(_)) && !self.downloads.pending(self.scope());
        if dismiss {
            self.panel = Panel::Downloads;
        }
        self.progress_at = activity.deadline;
        let mut direct = false;
        if notify || self.progress_at.is_none() {
            for index in 0..self.tabs.len() {
                let tab = &self.tabs[index];
                let busy = activity.active(tab.id);
                if !busy && tab.downloading && tab.home() && !tab.page.has_document() {
                    // A direct download has no live page to preserve. Retain its
                    // history in the native panel and release the renderer.
                    self.detach_empty_view(index)?;
                }
                let tab = &mut self.tabs[index];
                if busy && !tab.downloading && !tab.page.has_document() && tab.reader.is_none() {
                    // Navigating directly to an attachment creates no document.
                    // Return to the native home behind the consent panel.
                    tab.url.clear();
                    tab.loading = false;
                    if !tab.private {
                        tab.title = "Download".into()
                    }
                    if index == self.active && self.panel == Panel::Page && !self.shell.editing() {
                        direct = true;
                        self.panel = Panel::Downloads;
                    }
                }
                tab.downloading = busy;
                if busy {
                    self.alternation.forget(tab.id);
                    tab.wake()?
                }
            }
        }
        if notify
            || dismiss
            || self.progress_at.is_none()
            || visible
                && !self
                    .downloads
                    .update_progress(self.scope(), |id, progress, detail| {
                        self.shell.update_download(id, progress, detail)
                    })
        {
            self.render(direct, direct || dismiss)?;
        }
        Ok(())
    }
    fn late_check(&self) -> Option<Instant> {
        let tab = self.current();
        if tab.visible && !tab.loading && tab.reader.is_none() {
            tab.page.late_check()
        } else {
            None
        }
    }
    fn reader_deadline(&self) -> Option<Instant> {
        let t = self.current();
        if t.visible && t.reader.is_some() {
            reader::deadline()
        } else {
            None
        }
    }
    fn timers(&mut self) -> Result<()> {
        // Scroll, download and cosmetic timers share Tao's wake-up. Avoid
        // scanning all controllers again unless this deadline actually fired.
        let now = self.now();
        if self.cold_wakeup.is_some_and(|at| now >= at) {
            self.release_cold_tabs(now)?;
        }
        if self
            .reader_deadline()
            .is_some_and(|at| at <= Instant::now())
            && reader::advance()
        {
            self.render(false, false)?;
        }
        if self
            .preparation_until
            .is_some_and(|at| at <= Instant::now())
        {
            self.preparation_until = None;
            self.release_idle_filters();
        }
        if self
            .reading_filters_until
            .is_some_and(|at| at <= Instant::now())
        {
            self.release_idle_filters();
        }
        if let Some(r) = &self.retiring
            && r.deadline <= Instant::now()
        {
            // Shared or failed runtimes might never signal exit. Try the
            // requested settings once, propagating any WebView2 rejection.
            self.release_profile(r.deadline)?;
        }
        if self.late_check().is_some_and(|at| at <= Instant::now())
            && let Some(view) = self.current().view.as_ref()
        {
            self.filters
                .check_late_elements(view, &self.current().page)?;
            self.shell.counter(self.current().page.blocked());
        }
        if self.progress_at.is_some_and(|due| due <= Instant::now()) {
            self.check_downloads(false)?;
        }
        if self.auto_update()
            && self
                .filters
                .deadline()
                .is_some_and(|due| due <= Instant::now())
        {
            self.filters.refresh(false)?;
            if self.panel == Panel::Protection {
                self.render(false, false)?
            }
        }
        Ok(())
    }
    fn release_tabs(&mut self) {
        self.downloads.shutdown();
        self.tabs.clear();
        self.retiring = None;
        reader::hide();
    }

    fn schedule(&mut self) -> ControlFlow {
        if self.exit {
            if !self.tabs.is_empty() {
                self.window.set_visible(false);
                self.release_tabs();
            }
            // Do not join the cleanup worker on the UI thread while it is
            // waiting for a WebView2 browser process to exit.
            return if self.sessions.shutdown_ready() {
                ControlFlow::Exit
            } else {
                ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(40))
            };
        }
        let (tabs, settled, group) = self.tab_deadline(native::Shell::pressure);
        let standby = self.standby_deadline(settled, group);
        let mut deadline = self
            .progress_at
            .into_iter()
            .chain(self.late_check())
            .chain(self.reader_deadline())
            .chain(self.preparation_until)
            .chain(self.reading_filters_until)
            .chain(standby)
            .chain(self.retiring.as_ref().map(|r| r.deadline))
            .min();
        if self.auto_update()
            && let Some(at) = self.filters.deadline()
        {
            deadline = Some(deadline.map_or(at, |d| d.min(at)));
        }
        if let Some(d) = deadline {
            match tabs {
                ControlFlow::WaitUntil(at) => ControlFlow::WaitUntil(at.min(d)),
                _ => ControlFlow::WaitUntil(d),
            }
        } else {
            tabs
        }
    }
    // Re-evaluate only on state changes or the next actual deadline. A rejected
    // suspension isn't retried in a loop; the next activation clears it.
    fn tab_deadline(
        &mut self,
        under_pressure: impl FnOnce(&native::Shell) -> bool,
    ) -> (ControlFlow, bool, bool) {
        let elapsed = self.start.elapsed();
        let now = elapsed.as_secs();
        let state = if let Some(start) = self.minimized {
            WindowState::Minimized(now - start)
        } else if self.focused_since.is_some() {
            WindowState::Active
        } else {
            WindowState::Inactive
        };
        let external = self.external_play();
        let gaming = external || self.current().game;
        // Use one fixed deadline for the whole window. At second precision
        // this gives 2–3 s of cache reduction before suspension, never a poll.
        let handoff = self
            .minimized
            .filter(|_| external && matches!(self.mode, Mode::Economy))
            .map(|s| Duration::from_secs(s + 3))
            .filter(|at| *at > elapsed);
        let mut next = Duration::MAX;
        let candidates = &mut self.sleep_candidates;
        candidates.clear();
        // Pending and sleeping views still count towards their own pool's budget.
        let mut pages = [0usize; 2];
        let mut burst = policy::Burst::default();
        let mut controllers = 0;
        let detect_burst = !gaming && matches!(self.mode, Mode::Economy) && self.tabs.len() >= 4;
        // VectraCompasso: reuse this pass for the standby hint. Count only
        // confirmed, still eligible ordinary pages, never pending requests.
        let count_group = self.focused_since.is_none()
            && matches!(self.mode, Mode::Economy)
            && self.tabs.len() > cold::SETTLED
            && self.tabs.get(self.active).is_some_and(|t| {
                matches!(
                    t.standby,
                    standby::Standby::Normal | standby::Standby::Waiting(_)
                )
            });
        let mut quiet = 0;
        let mut may_release = false;
        for (index, tab) in self.tabs.iter_mut().enumerate() {
            if tab.view.is_none() {
                continue;
            }
            controllers += 1;
            if tab.confirmation.waiting() {
                if let Some(end) = tab.confirmation.deadline(elapsed) {
                    next = next.min(end);
                } else {
                    tab.opener = None;
                }
            }
            if index == self.active && self.focused_since.is_some() && tab.visible {
                tab.confirmation.foreground();
            }
            if tab.reader.is_some() {
                tab.suspend_covered_site();
                continue;
            }
            if !tab.url.is_empty() {
                pages[usize::from(tab.private)] += 1;
            }
            if (external || (index != self.active && tab.standby.reduced()))
                && let Some(at) = tab.stage_game_sleep(handoff)
            {
                next = next.min(at);
                continue;
            }
            may_release = may_release || tab.may_release();
            let selected = index == self.active && !external;
            if tab.sleep != Sleep::Awake {
                let counted = count_group
                    && quiet < cold::SETTLED
                    && !selected
                    && !tab.private
                    && tab.sleep.asleep()
                    && tab.can_sleep(false);
                quiet += usize::from(counted);
                if detect_burst && matches!(tab.sleep, Sleep::Pending | Sleep::Sleeping) {
                    burst.observe(elapsed, tab.hidden_at, tab.sleep.asleep(), || {
                        (counted || tab.can_sleep(selected)) && tab.brief_visit()
                    });
                }
                continue;
            }
            if !tab.can_sleep(selected) {
                continue;
            }
            if gaming {
                let due = gaming::sleep_at(tab.idle_since(), external);
                if due <= elapsed {
                    tab.request_sleep(index != self.active);
                } else {
                    next = next.min(due);
                }
                continue;
            }
            if detect_burst {
                burst.observe(elapsed, tab.hidden_at, false, || tab.brief_visit());
            }
            candidates.push(policy::Candidate {
                index,
                score: tab.usage.score(now),
                hidden_at: tab.hidden_at,
                private: tab.private,
            });
        }
        let pressure = !candidates.is_empty() && under_pressure(&self.shell);
        if pressure {
            self.alternation = policy::Alternation::default();
        }
        if !candidates.is_empty()
            && let Some(start) = self.minimized
        {
            for dt in [15, 60, 300, 900] {
                if start + dt > now {
                    next = next.min(Duration::from_secs(start + dt));
                    break;
                }
            }
        }
        // Share the remaining settling window across a confirmed burst.
        // Re-evaluate in the existing event pass. Never assume a pending
        // suspension will succeed or advance the reserved page before it.
        let away = self.unfocused_since.is_some();
        let can_finish = burst.active()
            && away
            && self.tabs.get(self.active).is_some_and(|t| {
                t.visible && t.view.is_some() && t.reader.is_none() && !t.private && !t.loading
            });
        let tail_delay = burst.tail_delay(controllers, can_finish);
        let finish_pair = can_finish && burst.last_pair(controllers, candidates.len(), away);
        let mut budgets = self.mode.budgets(state, pressure, pages);
        for (i, rank) in self.mode.ranked(candidates) {
            let tab = &mut self.tabs[i];
            let mut budget = budgets(tab.private, rank, &tab.usage);
            let expected =
                tab.idle_pattern(&self.alternation, rank, pages[usize::from(tab.private)]);
            let capped = if let Some(delay) = tail_delay {
                budget.min(delay)
            } else if finish_pair && rank > 0 {
                budget.min(Duration::from_millis(250))
            } else {
                burst.cap(budget, rank, away)
            };
            if capped < budget && expected == policy::ReturnTime::Unknown && tab.brief_visit() {
                budget = capped;
            }
            let due = self
                .mode
                .sleep_at(tab.idle_since(), budget, expected, self.unfocused_since);
            if due <= elapsed {
                tab.request_sleep(matches!(self.mode, Mode::Economy));
            } else {
                next = next.min(due)
            }
        }
        // Every automatic release needs a suspended, approved page. Both
        // a positive probe reply and TrySuspend completion re-enter here.
        self.cold_wakeup = if may_release {
            self.cold_deadline()
        } else {
            None
        };
        if let Some(deadline) = self.cold_wakeup {
            next = next.min(Duration::from_secs(deadline));
        }
        let flow = if next == Duration::MAX {
            ControlFlow::Wait
        } else {
            ControlFlow::WaitUntil(self.start + next)
        };
        (flow, burst.settled(controllers), quiet >= cold::SETTLED)
    }
}
fn storage() -> Result<std::path::PathBuf> {
    Ok(std::path::PathBuf::from(
        std::env::var_os("LOCALAPPDATA").ok_or("Pasta de dados indisponível")?,
    )
    .join("VectraHorizon"))
}

fn run() -> Result<()> {
    #[cfg(not(feature = "dev-mcp"))]
    let site = apps::startup()?;
    let base = storage()?;
    #[cfg(not(feature = "dev-mcp"))]
    let Some(mut updater) = updates::Session::enter(&base, site.as_ref())? else {
        return Ok(());
    };
    #[cfg(not(feature = "dev-mcp"))]
    security::initialize(&base);
    #[cfg(not(feature = "dev-mcp"))]
    site_visual::initialize(&base);
    #[cfg(feature = "dev-mcp")]
    let ai = mcp::ai_origin()?.is_some();
    #[cfg(feature = "dev-mcp")]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--refresh-filters")) {
        return shields::prepare(&base.join("Filters/v1"));
    }
    let events = EventLoopBuilder::<Msg>::with_user_event().build();
    // Site applications retain the system frame even if expanded into a browser.
    #[cfg(not(feature = "dev-mcp"))]
    let integrated = site.is_none();
    #[cfg(feature = "dev-mcp")]
    let integrated = true;
    let window = WindowBuilder::new()
        .with_decorations(!integrated)
        .with_undecorated_shadow(integrated)
        .with_title({
            #[cfg(feature = "dev-mcp")]
            if ai {
                concat!("VectraHorizon v", env!("CARGO_PKG_VERSION"), " · Modo IA")
            } else {
                concat!("VectraHorizon v", env!("CARGO_PKG_VERSION"))
            }
            #[cfg(not(feature = "dev-mcp"))]
            concat!("VectraHorizon v", env!("CARGO_PKG_VERSION"))
        })
        .with_window_icon(Some(Icon::from_resource(
            1,
            Some(PhysicalSize::new(32, 32)),
        )?))
        .with_taskbar_icon(Some(Icon::from_resource(
            1,
            Some(PhysicalSize::new(64, 64)),
        )?))
        .with_theme(Some(Theme::Dark))
        .with_inner_size(LogicalSize::new(1180, 760))
        .with_min_inner_size(LogicalSize::new(560, 470))
        .with_background_color((17, 22, 35, 255))
        .with_visible(false)
        .with_focused(!cfg!(feature = "dev-mcp"))
        .with_focusable(!cfg!(feature = "dev-mcp"));
    // Keep the normal bounds for Restore and leave site windows and tests unchanged.
    #[cfg(not(feature = "dev-mcp"))]
    let window = window.with_maximized(site.is_none());
    let window = window.build(&events)?;
    #[cfg(feature = "dev-mcp")]
    let test = selftest::Run::from_args()?;
    #[cfg(feature = "dev-mcp")]
    let data = test.as_ref().map_or(base.as_path(), |r| r.root.as_path());
    #[cfg(not(feature = "dev-mcp"))]
    let data = base.as_path();
    let dir = data.join(if cfg!(feature = "dev-mcp") {
        "DevelopmentProfile"
    } else {
        "Profile"
    });
    let shell = native::Shell::start(&window, events.create_proxy())?;
    let mut app = Browser {
        tabs: vec![Tab::new(1, 0, false)],
        site: None,
        #[cfg(feature = "dev-mcp")]
        testing: test.is_some(),
        #[cfg(feature = "dev-mcp")]
        online_test: test.as_ref().is_some_and(selftest::Run::online),
        #[cfg(feature = "dev-mcp")]
        pending_selection: None,
        #[cfg(feature = "dev-mcp")]
        ai,
        sessions: privacy::Sessions::new(data.join(if cfg!(feature = "dev-mcp") {
            "DevPrivateSessions"
        } else {
            "PrivateSessions"
        })),
        filters: shields::Service::new(base.join("Filters/v1"), events.create_proxy()),
        preparation_until: None,
        reading_filters_until: None,
        reader_loader: reader::Loader::new(events.create_proxy()),
        reading_sites: reader::Preferences::factory(),
        dns: dns::Settings::new(events.create_proxy()),
        retiring: None,
        downloads: downloads::Manager::default(),
        panel: Panel::Page,
        progress_at: None,
        ctx: WebContext::new(Some(dir)),
        graphics: std::cell::OnceCell::new(),
        shell,
        window,
        active: 0,
        next_id: 2,
        start: Instant::now(),
        last_switch: 0,
        next_park: 0,
        cold_wakeup: None,
        alternation: policy::Alternation::default(),
        focused_since: None,
        unfocused_since: None,
        minimized: None,
        external_game: false,
        wide_pane: None,
        mode: Mode::default(),
        private_default: shields::PrivateLevel::default(),
        restore_tabs: true,
        closed: Vec::new(),
        session_dir: None,
        sleep_candidates: Vec::new(),
        connecting: false,
        vpn_ready: None,
        #[cfg(not(feature = "dev-mcp"))]
        update: updates::Tracker::new(updater.installed()),
        capturing: None,
        exit: false,
    };
    #[cfg(not(feature = "dev-mcp"))]
    if site.is_none()
        && let Err(err) = app.restore_session(&base)
    {
        native::error(&format!(
            "Não foi possível recuperar as abas. {err}\nA sessão foi preservada. O salvamento está pausado nesta janela."
        ));
    }
    app.render(true, false)?;
    #[cfg(not(feature = "dev-mcp"))]
    if site.is_none()
        && let Err(err) = app.update.start(&base, updates::Trigger::Startup)
    {
        native::error(&format!("Falha ao consultar atualizações. {err}"));
    }
    #[cfg(not(feature = "dev-mcp"))]
    {
        if let Some(site) = site {
            app.launch_site(site)?;
        }
        app.window.set_visible(true);
        if app.site.is_none() {
            if app.current().queued.is_none() {
                app.shell.focus();
            } else if let Err(err) = app.activate() {
                native::error(&format!("Não foi possível abrir a aba restaurada. {err}"));
            }
        } else {
            app.render(false, true)?;
        }
    }
    #[cfg(feature = "dev-mcp")]
    if let Some(run) = &test {
        run.start(events.create_proxy())?;
    } else {
        mcp::start(events.create_proxy())?;
    }
    events.run(move |event, _, flow| {
        if app.exit && !matches!(event, Event::LoopDestroyed) {
            // The browser is closed. Pump only the platform queue. Late
            // commands and controller callbacks must never access freed tabs.
            *flow = app.schedule();
            return;
        }
        let action = match event {
            // Tao defaults to Poll. A hidden MCP can receive only initialize,
            // tools/list and ping for hours, none of which reach this thread.
            // Schedule the first wait even if the window never receives a resize.
            Event::NewEvents(StartCause::Init) => Ok(()),
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if !app.downloads.has_active(None) || app.shell.confirm_cancel() {
                    app.save_session(false);
                    app.exit = true;
                }
                Ok(())
            }
            Event::WindowEvent {
                event: WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. },
                ..
            } => app.window_changed(),
            Event::UserEvent(msg) => {
                let result = app.message(msg);
                #[cfg(feature = "dev-mcp")]
                mcp::finish_selection(&mut app);
                result
            }
            Event::NewEvents(StartCause::ResumeTimeReached { .. }) => app.timers(),
            Event::LoopDestroyed => {
                if !app.tabs.is_empty() {
                    app.release_tabs();
                }
                let clean = app.sessions.finish();
                #[cfg(not(feature = "dev-mcp"))]
                if clean && app.exit && let Some(notice) = app.update.notice.take()
                    && let Err(err) = updater.finish(notice) {
                    native::error(&format!("Falha ao abrir a atualização verificada. {err}"));
                }
                #[cfg(feature = "dev-mcp")]
                if let Some(run) = &test {
                    run.finish(clean)
                }
                if !clean {
                    #[cfg(feature = "dev-mcp")]
                    eprintln!("Limpeza de dados temporários pendente.");
                    #[cfg(not(feature = "dev-mcp"))]
                    native::error("A limpeza de dados temporários não terminou. O VectraHorizon tentará novamente na próxima abertura.");
                }
                return;
            }
            _ => return,
        };
        if let Err(err) = action {
            #[cfg(feature = "dev-mcp")]
            eprintln!("{err}");
            #[cfg(not(feature = "dev-mcp"))]
            native::error(&err.to_string());
        }
        *flow = app.schedule();
    })
}

fn main() {
    #[cfg(not(feature = "dev-mcp"))]
    if let Some(exit) = dns::system::helper() {
        std::process::exit(exit);
    }
    if let Err(err) = run() {
        #[cfg(feature = "dev-mcp")]
        {
            eprintln!("{err}");
            std::process::exit(1)
        }
        #[cfg(not(feature = "dev-mcp"))]
        native::error(&format!("Não foi possível abrir o VectraHorizon.\n{err}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_loading_indicator_is_reused_only_before_the_first_commit() {
        let mut tab = Tab::new(1, 0, false);
        tab.url = "https://id.example/start".into();
        tab.loading = true;
        assert!(tab.page.start(tab.url.clone(), false));
        assert!(!tab.initial_load_visible());
        tab.visible = true;
        assert!(tab.initial_load_visible());
        tab.page.toggle();
        assert!(!tab.initial_load_visible());
        tab.page.toggle();
        tab.private = true;
        assert!(!tab.initial_load_visible());
        tab.private = false;
        tab.loading = false;
        assert!(!tab.initial_load_visible());
        tab.loading = true;
        tab.page.commit(&tab.url);
        assert!(!tab.initial_load_visible());
        assert!(tab.page.start(tab.url.clone(), false));
        assert!(!tab.initial_load_visible());
    }

    #[test]
    fn live_confirmation_accepts_handoff_without_becoming_idle() {
        let mut tab = Tab::new(1, 0, false);
        tab.page.commit("https://id.example/wait");
        assert!(!tab.accepts_handoff());
        tab.sleep = Sleep::Sleeping;
        assert!(tab.accepts_handoff());
        assert!(tab.confirmation.begin(Duration::ZERO, true));
        assert!(!tab.accepts_handoff());
        tab.sleep = Sleep::Awake;
        assert!(tab.accepts_handoff());
        assert!(!tab.controller_available(false));
        tab.downloading = true;
        assert!(!tab.accepts_handoff());
        tab.downloading = false;
        tab.private = true;
        assert!(!tab.accepts_handoff());
        tab.private = false;
        tab.standby = standby::Standby::RestoreFailed;
        assert!(!tab.accepts_handoff());
        tab.standby = standby::Standby::Normal;
        assert!(
            tab.confirmation
                .deadline(Duration::from_secs(120))
                .is_none()
        );
        assert!(!tab.accepts_handoff());
        assert!(tab.controller_available(false));
    }
}
