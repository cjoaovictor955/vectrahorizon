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
pub(super) fn recent_switch(elapsed: Duration, hidden: Duration) -> bool {
    elapsed.checked_sub(hidden).is_some_and(|age| age < DELAY)
}

// VectraFlux observes only the initial burst. Two readings suffice on small
// pages. A large renderer gets a bounded window to cool down, never a poller.
pub(super) struct Recovery {
    due: Instant,
    end: Instant,
    pid: u32,
    peak: u64,
    previous: Option<(Instant, u64)>,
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
        self.pid = pid;
        let last = self.previous.replace((now, cpu));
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
            && last.is_some_and(|(t, old)| {
                cpu.checked_sub(old)
                    .is_some_and(|ms| u128::from(ms) * 15 < now.duration_since(t).as_millis())
            })
        {
            self.reducing = true;
            2
        } else {
            1
        };
        self.due = (now + Duration::from_secs(wait)).min(self.end);
        Some(self.due)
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
    pub(super) fn standby_deadline(&mut self, settled: bool) -> Option<Instant> {
        // Only the selected page owns this timer, even with queued links.
        let tab = self.tabs.get(self.active)?;
        tab.view.as_ref()?;
        // A game in an inactive window stays awake but can shed caches like
        // other pages. Focus cancels the grace period or restores NORMAL.
        if self.external_play() {
            return None;
        }
        let allowed = matches!(self.mode, Mode::Economy)
            && tab.pane.is_none()
            && self.focused_since.is_none()
            && !tab.private
            && !tab.loading
            && !tab.page.navigation.busy()
            && !tab.downloading
            && !tab.protected
            && tab.mix != crate::audio::Mix::Solo
            && !tab.interrupted
            && !tab.audio
            && tab.sleep == Sleep::Awake
            && tab.page.has_document();
        // Only count once, when arming a new grace period. A timer already
        // in flight must never slide with page events or background releases.
        // A burst is a short-lived signal, derived from the existing suspend
        // replies. Only the remaining awake, visible page changes its target.
        let delay = if settled
            && allowed
            && self.unfocused_since.is_some()
            && self.minimized.is_none()
            && self.panel == crate::Panel::Page
            && tab.visible
            && !tab.pinned
            && !tab.game
            && !tab.awaiting_rules
            && !tab.awaiting_profile
        {
            QUIET_AFTER_SUSPEND
        } else if allowed
            && matches!(tab.standby, Standby::Normal)
            && self.tabs.len() > crate::cold::SETTLED
            && self
                .tabs
                .iter()
                .filter(|t| !t.private && t.sleep.asleep() && t.can_sleep(false))
                .nth(crate::cold::SETTLED - 1)
                .is_some()
        {
            SETTLED_DELAY
        } else {
            DELAY
        };
        let observe = matches!(self.mode, Mode::Economy)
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
    fn early_resume_stops_at_the_ordinary_standby_deadline() {
        let hidden = Duration::from_secs(64);
        assert!(!recent_switch(Duration::ZERO, hidden));
        assert!(recent_switch(
            hidden + DELAY - Duration::from_millis(1),
            hidden
        ));
        assert!(!recent_switch(hidden + DELAY, hidden));
        assert!(!recent_switch(hidden + DELAY * 8, hidden));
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
