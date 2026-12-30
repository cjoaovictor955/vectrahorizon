//! An unfocused or covered page can stay live without holding the foreground
//! memory budget. Never send a low-memory request to a sleeping tab.
use crate::{Browser, Mode, Sleep, Tab, web};
use std::time::{Duration, Instant};

const DELAY: Duration = Duration::from_secs(8);
const SETTLED_DELAY: Duration = Duration::from_secs(3);
// Let the last suspension finish its cleanup before reducing the one
// visible controller. A quick return cancels the hint altogether.
const QUIET_AFTER_SUSPEND: Duration = Duration::from_millis(500);

// After the ordinary standby grace period, let visibility resume the
// renderer. A separate Resume can run a queued timer ahead of presentation.
pub(super) fn recent_switch(
    elapsed: Duration,
    hidden: Duration,
    leaving_idle: bool,
    brief: bool,
) -> bool {
    // On the first switch out of LOW the outgoing controller still needs
    // its normal budget restored. Avoid starting a hidden timer alongside
    // that handoff. On the next switch overlap Resume with native layout.
    (!leaving_idle || !brief) && elapsed.checked_sub(hidden).is_some_and(|age| age < DELAY)
}

// VectraFlux observes only the initial burst. Two readings suffice on small
// pages. A large renderer gets a bounded window to cool down, never a poller.
pub(super) struct Recovery {
    due: Instant,
    end: Instant,
    pid: u32,
    peak: u64,
    previous: Option<(u64, u64)>, // working set in MiB, cumulative CPU in ms
    reducing: bool,
}
impl Recovery {
    #[cfg(feature = "dev-mcp")]
    pub(super) fn status(&self) -> (u64, bool) {
        (self.peak, self.reducing)
    }
    pub(super) fn new(now: Instant) -> Self {
        Self {
            due: now + Duration::from_secs(4),
            end: now + Duration::from_secs(24),
            pid: 0,
            peak: 0,
            previous: None,
            reducing: false,
        }
    }
    fn advance(
        &mut self,
        now: Instant,
        read: impl FnOnce() -> Option<(u32, u64, u64)>,
    ) -> Option<Instant> {
        if now >= self.end {
            return None;
        }
        if now < self.due {
            return Some(self.due);
        }
        if self.reducing {
            return None;
        }
        let (pid, mb, cpu) = read()?;
        if self.pid != 0 && pid != self.pid {
            return None;
        }
        // A regressing cumulative CPU counter invalidates the previous
        // peak even if Windows has reused the same numeric PID.
        let last = match self.previous {
            Some((previous_mb, old)) => Some((previous_mb, cpu.checked_sub(old)?)),
            None => None,
        };
        self.pid = pid;
        self.previous = Some((mb, cpu));
        self.peak = self.peak.max(mb);
        let wait = if self.peak < 320 {
            if last.is_some() {
                return None;
            }
            // For a renderer already holding substantial memory, sample
            // sooner so a short burst is less likely to fall between reads.
            if mb >= 192 { 2 } else { 4 }
        } else if self.peak - mb >= 192
            && mb <= self.peak / 2
            // Readings are at least one second apart. A skipped or delayed
            // sample must not dilute a recent burst of CPU activity.
            && last.is_some_and(|(_, ms)| u128::from(ms) * 15 < 1000)
        {
            self.reducing = true;
            2
        } else if mb == self.peak
            && last == Some((mb, 0))
            && self.end.duration_since(now) >= Duration::from_secs(3)
        {
            // Skip one process enumeration on an idle plateau. Leave room
            // for the last reading before the observation window closes.
            2
        } else {
            1
        };
        self.due = (now + Duration::from_secs(wait)).min(self.end);
        // At the window boundary no further sample is allowed. Only a
        // temporary LOW target needs an event there to restore NORMAL.
        (self.reducing || self.due < self.end).then_some(self.due)
    }
}

#[derive(Default)]
pub(super) enum Standby {
    #[default]
    Normal,
    Waiting(Instant),
    Low,
    Unsupported,
    RestoreFailed,
}

impl Standby {
    pub(super) fn reduced(&self) -> bool {
        matches!(self, Self::Low | Self::RestoreFailed)
    }

    fn update(
        &mut self,
        eligible: bool,
        now: Instant,
        set: impl FnOnce(bool) -> bool,
    ) -> Option<Instant> {
        self.update_after(eligible, now, DELAY, set)
    }

    fn update_after(
        &mut self,
        eligible: bool,
        now: Instant,
        delay: Duration,
        set: impl FnOnce(bool) -> bool,
    ) -> Option<Instant> {
        match *self {
            Self::Unsupported | Self::RestoreFailed => return None,
            Self::Low if !eligible => {
                *self = if set(false) {
                    Self::Normal
                } else {
                    Self::RestoreFailed
                };
            }
            Self::Low => {}
            _ if !eligible => *self = Self::Normal,
            Self::Normal if !delay.is_zero() => {
                let due = now + delay;
                *self = Self::Waiting(due);
                return Some(due);
            }
            Self::Waiting(due) if now < due && !delay.is_zero() => {
                // A confirmation can shorten the original grace period once.
                // Repeated events must never slide the deadline forwards.
                let due = due.min(now + delay);
                *self = Self::Waiting(due);
                return Some(due);
            }
            Self::Normal | Self::Waiting(_) => {
                *self = if set(true) {
                    Self::Low
                } else {
                    Self::Unsupported
                };
            }
        }
        None
    }
}

impl Tab {
    fn can_reduce_memory(&self) -> bool {
        !self.confirmation.waiting()
            && self.pane.is_none()
            && !self.private
            && !self.loading
            && !self.page.navigation.busy()
            && !self.downloading
            && !self.protected
            && self.mix != crate::audio::Mix::Solo
            && !self.interrupted
            && !self.audio
            && self.sleep == Sleep::Awake
            && self.page.has_document()
    }

    // LOW while awake, then NORMAL before TrySuspend. A failed reset remains
    // in RestoreFailed, which controller_idle excludes from suspension.
    pub(super) fn stage_game_sleep(&mut self, until: Option<Duration>) -> Option<Duration> {
        let view = self.view.as_ref()?;
        if until.is_none() && !matches!(self.standby, Standby::Low) {
            return None;
        }
        let eligible = until.is_some()
            && self.sleep == Sleep::Awake
            && !self.visible
            && !self.private
            && !self.loading
            && self.page.has_document()
            && self.controller_available(false);
        self.standby
            .update_after(eligible, Instant::now(), Duration::ZERO, |low| {
                web::memory_target(view, low).is_ok()
            });
        if eligible && matches!(self.standby, Standby::Low) {
            until
        } else {
            None
        }
    }

    pub(super) fn reset_standby(&mut self) {
        self.recovery = None;
        if matches!(self.standby, Standby::Normal | Standby::Unsupported) {
            return;
        }
        // If the runtime failed to restore the target, retry only on explicit
        // wake/navigation. Do not schedule a timer or mix it with TrySuspend.
        if matches!(self.standby, Standby::RestoreFailed) {
            self.standby = Standby::Low;
        }
        self.standby.update(false, Instant::now(), |low| {
            self.view
                .as_ref()
                .is_some_and(|v| web::memory_target(v, low).is_ok())
        });
    }
}

impl Browser {
    pub(super) fn standby_deadline(&mut self, settled: bool, group: bool) -> Option<Instant> {
        // Only the selected page owns this timer, even with queued links.
        let tab = self.tabs.get(self.active)?;
        tab.view.as_ref()?;
        // A game in an inactive window stays awake but can shed caches like
        // other pages. Focus cancels the grace period or restores NORMAL.
        if self.external_play() {
            return None;
        }
        let allowed = matches!(self.mode, Mode::Economy)
            && self.focused_since.is_none()
            && tab.can_reduce_memory();
        // Most foreground events have neither a pending sample nor a
        // target to restore. Skip the controller checks and clock read.
        if !allowed && tab.recovery.is_none() && matches!(tab.standby, Standby::Normal) {
            return None;
        }
        // Confirmations in the scheduler pass may shorten an existing grace
        // period. update_after never slides its original deadline forwards.
        // A burst is a short-lived signal, derived from the existing suspend
        // replies. Only the remaining awake, visible page changes its target.
        let quiet_window = allowed
            && self.unfocused_since.is_some()
            && self.minimized.is_none()
            && self.panel == crate::Panel::Page
            && tab.visible
            && !tab.pinned
            && !tab.game
            && !tab.awaiting_rules
            && !tab.awaiting_profile;
        // A lone document opened briefly and left in a background window
        // has no hidden controllers to acknowledge. Use the group grace, not
        // the burst shortcut. Focus still restores NORMAL immediately.
        let lone = quiet_window && self.tabs.len() == 1 && tab.brief_visit();
        let delay = if settled && quiet_window {
            QUIET_AFTER_SUSPEND
        } else if lone || (allowed && group) {
            SETTLED_DELAY
        } else {
            DELAY
        };
        let observe = tab.recovery.is_some()
            && matches!(self.mode, Mode::Economy)
            && tab.visible
            && !tab.loading
            && !tab.private
            && !tab.game
            && tab.controller_available(false)
            && tab.sleep == Sleep::Awake
            && tab.page.has_document()
            && !tab.pinned;
        let tab = &mut self.tabs[self.active];
        let view = tab.view.as_ref()?;
        let now = Instant::now();
        let already_reducing = tab.recovery.as_ref().is_some_and(|r| r.reducing);
        let next = tab
            .recovery
            .as_mut()
            .filter(|_| observe)
            .and_then(|r| r.advance(now, || web::renderer_sample(view)));
        if next.is_none() {
            tab.recovery = None;
        }
        let reclaim = tab.recovery.as_ref().is_some_and(|r| r.reducing);
        // In the background the normal LOW target may already be active.
        // Ask only this quiet page to collect unreachable JS once. Never
        // broadcast memory pressure to unrelated views or flush live data.
        if reclaim && !already_reducing && allowed {
            web::collect_idle(view);
        }
        let normal = tab.standby.update_after(
            allowed || reclaim,
            now,
            if reclaim { Duration::ZERO } else { delay },
            |low| web::memory_target(view, low).is_ok(),
        );
        normal.into_iter().chain(next).min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_confirmation_keeps_the_document_available_only_until_return_or_expiry() {
        let mut tab = Tab::new(1, 0, false);
        tab.page.commit("https://id.example/confirm");
        let at = Duration::from_secs(20);
        assert!(tab.can_reduce_memory() && tab.controller_idle(false));
        assert!(tab.confirmation.begin(at, true));
        assert!(!tab.can_reduce_memory() && !tab.controller_idle(false));
        tab.confirmation.finish();
        assert!(tab.can_reduce_memory() && tab.controller_idle(false));
        tab.confirmation.foreground();
        assert!(tab.confirmation.begin(at, true));
        assert!(
            tab.confirmation
                .deadline(at + Duration::from_secs(119))
                .is_some()
        );
        assert!(!tab.can_reduce_memory() && !tab.controller_idle(false));
        assert!(
            tab.confirmation
                .deadline(at + Duration::from_secs(120))
                .is_none()
        );
        assert!(tab.can_reduce_memory() && tab.controller_idle(false));
        tab.protected = true;
        assert!(!tab.can_reduce_memory() && !tab.controller_idle(false));
    }

    #[test]
    fn early_resume_stops_at_the_ordinary_standby_deadline() {
        let hidden = Duration::from_secs(64);
        let recent = hidden + DELAY - Duration::from_millis(1);
        assert!(!recent_switch(Duration::ZERO, hidden, true, false));
        assert!(recent_switch(recent, hidden, true, false));
        assert!(!recent_switch(recent, hidden, true, true));
        assert!(recent_switch(recent, hidden, false, false));
        assert!(recent_switch(recent, hidden, false, true));
        assert!(!recent_switch(hidden + DELAY, hidden, true, false));
        assert!(!recent_switch(hidden + DELAY * 8, hidden, false, false));
    }

    #[test]
    fn settling_group_can_shorten_a_pending_wait_but_cannot_delay_or_force_it() {
        let now = Instant::now();
        let mut target = Standby::Normal;
        let armed = target.update_after(true, now, DELAY, |_| panic!());
        assert_eq!(armed, Some(now + DELAY));
        let confirmation = now + Duration::from_secs(1);
        let due = confirmation + SETTLED_DELAY;
        assert_eq!(
            target.update_after(true, confirmation, SETTLED_DELAY, |_| panic!()),
            Some(due)
        );
        assert_eq!(
            target.update_after(true, confirmation, DELAY, |_| panic!()),
            Some(due)
        );
        assert_eq!(
            target.update_after(false, due, SETTLED_DELAY, |_| panic!()),
            None
        );
        assert!(matches!(target, Standby::Normal));
    }

    #[test]
    fn burst_requires_drop_and_quiet_then_restores_without_polling() {
        let start = Instant::now();
        let mut r = Recovery::new(start);
        let at = |sec| start + Duration::from_secs(sec);
        assert_eq!(r.advance(start, || panic!()), Some(at(4)));
        for (sec, mb, cpu) in [(4, 80, 5), (8, 600, 900), (9, 170, 1300), (10, 160, 1310)] {
            assert!(r.advance(at(sec), || Some((7, mb, cpu))).is_some());
            assert_eq!(r.reducing, sec == 10);
        }
        assert!(r.advance(at(12), || panic!()).is_none());
        let mut warm = Recovery::new(start);
        assert_eq!(warm.advance(at(4), || Some((7, 220, 4))), Some(at(6)));
        assert_eq!(warm.advance(at(6), || Some((7, 480, 240))), Some(at(7)));
        assert!(warm.advance(at(24), || panic!()).is_none());
        assert!(!warm.reducing);
        for sample in [Some((7, 130, 33)), None, Some((8, 80, 10))] {
            let mut r = Recovery::new(start);
            r.advance(at(4), || Some((7, 140, 8)));
            assert!(r.advance(at(8), || sample).is_none());
            assert!(!r.reducing);
        }
    }

    #[test]
    fn idle_peak_spaces_reads_but_keeps_the_last_opportunity_to_recover() {
        let start = Instant::now();
        let at = |sec| start + Duration::from_secs(sec);
        let mut r = Recovery::new(start);
        let mut reads = Vec::new();
        for sec in 4..=23 {
            let due = r.advance(at(sec), || {
                reads.push(sec);
                Some((7, if sec == 23 { 180 } else { 600 }, 800))
            });
            assert!(due.is_some());
            assert_eq!(r.reducing, sec == 23);
        }
        assert_eq!(reads, [4, 5, 7, 9, 11, 13, 15, 17, 19, 21, 23]);
        assert_eq!(r.advance(at(24), || panic!()), None);

        let mut late = Recovery::new(start);
        assert_eq!(late.advance(at(21), || Some((7, 600, 800))), Some(at(22)));
        assert_eq!(late.advance(at(22), || Some((7, 600, 800))), Some(at(23)));
        assert_eq!(late.advance(at(23), || Some((7, 180, 866))), Some(at(24)));
        assert!(late.reducing);
    }

    #[test]
    fn spaced_reads_do_not_dilute_activity_or_delay_the_next_busy_sample() {
        let start = Instant::now();
        let at = |sec| start + Duration::from_secs(sec);
        let mut r = Recovery::new(start);
        for (sec, mb, cpu, due) in [
            (4, 400, 100, 5),
            (5, 600, 100, 6),
            (6, 600, 110, 7),
            (7, 600, 110, 9),
            (9, 180, 177, 10),
            (10, 180, 243, 12),
        ] {
            assert_eq!(r.advance(at(sec), || Some((7, mb, cpu))), Some(at(due)));
            assert_eq!(r.reducing, sec == 10);
        }
        assert_eq!(r.advance(at(12), || panic!()), None);
    }

    #[test]
    fn decreasing_cpu_invalidates_the_renderer_peak() {
        let start = Instant::now();
        let at = |sec| start + Duration::from_secs(sec);
        let mut r = Recovery::new(start);
        assert_eq!(r.advance(at(4), || Some((7, 600, 800))), Some(at(5)));
        // Even if the PID looks unchanged, a cumulative counter cannot go
        // backwards. The earlier peak no longer belongs to a reliable series.
        assert_eq!(r.advance(at(5), || Some((7, 500, 10))), None);
        assert!(!r.reducing);
    }

    #[test]
    fn final_sample_only_schedules_a_wakeup_to_restore_the_target() {
        let start = Instant::now();
        let at = |sec| start + Duration::from_secs(sec);
        for (mb, expected) in [(500, None), (160, Some(at(24)))] {
            let mut r = Recovery::new(start);
            assert_eq!(r.advance(at(4), || Some((7, 600, 800))), Some(at(5)));
            assert_eq!(r.advance(at(23), || Some((7, mb, 810))), expected);
            assert_eq!(r.reducing, expected.is_some());
            assert_eq!(r.advance(at(24), || panic!()), None);
        }
    }

    #[test]
    fn game_preparation_has_one_low_request_and_a_guarded_handoff() {
        let now = Instant::now();
        let mut state = Standby::Normal;
        assert!(state.update(true, now, |_| panic!()).is_some());
        state.update_after(true, now, Duration::ZERO, |low| low);
        assert!(state.reduced());
        state.update_after(true, now, Duration::ZERO, |_| panic!());
        state.update(false, now, |low| !low);
        assert!(!state.reduced());
        state.update_after(true, now, Duration::ZERO, |low| low);
        state.update(false, now, |_| false);
        assert!(matches!(state, Standby::RestoreFailed));
        assert!(state.reduced());
        state.update_after(true, now, Duration::ZERO, |_| panic!());
    }
    #[test]
    fn shorter_grace_is_cancelled_by_focus_and_never_moves() {
        let mut state = Standby::Normal;
        let now = Instant::now();
        let due = now + SETTLED_DELAY;
        assert_eq!(
            state.update_after(true, now, SETTLED_DELAY, |_| panic!()),
            Some(due)
        );
        assert_eq!(
            state.update(true, now + Duration::from_secs(1), |_| panic!()),
            Some(due)
        );
        assert_eq!(state.update(false, due, |_| panic!()), None);
        assert_eq!(
            state.update_after(true, due, SETTLED_DELAY, |_| panic!()),
            Some(due + SETTLED_DELAY)
        );
        assert_eq!(state.update(true, due + SETTLED_DELAY, |low| low), None);
        assert!(state.reduced());
        assert_eq!(state.update(false, due + SETTLED_DELAY, |low| !low), None);
        assert!(!state.reduced());
    }

    #[test]
    fn short_focus_changes_never_reduce_memory_or_extend_a_pending_deadline() {
        let mut state = Standby::default();
        let t = Instant::now();
        let due = t + DELAY;
        assert_eq!(state.update(true, t, |_| panic!()), Some(due));
        assert_eq!(
            state.update(true, t + Duration::from_secs(1), |_| panic!()),
            Some(due)
        );
        assert_eq!(state.update(false, due, |_| panic!()), None);
        assert_eq!(state.update(true, due, |_| panic!()), Some(due + DELAY));
        assert!(!state.reduced());
    }

    #[test]
    fn settling_can_only_shorten_an_existing_deadline() {
        let mut state = Standby::Normal;
        let t = Instant::now();
        let pause = QUIET_AFTER_SUSPEND;
        let confirmed = t + Duration::from_millis(750);
        let due = confirmed + pause;
        assert_eq!(state.update(true, t, |_| panic!()), Some(t + DELAY));
        assert_eq!(
            state.update_after(true, confirmed, pause, |_| panic!()),
            Some(due)
        );
        assert_eq!(
            state.update_after(true, confirmed + pause / 2, pause, |_| panic!()),
            Some(due)
        );
        assert_eq!(state.update(true, due, |low| low), None);
        assert!(state.reduced());
        assert_eq!(state.update(false, due, |low| !low), None);
        let normal = due + DELAY;
        assert_eq!(state.update(true, due, |_| panic!()), Some(normal));
        assert_eq!(
            state.update_after(true, normal - pause / 2, pause, |_| panic!()),
            Some(normal)
        );
        assert_eq!(state.update(false, normal, |_| panic!()), None);
        assert!(!state.reduced());
    }

    #[test]
    fn confirmed_burst_advances_pending_target_once_and_focus_restores_it() {
        let mut state = Standby::default();
        let t = Instant::now();
        assert_eq!(state.update(true, t, |_| panic!()), Some(t + DELAY));
        let confirmed = t + Duration::from_millis(1500);
        assert_eq!(
            state.update_after(true, confirmed, Duration::ZERO, |low| low),
            None
        );
        assert!(state.reduced());
        assert_eq!(state.update(true, confirmed, |_| panic!()), None);
        assert_eq!(state.update(false, confirmed, |low| !low), None);
        assert!(!state.reduced());
    }

    #[test]
    fn idle_page_restores_once_and_does_not_poll() {
        let mut state = Standby::default();
        let t = Instant::now();
        let due = state.update(true, t, |_| panic!()).unwrap();
        assert_eq!(state.update(true, due, |low| low), None);
        assert!(state.reduced());
        assert_eq!(state.update(true, due, |_| panic!()), None);
        assert_eq!(state.update(false, due, |low| !low), None);
        assert!(!state.reduced());
        assert_eq!(state.update(false, due, |_| panic!()), None);
    }

    #[test]
    fn unavailable_memory_api_does_not_schedule_busy_retries() {
        let mut state = Standby::default();
        let t = Instant::now();
        let due = state.update(true, t, |_| panic!()).unwrap();
        assert_eq!(state.update(true, due, |_| false), None);
        assert!(!state.reduced());
        assert_eq!(state.update(true, due, |_| panic!()), None);
        let mut state = Standby::Low;
        assert_eq!(state.update(false, due, |_| false), None);
        assert!(state.reduced());
        assert_eq!(state.update(false, due, |_| panic!()), None);
    }
}
