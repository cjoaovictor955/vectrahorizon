//! Economy retains a small in-memory record only for untouched, replayable pages.
//! A failed or late inspection always leaves the suspended document intact.
use crate::{Browser, Tab, policy::Mode};
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};
use url::Url;
use webview2_com::{
    Microsoft::Web::WebView2::Win32::{ICoreWebView2_3, ICoreWebView2_8},
    take_pwstr,
};
use windows::core::{BOOL, Interface, PWSTR};
use wry::{WebView, WebViewExtWindows};

const MIN_PAGES: usize = 3;
const LARGE_SESSION: usize = 6;
const MANY_PAGES: usize = 8;
const BRIEF_IDLE: u64 = 60;
const SMALL_SESSION_IDLE: u64 = 90;
const STATIC_GROUP_IDLE: u64 = 30;
const UNUSED_RESERVE_IDLE: u64 = 120;
const BACKGROUND: u64 = 28;
const FOREGROUND: u64 = 180;
const BURST_PAGES: usize = 10;
const BURST_IDLE: u64 = 16;
const QUIET: u64 = 6;
const STATIC_IDLE: u64 = 12;
const STATIC_FOCUSED_IDLE: u64 = 20;
const MIN_AGE: u64 = 8;
pub(super) const SETTLED: usize = 5;
const BATCH: usize = 2;

fn release_at(hidden_at: u64, last_switch: u64, delay: u64) -> u64 {
    // Selecting one tab changes which other tab is kept in reserve. Let the
    // user finish switching before evicting the previous reserve.
    (hidden_at + delay).max(last_switch + BACKGROUND)
}

struct ColdPlan {
    reserve: usize,
    delay: u64,
    earliest: u64,
    crowded: bool,
    burst: bool,
    away: Option<u64>,
    settled: bool,
    small_settled: bool,
}

impl ColdPlan {
    fn min_pages(unfocused_since: Option<u64>) -> usize {
        if unfocused_since.is_some() {
            MIN_PAGES
        } else {
            LARGE_SESSION
        }
    }

    fn new(
        pages: usize,
        reserve: usize,
        unfocused_since: Option<u64>,
        last_switch: u64,
    ) -> Option<Self> {
        if pages < Self::min_pages(unfocused_since) {
            return None;
        }
        let (delay, earliest) = if pages < LARGE_SESSION {
            // For small windows require continuous absence. A panel, a quick
            // switch to another app or an old hidden tab alone isn't enough.
            (
                SMALL_SESSION_IDLE,
                unfocused_since?.max(last_switch) + SMALL_SESSION_IDLE,
            )
        } else if unfocused_since.is_some() {
            (BACKGROUND, 0)
        } else {
            (FOREGROUND, 0)
        };
        Some(Self {
            reserve,
            delay,
            earliest,
            crowded: pages >= MANY_PAGES && unfocused_since.is_none(),
            burst: pages >= BURST_PAGES,
            away: unfocused_since,
            settled: false,
            small_settled: pages < LARGE_SESSION,
        })
    }

    fn with_activity(mut self, live: usize, sleeping: usize) -> Self {
        // Queued links and already released controllers cannot by themselves
        // accelerate the last few live documents.
        self.burst &= live >= LARGE_SESSION;
        // A native foreground may have all five remaining controllers
        // asleep. That is still a small session, not a six-page backlog.
        self.settled = live >= LARGE_SESSION && sleeping >= SETTLED;
        // Small sessions have a continuous absence floor. Require every
        // other live page to be asleep before shortening that floor.
        self.small_settled &= live >= MIN_PAGES && sleeping + 1 == live;
        self
    }

    fn due(&self, hidden_at: u64, last_switch: u64) -> u64 {
        self.earliest
            .max(release_at(hidden_at, last_switch, self.delay))
    }

    // Under a large foreground workload shorten the wait only for a page
    // visited briefly. The most recent background controller stays in reserve.
    fn tab_due(&self, tab: &Tab, last_switch: u64) -> u64 {
        let hidden = tab.idle_since().as_secs();
        if self.small_settled
            && let Some(away) = self.away
            && tab.usage.brief()
            && tab.probe.as_ref().is_some_and(Probe::cheap)
        {
            return hidden.max(last_switch).max(away) + STATIC_GROUP_IDLE;
        }
        // Only shorten a settled foreground backlog for verified, untouched
        // static documents. A new selection restarts the entire grace period.
        if self.settled
            && self.crowded
            && tab.usage.brief()
            && tab.probe.as_ref().is_some_and(Probe::cheap)
        {
            return (hidden.max(last_switch) + STATIC_FOCUSED_IDLE).min(release_at(
                hidden,
                last_switch,
                BRIEF_IDLE,
            ));
        }
        // VectraRitmo: a backlog of briefly visited pages can shrink earlier.
        // Keep long visits and returns on the ordinary retention policy.
        if self.burst && tab.usage.brief() {
            // A completed wave of suspensions allows separate clocks for
            // stability of this page and recent interactions with the window.
            let due = match self.away {
                Some(away) if self.settled && tab.probe.as_ref().is_some_and(Probe::cheap) => {
                    (hidden + MIN_AGE).max(last_switch.max(away) + QUIET)
                }
                Some(away) => hidden.max(last_switch).max(away) + BURST_IDLE,
                None => hidden.max(last_switch) + 40,
            };
            return due.min(self.due(hidden, last_switch));
        }
        // VectraMargem: even below the burst threshold, a settled set of
        // sleeping pages can release a fast static visit. Require the full
        // grace period since all three events, including a late load.
        if self.settled
            && let Some(away) = self.away
            && tab.usage.brief()
            && tab.probe.as_ref().is_some_and(Probe::cheap)
        {
            return (hidden.max(last_switch).max(away) + STATIC_IDLE)
                .min(self.due(hidden, last_switch));
        }
        if self.crowded && tab.usage.brief() {
            release_at(hidden, last_switch, BRIEF_IDLE)
        } else {
            self.due(hidden, last_switch)
        }
    }
}

// Do not replay arbitrary actions, search queries, signed links, or private-network targets.
// Limit automatic reloads to home pages, language roots and recognized article paths.
fn destination(raw: &str) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    if url.scheme() != "https"
        || url.port().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || !crate::dns::valid_host(url.domain()?)
        || raw.len() > 4096
    {
        return None;
    }
    let path = url.path();
    let locale = path.strip_prefix('/')?.strip_suffix('/').is_some_and(|s| {
        let (lang, region) = s.split_once('-').unwrap_or((s, "US"));
        lang.len() == 2
            && lang.bytes().all(|c| c.is_ascii_lowercase())
            && region.len() == 2
            && region.bytes().all(|c| c.is_ascii_alphabetic())
    });
    (path == "/" || locale || crate::reader::article(&url)).then_some(url)
}

const KEEP: u8 = 0;
const ORDINARY: u8 = 1;
const CHEAP: u8 = 2;

fn inspection(reply: &str) -> u8 {
    match reply {
        "1" => ORDINARY,
        "2" => CHEAP,
        _ => KEEP,
    }
}

pub(super) struct Probe {
    cost: Arc<AtomicU8>,
    target: Url,
}

impl Probe {
    pub(super) fn approved(&self) -> bool {
        matches!(self.cost.load(Ordering::Acquire), ORDINARY | CHEAP)
    }

    fn cheap(&self) -> bool {
        self.cost.load(Ordering::Acquire) == CHEAP
    }

    pub(super) fn start(tab: &Tab, view: &WebView) -> Option<Self> {
        if tab.private || tab.restored || !tab.page.can_reopen() {
            return None;
        }
        let target = destination(&tab.url)?;
        let cost = Arc::new(AtomicU8::new(KEEP));
        let result = cost.clone();
        // The callback owns only this suspension's flag. Selecting, navigating
        // or closing the tab drops its interest in any late result.
        view.evaluate_script_with_callback(include_str!("cold.js"), move |reply| {
            let verdict = inspection(&reply);
            result.store(verdict, Ordering::Release);
            // Pending and rejected documents have no eviction timer. Either
            // positive verdict can make this group eligible for the first time.
            if matches!(verdict, ORDINARY | CHEAP) && Arc::strong_count(&result) > 1 {
                crate::native::post(crate::Msg::StaticProbeReady);
            }
        })
        .ok()?;
        Some(Self { cost, target })
    }

    fn confirmed(&self, tab: &Tab, view: &WebView) -> windows::core::Result<bool> {
        if !self.approved() || !tab.page.can_reopen() || self.target.as_str() != tab.url {
            return Ok(false);
        }
        Self::still_suspended(tab, view)
    }

    fn still_suspended(tab: &Tab, view: &WebView) -> windows::core::Result<bool> {
        let core = view.webview();
        let mut flag = BOOL::default();
        // SAFETY: final recheck on the owning STA. The tab still owns the
        // controller. No borrowed Rust state escapes through these getters.
        unsafe {
            core.cast::<ICoreWebView2_3>()?.IsSuspended(&mut flag)?;
            if !flag.as_bool() {
                return Ok(false);
            }
            core.CanGoBack(&mut flag)?;
            if flag.as_bool() {
                return Ok(false);
            }
            core.CanGoForward(&mut flag)?;
            if flag.as_bool() {
                return Ok(false);
            }
            core.cast::<ICoreWebView2_8>()?
                .IsDocumentPlayingAudio(&mut flag)?;
            if flag.as_bool() {
                return Ok(false);
            }
            let mut ptr = PWSTR::null();
            core.Source(&mut ptr)?;
            Ok(take_pwstr(ptr) == tab.url)
        }
    }
}

// The common profile has one worker-filter subscription. Process its owner
// last so a batch transfers that subscription at most once, to a survivor.
// Parking replaces records in place and never changes tab indices.
fn release_order(tabs: &[Tab]) -> impl Iterator<Item = usize> + use<> {
    let owner = tabs.iter().position(|t| !t.private && t.workers);
    (0..tabs.len())
        .filter(move |&i| Some(i) != owner)
        .chain(owner)
}

// A native foreground can retire the whole group only as one unit. With
// a live website in front, other tabs can keep their controllers and state.
fn reserve_candidate(tab: &Tab, site: bool) -> bool {
    tab.sleep.asleep()
        && tab.can_sleep(false)
        && tab.probe.as_ref().is_some_and(Probe::approved)
        && (!site || tab.usage.brief())
}

impl Browser {
    pub(super) fn release_suspended_menu(&mut self) -> crate::Result<()> {
        use crate::native::{Choice, choices};
        if self.current().private
            || self.panel != crate::Panel::Page
            || self.shell.locked()
            || self.site.is_some()
            || cfg!(feature = "dev-mcp")
        {
            return Ok(());
        }
        let targets = self.suspended_targets();
        if targets.is_empty() {
            choices(&[
                Choice::heading(
                    "Nenhuma aba disponível",
                    "As abas protegidas continuam abertas.",
                ),
                Choice::new("Fechar", ""),
            ])?;
            return Ok(());
        }
        let count = targets.len();
        let label = if count == 1 {
            "Liberar 1 aba".into()
        } else {
            format!("Liberar {count} abas")
        };
        if choices(&[
            Choice::heading("Recarregar ao voltar", "Dados não salvos podem se perder."),
            Choice::new("Cancelar", ""),
            Choice::new(&label, "Manter as abas na barra").detail(),
        ])? == 3
        {
            self.release_batch(targets)?;
        }
        Ok(())
    }

    // Snapshot exactly what the user confirmed. A dialog can pump window
    // messages. Recheck identity, address and every exclusion at commit time.
    pub(super) fn suspended_targets(&self) -> Vec<(usize, u64, Url)> {
        release_order(&self.tabs)
            .filter_map(|i| {
                let url = self.release_target(i)?;
                let tab = &self.tabs[i];
                Probe::still_suspended(tab, tab.view.as_ref()?)
                    .ok()?
                    .then_some((i, tab.id, url))
            })
            .collect()
    }

    pub(super) fn release_batch(
        &mut self,
        targets: Vec<(usize, u64, Url)>,
    ) -> crate::Result<usize> {
        let mut released = 0;
        for (i, id, url) in targets {
            if self.tabs.get(i).is_some_and(|tab| tab.id == id)
                && self.release_target(i).as_ref() == Some(&url)
            {
                self.release_confirmed(i)?;
                released += 1;
            }
        }
        Ok(released)
    }

    pub(super) fn release_target(&self, i: usize) -> Option<Url> {
        let tab = self.tabs.get(i)?;
        if i == self.active
            || self.current().private
            || self.panel != crate::Panel::Page
            || self.shell.locked()
            || self.site.is_some()
            || tab.private
            || tab.awaiting_rules
            || tab.awaiting_profile
            || !tab.sleep.asleep()
            || !tab.can_sleep(false)
            || !tab.page.can_reload_from_address()
            || self.downloads.has_active(Some(tab.id))
        {
            return None;
        }
        crate::address::dropped(&tab.url, false).filter(|url| crate::google::check(url).is_ok())
    }

    pub(super) fn release_confirmed(&mut self, i: usize) -> crate::Result<()> {
        let target = self
            .release_target(i)
            .ok_or("A aba precisa estar suspensa e disponível para reabrir.")?;
        let tab = &self.tabs[i];
        let view = tab.view.as_ref().ok_or("A página já foi liberada.")?;
        if !Probe::still_suspended(tab, view)? {
            return Err("A página mudou ou não pode ser reaberta pelo endereço.".into());
        }
        self.park(i, self.now(), target)?;
        self.release_idle_filters();
        Ok(())
    }

    fn cold_plan(&self) -> Option<ColdPlan> {
        // Each tab contributes at most one live or parked page. Check the
        // upper bound before walking the controllers on every window event.
        if !matches!(self.mode, Mode::Economy)
            || self.tabs.len() < ColdPlan::min_pages(self.unfocused_since)
        {
            return None;
        }
        let mut count = 0;
        let mut live = 0;
        let mut sleeping = 0;
        let mut newest = None;
        for (i, tab) in self.tabs.iter().enumerate() {
            if tab.private || tab.reader.is_some() {
                continue;
            }
            if tab.parked.is_some() {
                count += 1;
            }
            if tab.view.is_some() && !tab.home() {
                count += 1;
                live += 1;
                if i != self.active {
                    newest = newest.max(Some((tab.hidden_at, i)));
                    sleeping += usize::from(tab.sleep.asleep() && tab.can_sleep(false));
                }
            }
        }
        let plan = ColdPlan::new(count, newest?.1, self.unfocused_since, self.last_switch)?;
        let mut plan = plan.with_activity(live, sleeping);
        // Never turn the all-or-nothing home policy into a partial eviction.
        if plan.small_settled {
            let active = self.current();
            plan.small_settled = !active.private
                && active.view.is_some()
                && active.reader.is_none()
                && !active.loading
                && !active.interrupted
                && self.panel == crate::Panel::Page
                && !self.downloads.has_active(None);
        }
        Some(plan)
    }

    fn background_deadline(&self) -> Option<u64> {
        let plan = self.cold_plan()?;
        self.tabs
            .iter()
            .enumerate()
            .filter(|(i, t)| {
                *i != plan.reserve
                    && t.probe.as_ref().is_some_and(Probe::approved)
                    && t.sleep.asleep()
                    && t.can_sleep(*i == self.active)
            })
            .map(|(_, t)| plan.tab_due(t, self.last_switch))
            .min()
    }

    // With a native foreground surface, the last controller is also the
    // difference between keeping a whole process group and keeping none.
    fn reserve_deadline(&self, now: u64, pressure: impl FnOnce() -> bool) -> Option<u64> {
        let since = self.unfocused_since?;
        let site = self.current().view.is_some();
        // Downloads displays native history. Only pending or running transfers
        // need their controller, and both are covered by has_active below.
        if !matches!(self.mode, Mode::Economy)
            || !matches!(self.panel, crate::Panel::Page | crate::Panel::Downloads)
            || self.tabs.len() < 2
            || self.preparation_until.is_some()
            || self.filters.loading()
            || !self.filters.ready()
            || self.reader_loader.busy != 0
            || self.downloads.has_active(None)
        {
            return None;
        }
        let mut since = since.max(self.last_switch);
        // Only retire an entire static group early behind the native home.
        // A site, article, download panel or single warm page keeps its grace.
        let mut static_group = !site
            && self.panel == crate::Panel::Page
            && self.current().home()
            && self.current().reader.is_none();
        let mut controllers = 0;
        let mut mixed = false;
        for (i, t) in self.tabs.iter().enumerate() {
            if t.private || t.loading || t.awaiting_rules || t.awaiting_profile || t.interrupted {
                return None;
            }
            if i != self.active && t.view.is_some() {
                if t.reader.is_some() {
                    return None;
                }
                if !reserve_candidate(t, site) {
                    if site {
                        mixed = true;
                        continue;
                    }
                    return None;
                }
                static_group =
                    static_group && t.usage.brief() && t.probe.as_ref().is_some_and(Probe::cheap);
                controllers += 1;
                since = since.max(t.idle_since().as_secs());
            }
        }
        if controllers == 0 {
            return None;
        }
        let deadline = since
            + if site {
                UNUSED_RESERVE_IDLE
            } else if static_group && controllers >= 2 {
                STATIC_GROUP_IDLE
            } else {
                SMALL_SESSION_IDLE
            };
        // An extra reload in a mixed group costs more than a resume. Only
        // spend it when Windows actually needs the memory. No polling timer.
        (!mixed || now < deadline || pressure()).then_some(deadline)
    }

    // Keep the selected controller for play or instant return. A game may
    // reclaim only positively identified, cheap, static background documents.
    fn game_due(&self, index: usize) -> Option<u64> {
        let tab = &self.tabs[index];
        if index == self.active
            || tab.pinned
            || tab.private
            || tab.vpn.active()
            || !tab.sleep.asleep()
            || !tab.can_sleep(false)
            || !tab.probe.as_ref()?.cheap()
        {
            return None;
        }
        let start = if self.external_play() {
            self.minimized?
        } else {
            self.last_switch
        };
        // Give a short accidental toggle time to cancel. At second precision
        // this guarantees at least three full seconds before the first batch.
        Some(tab.idle_since().as_secs().max(start) + 4)
    }

    pub(super) fn cold_deadline(&self) -> Option<u64> {
        if self.external_play() || self.current().game {
            return (0..self.tabs.len())
                .filter_map(|i| self.game_due(i))
                .min()
                .map(|at| at.max(self.next_park));
        }
        self.background_deadline()
            .into_iter()
            .chain(self.reserve_deadline(self.now(), || self.shell.pressure()))
            .min()
            .map(|at| at.max(self.next_park))
    }

    fn park(&mut self, i: usize, now: u64, target: Url) -> crate::Result<()> {
        self.handoff_workers(i)?;
        self.downloads.detach(self.tabs[i].id);
        // Fresh identity prevents queued WebView callbacks from touching
        // the replacement. No DOM, passwords, thumbnails or disk cache.
        let mut record = Tab::new(self.next_id, now, false);
        self.next_id += 1;
        record.parked = Some(target);
        record.page.visual.set(self.tabs[i].page.visual.get());
        record.muted = self.tabs[i].muted;
        record.pinned = self.tabs[i].pinned;
        record.volume = self.tabs[i].volume;
        record.volume_origin = self.tabs[i].volume_origin.take();
        record.group = self.tabs[i].group.take();
        std::mem::swap(&mut record.title, &mut self.tabs[i].title);
        std::mem::swap(&mut record.usage, &mut self.tabs[i].usage);
        self.tabs[i] = record;
        if !self.shell.update_tab(i, &self.tabs[i]) {
            self.render(false, false)?;
        }
        Ok(())
    }

    fn release_reserve(&mut self, now: u64) -> crate::Result<()> {
        if self.shell.state() == 0 {
            self.unfocused_since = None;
            return Ok(());
        }
        if self.current().view.is_some() {
            // Recheck each document just before releasing it. A refusal,
            // late callback or COM failure must not discard a different tab.
            let mut released = 0;
            for i in release_order(&self.tabs) {
                if i != self.active
                    && reserve_candidate(&self.tabs[i], true)
                    && self.try_park(i, now)?
                {
                    released += 1;
                    if released == BATCH {
                        self.next_park = now + 1;
                        break;
                    }
                }
            }
            return Ok(());
        }
        for (i, t) in self.tabs.iter_mut().enumerate() {
            if i != self.active
                && let Some(view) = &t.view
                && !t
                    .probe
                    .as_ref()
                    .is_some_and(|p| matches!(p.confirmed(t, view), Ok(true)))
            {
                // A rejected inspection must not re-arm an expired timer.
                t.probe = None;
                return Ok(());
            }
        }
        for i in release_order(&self.tabs) {
            if i != self.active
                && self.tabs[i].view.is_some()
                && let Some(p) = self.tabs[i].probe.take()
            {
                self.park(i, now, p.target)?;
            }
        }
        if self.current().view.is_none() {
            self.reading_filters_until = None;
            self.filters.release();
        }
        Ok(())
    }

    fn try_park(&mut self, index: usize, now: u64) -> crate::Result<bool> {
        let tab = &mut self.tabs[index];
        if index == self.active || tab.private || !tab.sleep.asleep() || !tab.can_sleep(false) {
            return Ok(false);
        }
        let Some(probe) = tab.probe.take() else {
            return Ok(false);
        };
        let Some(view) = tab.view.as_ref() else {
            return Ok(false);
        };
        if self.downloads.has_active(Some(tab.id))
            || !matches!(probe.confirmed(tab, view), Ok(true))
        {
            return Ok(false);
        }
        self.park(index, now, probe.target)?;
        Ok(true)
    }

    pub(super) fn release_cold_tabs(&mut self, now: u64) -> crate::Result<()> {
        self.release_cold_tabs_when(now, crate::native::Shell::pressure)
    }

    pub(super) fn release_cold_tabs_when(
        &mut self,
        now: u64,
        pressure: impl FnOnce(&crate::native::Shell) -> bool,
    ) -> crate::Result<()> {
        if now < self.next_park {
            return Ok(());
        }
        if self.external_play() || self.current().game {
            let mut count = 0;
            // Pace controller destruction while a game is drawing. Outside the
            // browser the window is minimized and two can be retired at once.
            let limit = if self.external_play() { BATCH } else { 1 };
            for i in release_order(&self.tabs) {
                if self.game_due(i).is_some_and(|due| due <= now) && self.try_park(i, now)? {
                    count += 1;
                    if count == limit {
                        self.next_park = now + 1;
                        break;
                    }
                }
            }
            if count != 0 {
                self.release_idle_filters();
            }
            return Ok(());
        }
        if self
            .reserve_deadline(now, || pressure(&self.shell))
            .is_some_and(|at| now >= at)
        {
            return self.release_reserve(now);
        }
        let Some(plan) = self.cold_plan() else {
            return Ok(());
        };
        let mut released = 0;
        for i in release_order(&self.tabs) {
            let tab = &self.tabs[i];
            if i == plan.reserve
                || tab.private
                || !tab.probe.as_ref().is_some_and(Probe::approved)
                || !tab.sleep.asleep()
                || !tab.can_sleep(i == self.active)
                || now < plan.tab_due(tab, self.last_switch)
            {
                continue;
            }
            if !self.try_park(i, now)? {
                continue;
            }
            released += 1;
            if released == BATCH {
                // Return to Tao between batches and re-evaluate the active
                // tab, downloads and reserve before tearing down more views.
                self.next_park = now + 1;
                break;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_positive_replies_can_schedule_a_release() {
        let probe = Probe {
            cost: Arc::new(AtomicU8::new(KEEP)),
            target: destination("https://example.org/").unwrap(),
        };
        assert!(!probe.approved());
        for (reply, expected) in [("0", false), ("null", false), ("1", true), ("2", true)] {
            probe.cost.store(inspection(reply), Ordering::Release);
            assert_eq!(probe.approved(), expected);
        }
    }

    #[test]
    fn release_requires_both_suspension_and_approval_in_either_order() {
        use crate::Sleep;
        let mut tab = Tab::new(1, 0, false);
        let reply = Arc::new(AtomicU8::new(KEEP));
        tab.sleep = Sleep::Sleeping;
        assert!(!tab.may_release());
        tab.probe = Some(Probe {
            cost: reply.clone(),
            target: destination("https://example.org/").unwrap(),
        });
        assert!(!tab.may_release());
        reply.store(ORDINARY, Ordering::Release);
        assert!(tab.may_release());

        reply.store(CHEAP, Ordering::Release);
        for state in [
            Sleep::Awake,
            Sleep::Refused,
            Sleep::WakeRequested,
            Sleep::Pending,
        ] {
            tab.sleep = state;
            assert!(!tab.may_release());
        }
        tab.sleep = Sleep::Sleeping;
        assert!(tab.may_release());
        tab.probe = None;
        assert!(!tab.may_release());
    }

    #[test]
    fn static_visits_can_retire_while_busy_or_valuable_tabs_keep_their_budget() {
        let mut t = Tab::new(1, 0, false);
        t.hidden_at = std::time::Duration::from_secs(45);
        let confirmed = Arc::new(AtomicU8::new(CHEAP));
        t.probe = Some(Probe {
            cost: confirmed.clone(),
            target: destination("https://example.org/").unwrap(),
        });
        let plan = ColdPlan::new(9, 0, None, 50).unwrap().with_activity(9, 8);
        assert_eq!(plan.tab_due(&t, 50), 70);
        assert_eq!(plan.tab_due(&t, 63), 83);
        confirmed.store(ORDINARY, Ordering::Release);
        assert_eq!(plan.tab_due(&t, 50), 105);
        confirmed.store(CHEAP, Ordering::Release);
        t.usage.visit(51);
        assert_eq!(plan.tab_due(&t, 50), 225);
    }
    #[test]
    fn only_fast_static_visits_qualify_for_early_release_in_medium_groups() {
        let mut t = Tab::new(1, 0, false);
        t.hidden_at = std::time::Duration::from_secs(5);
        let shared = Arc::new(AtomicU8::new(KEEP));
        t.probe = Some(Probe {
            cost: shared.clone(),
            target: destination("https://example.org/").unwrap(),
        });
        let plan = ColdPlan::new(8, 1, Some(12), 10)
            .unwrap()
            .with_activity(8, 7);
        assert_eq!(plan.tab_due(&t, 10), 38);
        shared.store(ORDINARY, Ordering::Release);
        assert_eq!(plan.tab_due(&t, 10), 38);
        shared.store(CHEAP, Ordering::Release);
        assert_eq!(plan.tab_due(&t, 10), 24);
        assert_eq!(plan.tab_due(&t, 16), 28);
        let few = ColdPlan::new(8, 1, Some(12), 10)
            .unwrap()
            .with_activity(5, 4);
        assert_eq!(few.tab_due(&t, 10), 38);
        let native = ColdPlan::new(5, 1, Some(12), 10)
            .unwrap()
            .with_activity(5, 5);
        assert_eq!(native.tab_due(&t, 10), 102);
        let partial = ColdPlan::new(8, 1, Some(12), 10)
            .unwrap()
            .with_activity(5, 5);
        assert_eq!(partial.tab_due(&t, 10), 38);
        t.usage.visit(16);
        assert_eq!(plan.tab_due(&t, 10), 38);
    }

    #[test]
    fn settled_background_uses_age_and_switch_quiet_time_separately() {
        let mut t = Tab::new(1, 0, false);
        t.hidden_at = std::time::Duration::from_secs(10);
        let initial = || ColdPlan::new(12, 1, Some(10), 40).unwrap();
        let shared = Arc::new(AtomicU8::new(KEEP));
        t.probe = Some(Probe {
            cost: shared.clone(),
            target: destination("https://example.org/").unwrap(),
        });
        let settled = initial().with_activity(10, 9);
        for reply in ["false", "null", "true", "", "3", "2.0", "\"2\""] {
            assert_eq!(inspection(reply), KEEP);
        }
        assert_eq!(settled.tab_due(&t, 40), 56);
        shared.store(inspection("1"), Ordering::Release);
        assert_eq!(settled.tab_due(&t, 40), 56);
        shared.store(inspection("2"), Ordering::Release);
        assert_eq!(settled.tab_due(&t, 40), 46);
        assert_eq!(initial().with_activity(6, 4).tab_due(&t, 40), 56);
        assert_eq!(initial().with_activity(5, 4).tab_due(&t, 40), 68);
        let foreground = ColdPlan::new(12, 1, None, 40).unwrap().with_activity(10, 9);
        assert_eq!(foreground.tab_due(&t, 40), 60);
        shared.store(ORDINARY, Ordering::Release);
        assert_eq!(foreground.tab_due(&t, 40), 80);
        shared.store(CHEAP, Ordering::Release);
        assert_eq!(
            ColdPlan::new(12, 1, Some(43), 40)
                .unwrap()
                .with_activity(10, 9)
                .tab_due(&t, 40),
            49
        );
        let plan = initial().with_activity(10, 9);
        assert_eq!(plan.tab_due(&t, 40), 46);
        assert_eq!(plan.tab_due(&t, 45), 51);
        t.load_finished(false, std::time::Duration::from_secs(44));
        assert_eq!(plan.tab_due(&t, 45), 52);
        t.usage.visit(46);
        assert_eq!(plan.tab_due(&t, 45), 73);
    }
    #[test]
    fn burst_reclaims_brief_pages_only_after_a_quiet_interval() {
        let mut t = Tab::new(1, 0, false);
        t.hidden_at = std::time::Duration::from_secs(11);
        let plan = ColdPlan::new(10, 1, Some(20), 23).unwrap();
        assert_eq!(plan.tab_due(&t, 23), 39);
        assert_eq!(
            ColdPlan::new(10, 1, Some(34), 23).unwrap().tab_due(&t, 23),
            50
        );
        t.load_finished(false, std::time::Duration::from_secs(38));
        assert_eq!(plan.tab_due(&t, 23), 54);
        t.usage.visit(40);
        assert_eq!(plan.tab_due(&t, 23), 66);
        let active = ColdPlan::new(10, 1, None, 23).unwrap();
        assert_eq!(active.tab_due(&t, 23), 218);
    }
    #[test]
    fn settled_small_window_only_accelerates_untouched_static_pages() {
        use std::time::Duration;
        let mut tab = Tab::new(4, 0, false);
        tab.hidden_at = Duration::from_secs(4);
        let verdict = Arc::new(AtomicU8::new(CHEAP));
        tab.probe = Some(Probe {
            cost: verdict.clone(),
            target: destination("https://example.org/").unwrap(),
        });
        let plan = || ColdPlan::new(5, 1, Some(11), 8).unwrap();
        let ready = plan().with_activity(5, 4);
        assert_eq!(ready.tab_due(&tab, 8), 41);
        assert_eq!(ready.tab_due(&tab, 17), 47);
        assert_eq!(plan().with_activity(5, 3).tab_due(&tab, 8), 101);
        assert_eq!(plan().with_activity(5, 5).tab_due(&tab, 8), 101);
        assert_eq!(plan().with_activity(2, 1).tab_due(&tab, 8), 101);
        tab.load_finished(false, Duration::from_secs(19));
        assert_eq!(ready.tab_due(&tab, 8), 49);
        for cost in [KEEP, ORDINARY] {
            verdict.store(cost, Ordering::Release);
            assert_eq!(ready.tab_due(&tab, 8), 109);
        }
        verdict.store(CHEAP, Ordering::Release);
        tab.usage.visit(22);
        assert_eq!(ready.tab_due(&tab, 8), 109);
    }

    #[test]
    fn small_sessions_need_three_pages_and_continuous_window_inactivity() {
        assert_eq!(ColdPlan::min_pages(None), 6);
        assert_eq!(ColdPlan::min_pages(Some(0)), 3);
        assert!(ColdPlan::new(2, 0, Some(10), 20).is_none());
        for pages in 3..=5 {
            assert!(ColdPlan::new(pages, 1, None, 50).is_none());
            let plan = ColdPlan::new(pages, 1, Some(120), 50).unwrap();
            assert_eq!(plan.due(15, 50), 210);
            assert_eq!(plan.due(150, 50), 240);
            let switched = ColdPlan::new(pages, 1, Some(10), 180).unwrap();
            assert_eq!(switched.due(15, 180), 270);
        }
        assert_eq!(ColdPlan::new(6, 1, None, 50).unwrap().due(5, 50), 185);
        assert_eq!(ColdPlan::new(6, 1, Some(49), 50).unwrap().due(5, 50), 78);
    }

    #[test]
    fn batch_leaves_the_worker_filter_on_a_live_controller_until_the_last_release() {
        let mut tabs = [
            Tab::new(1, 0, true),
            Tab::new(2, 0, false),
            Tab::new(3, 0, false),
        ];
        tabs[0].workers = true;
        assert_eq!(release_order(&tabs).collect::<Vec<_>>(), [0, 1, 2]);
        tabs[1].workers = true;
        assert_eq!(release_order(&tabs).collect::<Vec<_>>(), [0, 2, 1]);
    }

    #[test]
    fn late_background_load_waits_without_stealing_the_recent_tab_reserve() {
        use std::time::Duration;
        let mut slow = Tab::new(1, 0, false);
        let mut recent = Tab::new(2, 0, false);
        slow.hidden_at = Duration::from_secs(5);
        recent.hidden_at = Duration::from_secs(12);
        slow.load_finished(false, Duration::from_secs(30));
        let plan = ColdPlan::new(8, 1, None, 12).unwrap();
        assert_eq!(plan.tab_due(&slow, 12), 90);
        assert!(slow.hidden_at < recent.hidden_at, "loading is not a visit");
        slow.hidden_at = Duration::from_secs(43);
        assert_eq!(plan.tab_due(&slow, 43), 103);
    }

    #[test]
    fn only_quick_visits_get_shorter_retention_in_a_crowded_foreground_window() {
        let mut tab = Tab::new(1, 0, false);
        tab.hidden_at = std::time::Duration::from_secs(10);
        let light = ColdPlan::new(7, 1, None, 20).unwrap();
        assert_eq!(light.tab_due(&tab, 20), 190);
        let many = ColdPlan::new(8, 1, None, 20).unwrap();
        assert_eq!(many.tab_due(&tab, 20), 70);
        assert_eq!(many.tab_due(&tab, 65), 93);
        let inactive = ColdPlan::new(8, 1, Some(20), 20).unwrap();
        assert_eq!(inactive.tab_due(&tab, 20), 48);
        tab.usage.visit(21);
        assert_eq!(many.tab_due(&tab, 21), 190);
    }

    #[test]
    fn switching_extends_the_deadline_even_for_an_old_background_page() {
        assert_eq!(release_at(50, 100, BACKGROUND), 128);
        assert_eq!(release_at(5, 200, FOREGROUND), 228);
        assert_eq!(release_at(110, 100, FOREGROUND), 290);
    }

    #[test]
    fn restricts_replay_to_plain_public_landings_and_articles() {
        for url in [
            "https://example.org/",
            "https://example.org/pt-BR/",
            "https://example.org/blog/rust",
        ] {
            assert!(destination(url).is_some(), "{url}");
        }
        for url in [
            "https://example.org/logout",
            "https://example.org/blog/edit",
            "http://example.org/",
            "https://example.org/cart",
            "https://example.org/?token=1",
            "https://example.org/#a",
            "https://localhost/",
            "https://127.0.0.1/",
            "https://user@example.org/",
            "https://example.org:8443/",
        ] {
            assert!(destination(url).is_none(), "{url}");
        }
    }
}
