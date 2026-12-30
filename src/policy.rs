//! Monotonic time from application start. Keep subsecond precision for quick
//! tab switches and short sleep deadlines. No site identifiers.
use std::{cell::Cell, time::Duration};

// A scheduling hint only. Never retain a URL, state, code or client identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Authorization {
    Request,
    Return,
}

impl Authorization {
    pub fn detect(url: &url::Url) -> Option<Self> {
        fn secure(url: &url::Url) -> bool {
            url.scheme() == "https"
                || matches!(url.host(), Some(url::Host::Ipv4(ip)) if ip.is_loopback())
                || matches!(url.host(), Some(url::Host::Ipv6(ip)) if ip.is_loopback())
        }
        let query = url.query()?;
        if query.len() > 16_384 || !query.contains("state") || !secure(url) {
            return None;
        }
        let (mut client, mut code, mut redirect, mut state, mut result) =
            (false, false, false, false, false);
        for (key, value) in url.query_pairs() {
            if value.is_empty() {
                continue;
            }
            match key.as_ref() {
                "client_id" => client = true,
                "response_type" => code = value == "code",
                "redirect_uri" => {
                    redirect = crate::address::web_url(&value).is_ok_and(|uri| secure(&uri));
                }
                "state" => state = true,
                "code" | "error" => result = true,
                _ => {}
            }
        }
        if state && result {
            Some(Self::Return)
        } else if state && client && code && redirect {
            Some(Self::Request)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Confirmation {
    #[default]
    Ready,
    Waiting(Duration),
    Spent,
}

impl Confirmation {
    pub fn begin(&mut self, now: Duration, selected: bool) -> bool {
        if selected && matches!(self, Self::Ready) {
            *self = Self::Waiting(now + Duration::from_secs(120));
            return true;
        }
        false
    }

    pub fn foreground(&mut self) {
        if matches!(self, Self::Spent) {
            *self = Self::Ready;
        }
    }

    pub fn waiting(&self) -> bool {
        matches!(self, Self::Waiting(_))
    }

    pub fn finish(&mut self) {
        if self.waiting() {
            *self = Self::Spent;
        }
    }

    // Only a foreground visit can rearm a spent interval. Redirects and
    // repeated requests must never slide the deadline in the background.
    pub fn deadline(&mut self, now: Duration) -> Option<Duration> {
        if let Self::Waiting(end) = *self {
            if now < end {
                return Some(end);
            }
            self.finish();
        }
        None
    }
}

#[derive(Clone, Copy)]
pub enum WindowState {
    Active,
    Inactive,
    Minimized(u64),
}

#[derive(Clone, Copy, Default)]
pub enum Mode {
    #[default]
    Economy,
    Adaptive,
    Fast,
}

// The previous two round trips in each direction, rounded up to seconds.
// Tab ids are local to this window. A different pair discards the sample.
#[derive(Default)]
pub struct Alternation {
    pair: Option<[u64; 2]>,
    hidden: [u8; 2],
    shown: [u8; 2],
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ReturnTime {
    #[default]
    Unknown,
    Quick,
    Regular(u8),
}

impl Alternation {
    pub fn switch(&mut self, from: u64, to: u64, away: Duration) {
        let seconds = away
            .as_secs()
            .saturating_add(u64::from(away.subsec_nanos() != 0));
        if self.pair == Some([to, from])
            && let Ok(short @ 0..=11) = u8::try_from(seconds)
        {
            let samples = [self.hidden[1], short.max(1)];
            self.hidden = self.shown;
            self.shown = samples;
        } else {
            self.hidden = [0; 2];
            self.shown = [0; 2];
        }
        self.pair = Some([from, to]);
    }

    pub fn forget(&mut self, id: u64) {
        if self.pair.is_some_and(|p| p.contains(&id)) {
            *self = Self::default();
        }
    }

    pub fn expected(&self, id: u64, rank: usize, pages: usize) -> ReturnTime {
        if rank != 0 || self.pair.is_none_or(|p| p[0] != id) {
            return ReturnTime::Unknown;
        }
        match self.hidden {
            [1..=4, 1..=4] => ReturnTime::Quick,
            [a @ 8..=11, b @ 8..=11] if pages < 6 && a.abs_diff(b) <= 1 => {
                ReturnTime::Regular(a.max(b))
            }
            _ => ReturnTime::Unknown,
        }
    }
}

pub struct Candidate {
    pub index: usize,
    pub score: f64,
    pub hidden_at: Duration,
    pub private: bool,
}

impl Candidate {
    fn priority(&self, other: &Self) -> std::cmp::Ordering {
        self.score
            .total_cmp(&other.score)
            .then_with(|| self.hidden_at.cmp(&other.hidden_at))
            .then_with(|| self.index.cmp(&other.index))
    }
}

pub struct Usage {
    weight: f64,
    updated: u64,
    // Events within one second share the same decay factor. Always decay
    // from the last interaction, never from the previous rounded score.
    last_score: Cell<(u64, f64)>,
}
impl Usage {
    pub fn new(now: u64) -> Self {
        Self::with_weight(now, 1.)
    }
    fn with_weight(now: u64, weight: f64) -> Self {
        Self {
            weight,
            updated: now,
            last_score: Cell::new((now, weight)),
        }
    }
    pub fn score(&self, now: u64) -> f64 {
        let (at, score) = self.last_score.get();
        if at == now {
            return score;
        }
        let score = self.weight * (-(now.saturating_sub(self.updated) as f64) / 900.).exp2();
        self.last_score.set((now, score));
        score
    }
    pub fn visit(&mut self, now: u64) {
        *self = Self::with_weight(now, self.score(now).min(15.) + 1.);
    }
    pub fn record(&mut self, now: u64, active_secs: u64) {
        *self = Self::with_weight(now, self.score(now) + (active_secs.min(180) as f64 / 60.));
    }

    // Use the weight as of the last interaction. An idle timer should not
    // keep moving as the ranking score decays in the background.
    pub fn brief(&self) -> bool {
        self.weight < 1.3
    }
}

pub fn eligible(selected: bool, protected: bool, audio: bool) -> bool {
    !selected && !protected && !audio
}

// VectraFlux 3.0. Count distinct background documents in the existing
// scheduler pass. A new tab, a late navigation or a single busy renderer
// cannot produce the signal on its own. Retain no history or site keys.
#[derive(Default)]
pub struct Burst {
    recent: usize,
    confirmed: usize,
}

impl Burst {
    const WINDOW: Duration = Duration::from_secs(3);

    pub fn observe(
        &mut self,
        elapsed: Duration,
        hidden: Duration,
        sleeping: bool,
        brief_visit: impl FnOnce() -> bool,
    ) {
        // Once active, only a confirmed suspension can still change the cap
        // or settle the window. Awake candidates get their own budget below.
        if elapsed.saturating_sub(hidden) <= Self::WINDOW
            && (sleeping || !self.active())
            && brief_visit()
        {
            self.recent += 1;
            self.confirmed += usize::from(sleeping);
        }
    }

    pub fn active(&self) -> bool {
        self.recent >= 3
    }

    // Only an actual suspension of every other controller can qualify.
    // A pending, refused or protected page keeps the regular grace period.
    pub fn settled(&self, controllers: usize) -> bool {
        self.confirmed >= 3 && self.confirmed + 1 == controllers
    }

    // VectraFlux: use the acknowledgements of the other background views
    // as a barrier. A pending/refused/protected peer must not open it.
    pub fn last_hidden(&self, controllers: usize, away: bool) -> bool {
        away && self.active() && self.confirmed >= 2 && self.confirmed + 2 == controllers
    }

    // With every other hidden document confirmed and the active one ready,
    // the last short visit needs only the handoff window, not a second wait.
    pub fn tail_delay(&self, controllers: usize, away: bool) -> Option<Duration> {
        self.last_hidden(controllers, away)
            .then_some(Duration::from_millis(100))
    }

    // One more candidate can follow a confirmed suspension, but leave
    // the user's first return choice alone until this one also confirms.
    pub fn last_pair(&self, controllers: usize, candidates: usize, away: bool) -> bool {
        away && self.active()
            && self.confirmed > 0
            && candidates == 2
            && self.confirmed + 3 == controllers
    }

    pub fn cap(&self, budget: Duration, rank: usize, away: bool) -> Duration {
        if !self.active() {
            return budget;
        }
        // Protect an immediate return to the highest ranked document.
        // Without focus, freeze its JS later than its siblings, keeping
        // the entire document. Never delay memory pressure or game mode.
        let millis = match (rank, away) {
            (0, false) => return budget,
            (0, true) if self.confirmed >= 2 => 750,
            (0, true) => 1500,
            (_, false) => 1000,
            (_, true) => 500,
        };
        budget.min(Duration::from_millis(millis))
    }
}

const MAX_WARM_SLOTS: usize = 4;

fn warm_slots(state: WindowState) -> usize {
    match state {
        WindowState::Minimized(900..) => 0,
        WindowState::Minimized(300..) => 2,
        WindowState::Minimized(60..) => 3,
        WindowState::Inactive => 2,
        _ => MAX_WARM_SLOTS,
    }
}

// Only the warm prefix of each pool needs a strict order. On short lists
// a single sort costs less than partitioning and selecting two prefixes.
fn order_warm_slots(candidates: &mut [Candidate], limit: usize) {
    const SMALL: usize = 32;
    let descending = |a: &Candidate, b: &Candidate| b.priority(a);
    if candidates.len() <= SMALL {
        candidates.sort_unstable_by(descending);
        return;
    }
    let mut end = candidates.len();
    let mut i = 0;
    while i < end {
        if candidates[i].private {
            end -= 1;
            candidates.swap(i, end);
        } else {
            i += 1;
        }
    }
    let (common, private) = candidates.split_at_mut(end);
    for pool in [common, private] {
        let prefix = if pool.len() > SMALL {
            pool.select_nth_unstable_by(limit, descending).0
        } else {
            pool
        };
        prefix.sort_unstable_by(descending);
    }
}

pub fn delay(state: WindowState, rank: usize, pressure: bool) -> u64 {
    if pressure {
        return 0;
    }
    let warm = rank < warm_slots(state);
    match (state, warm) {
        (WindowState::Minimized(15..), false) => 0,
        (WindowState::Active, true) => 1800,
        (WindowState::Active, false) => 300,
        (_, true) => 900,
        (_, false) => 90,
    }
}

impl Mode {
    pub fn sleep_at(
        self,
        idle_since: Duration,
        budget: Duration,
        expected: ReturnTime,
        unfocused_since: Option<u64>,
    ) -> Duration {
        if !matches!(self, Self::Economy) {
            return idle_since + budget;
        }
        // Only a visit to this page can restart the clock. Allow time for
        // graphics cleanup (observed around 5–6 s) even for a fast pair.
        let limit = match expected {
            ReturnTime::Quick => 6,
            ReturnTime::Regular(seconds) if unfocused_since.is_none() => u64::from(seconds) + 1,
            _ => 8,
        };
        let budget = budget.min(Duration::from_secs(limit));
        let due = idle_since + budget;
        if let Some(away) = unfocused_since
            && budget > Duration::from_secs(7)
        {
            // Losing focus must never postpone an already imminent suspension.
            let inactive = idle_since.max(Duration::from_secs(away));
            due.min(inactive + Duration::from_secs(7))
        } else {
            due
        }
    }

    pub fn sleep_budget(
        self,
        state: WindowState,
        rank: usize,
        pressure: bool,
        pages: usize,
        usage: &Usage,
    ) -> Duration {
        let normal = Duration::from_secs(self.suspend_after(state, rank, pressure, pages));
        if !matches!(self, Self::Economy) {
            return normal;
        }
        // A quick visit is not evidence to keep the last background renderer
        // running for ten minutes. TrySuspend keeps its JS heap and form state.
        let limit = match (usage.brief(), rank, pages) {
            // VectraPulso: after a burst, the reserved renderer may still
            // draw via a worker. Freeze its document, keeping the controller.
            (true, 0, 6..) if !matches!(state, WindowState::Active) => Duration::from_secs(2),
            (true, 0, 6..) => Duration::from_secs(6),
            (true, 0, _) => Duration::from_secs(15),
            // Use the midpoint of the old one-second window. Avoid
            // near-zero deadlines and long tails during a burst.
            (true, _, 6..) => Duration::from_millis(500),
            // A small group can still have several busy workers. Once the
            // window loses focus, keep the top return candidate warm and
            // suspend the other brief visits without discarding their state.
            (true, _, 3..) if !matches!(state, WindowState::Active) => Duration::from_secs(1),
            (true, _, _) => Duration::from_secs(3),
            (false, 0, _) => Duration::from_secs(90),
            (false, _, _) => Duration::from_secs(15),
        };
        normal.min(limit)
    }

    fn rank_limit(self) -> usize {
        match self {
            Self::Economy => 1,
            Self::Adaptive => MAX_WARM_SLOTS,
            Self::Fast => 2 * MAX_WARM_SLOTS,
        }
    }

    // The tail of each pool shares a rank. Only Economy distinguishes brief
    // visits there. Keep the cache local to this pass, before applying each
    // document's return pattern, burst eligibility and idle timestamp.
    pub fn budgets(
        self,
        state: WindowState,
        pressure: bool,
        pages: [usize; 2],
    ) -> impl FnMut(bool, usize, &Usage) -> Duration {
        let limit = self.rank_limit();
        let mut tail = [[None; 2]; 2];
        move |private, rank, usage| {
            let pool = usize::from(private);
            let calculate = || self.sleep_budget(state, rank, pressure, pages[pool], usage);
            if rank < limit {
                return calculate();
            }
            let brief = matches!(self, Self::Economy) && usage.brief();
            *tail[pool][usize::from(brief)].get_or_insert_with(calculate)
        }
    }

    // Return a budget rank per tab. All tabs beyond the last possible warm
    // slot share one rank, independent of their iteration order.
    pub fn ranked(self, candidates: &mut [Candidate]) -> impl Iterator<Item = (usize, usize)> {
        let limit = self.rank_limit();
        let economy = matches!(self, Self::Economy);
        let mut best: [Option<&Candidate>; 2] = [None; 2];
        if economy {
            for tab in candidates.iter() {
                let winner = &mut best[usize::from(tab.private)];
                if winner.is_none_or(|prev| tab.priority(prev).is_gt()) {
                    *winner = Some(tab);
                }
            }
        } else {
            order_warm_slots(candidates, limit);
        }
        let mut ranks = [0; 2];
        candidates.iter().map(move |tab| {
            let pool = usize::from(tab.private);
            let rank = if economy {
                usize::from(best[pool].is_none_or(|winner| winner.index != tab.index))
            } else {
                let rank = ranks[pool];
                ranks[pool] += 1;
                rank.min(limit)
            };
            (tab.index, rank)
        })
    }

    pub fn suspend_after(
        self,
        state: WindowState,
        rank: usize,
        pressure: bool,
        pages: usize,
    ) -> u64 {
        // React to a burst of real pages. Never discard a live renderer or
        // extend the existing deadline under pressure or minimization.
        let cap = match (self, state) {
            (Self::Economy, _) if pages >= 3 && rank >= 1 => 3,
            (Self::Economy, WindowState::Inactive | WindowState::Minimized(_)) => 15,
            (Self::Adaptive, WindowState::Active) if pages >= 6 && rank >= 3 => 8,
            (Self::Adaptive, WindowState::Inactive | WindowState::Minimized(_))
                if pages >= 6 && rank >= 2 =>
            {
                5
            }
            _ => u64::MAX,
        };
        self.timeout(state, rank, pressure).min(cap)
    }

    pub fn timeout(self, state: WindowState, rank: usize, pressure: bool) -> u64 {
        let rank = match self {
            Self::Economy => {
                if rank == 0 {
                    0
                } else {
                    4
                }
            }
            Self::Adaptive => rank,
            Self::Fast => rank / 2,
        };
        let secs = delay(state, rank, pressure);
        match self {
            Self::Economy => secs / 3,
            Self::Adaptive => secs,
            Self::Fast => secs * 2,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const NORMAL: WindowState = WindowState::Active;

    #[test]
    fn confirmation_requires_an_authorization_request_and_preserves_redirects() {
        let page = crate::shields::Page::default();
        let request = "https://id.example/authorize?client_id=app&response_type=code&state=x&redirect_uri=https%3A%2F%2Fapp.example%2Fcallback";
        assert!(page.start(request.into(), false));
        assert!(page.start("https://id.example/challenge".into(), false));
        assert_eq!(page.authorization.take(), Some(Authorization::Request));
        assert!(page.start(request.into(), false));
        assert!(page.start("https://app.example/callback?code=x&state=y".into(), false));
        assert_eq!(page.authorization.take(), Some(Authorization::Return));
        assert!(page.start(
            "https://app.example/callback?error=denied&state=x".into(),
            false
        ));
        assert_eq!(page.authorization.take(), Some(Authorization::Return));
        for other in [
            "https://id.example/login".to_string(),
            request.replace("client_id=app", "client_id="),
            request.replace("response_type=code", "response_type=other"),
            request.replace("state=x", "other=x"),
            request.replace("https%3A", "http%3A"),
            request.replace("https://", "http://"),
            request.replace('?', "#"),
        ] {
            assert_eq!(
                Authorization::detect(&crate::address::web_url(&other).unwrap()),
                None
            );
        }
        let local = request
            .replace("https://id.example", "http://127.0.0.1:3000")
            .replace("https%3A%2F%2Fapp.example", "http%3A%2F%2F127.0.0.1:3000");
        assert_eq!(
            Authorization::detect(&crate::address::web_url(&local).unwrap()),
            Some(Authorization::Request)
        );
        assert!(!page.start(local, true));
        assert!(page.authorization.take().is_none());
    }

    #[test]
    fn confirmation_expires_even_with_repeated_requests_in_background() {
        let mut wait = Confirmation::default();
        let at = Duration::from_secs(19);
        assert!(!wait.begin(at, false));
        assert!(wait.begin(at, true));
        let end = at + Duration::from_secs(120);
        assert!(!wait.begin(end - Duration::from_secs(1), true));
        assert_eq!(wait.deadline(at), Some(end));
        assert_eq!(wait.deadline(end), None);
        assert!(!wait.waiting());
        assert!(!wait.begin(end, false));
        wait.foreground();
        assert!(wait.begin(end, true));
        wait.finish();
        assert_eq!(wait.deadline(end), None);
        assert!(!wait.begin(end, true));
    }

    #[test]
    fn last_hidden_needs_all_peers_confirmed_and_no_focus() {
        let mut burst = Burst::default();
        let ms = Duration::from_millis;
        for sleeping in [true, false, false] {
            burst.observe(ms(500), ms(100), sleeping, || true);
        }
        assert!(!burst.last_hidden(4, true));
        assert!(burst.last_pair(4, 2, true));
        assert!(!burst.last_pair(4, 2, false));
        assert!(!burst.last_pair(4, 1, true));
        assert!(!burst.last_pair(5, 2, true));
        assert!(!burst.last_pair(4, 3, true));
        let mut confirmed = Burst::default();
        for sleeping in [true, true, false] {
            confirmed.observe(ms(500), ms(100), sleeping, || true);
        }
        assert!(confirmed.last_hidden(4, true));
        assert!(!confirmed.last_hidden(4, false));
        assert!(!confirmed.last_hidden(5, true));
        assert!(!confirmed.last_hidden(3, true));
        assert!(!confirmed.settled(4));
    }

    #[test]
    fn final_handoff_requires_the_entire_group_to_confirm() {
        let ms = Duration::from_millis;
        let mut burst = Burst::default();
        burst.observe(ms(600), ms(200), false, || true);
        burst.observe(ms(600), ms(300), true, || true);
        assert!(!burst.last_hidden(4, true));
        burst.observe(ms(600), ms(400), true, || true);
        assert!(burst.last_hidden(4, true));
        assert_eq!(burst.tail_delay(4, true), Some(ms(100)));
        assert_eq!(burst.tail_delay(4, false), None);
        assert_eq!(burst.tail_delay(5, true), None);
    }

    #[test]
    fn burst_checks_documents_only_in_the_recent_window() {
        let ms = Duration::from_millis;
        let mut burst = Burst::default();
        let mut checks = 0;
        for hidden in [0, 999, 1000, 2000, 3000, 4000] {
            burst.observe(ms(4000), ms(hidden), true, || {
                checks += 1;
                hidden != 2000
            });
        }
        assert_eq!(checks, 4);
        assert!(burst.settled(4));
        assert_eq!(burst.cap(ms(7000), 0, true), ms(750));
    }

    #[test]
    fn active_burst_skips_extra_visits_but_still_counts_confirmations() {
        let ms = Duration::from_millis;
        let mut burst = Burst::default();
        let mut visits = 0;
        for sleeping in [false, false, false, false, true, true, true] {
            burst.observe(ms(4000), ms(1000), sleeping, || {
                visits += 1;
                true
            });
        }
        assert_eq!(visits, 6);
        assert_eq!(burst.cap(ms(7000), 0, true), ms(750));
        assert!(!burst.settled(8));
    }

    #[test]
    fn burst_requires_three_recent_documents_and_preserves_earlier_deadlines() {
        let ms = Duration::from_millis;
        let mut burst = Burst::default();
        for hidden in [999, 1000, 3800] {
            burst.observe(ms(4000), ms(hidden), false, || true);
        }
        assert!(!burst.active());
        assert_eq!(burst.cap(ms(7000), 0, true), ms(7000));
        assert_eq!(burst.cap(ms(3000), 1, false), ms(3000));
        burst.observe(ms(4000), ms(3900), false, || true);
        assert!(burst.active());
        assert_eq!(burst.cap(ms(7000), 0, true), ms(1500));
        assert_eq!(burst.cap(ms(7000), 0, false), ms(7000));
        assert_eq!(burst.cap(ms(3000), 1, false), ms(1000));
        assert_eq!(burst.cap(ms(1000), 1, true), ms(500));
        assert_eq!(burst.cap(ms(500), 2, false), ms(500));
        assert_eq!(burst.cap(ms(0), 0, true), ms(0));
    }
    #[test]
    fn settled_requires_recent_confirmations_for_all_other_controllers() {
        let mut burst = Burst::default();
        let ms = Duration::from_millis;
        for hidden in [999, 1000, 2800] {
            burst.observe(ms(4000), ms(hidden), true, || true);
        }
        burst.observe(ms(4000), ms(3900), false, || true);
        assert_eq!(burst.cap(ms(7000), 0, true), ms(750));
        assert!(!burst.settled(4));
        assert!(!burst.settled(3));
        let mut confirmed = Burst::default();
        for hidden in [1000, 2800, 3900] {
            confirmed.observe(ms(4000), ms(hidden), true, || true);
        }
        assert!(confirmed.settled(4));
        assert!(!confirmed.settled(5));
        assert_eq!(confirmed.cap(ms(7000), 0, true), ms(750));
        assert_eq!(confirmed.cap(ms(7000), 0, false), ms(7000));
        assert_eq!(confirmed.cap(ms(400), 0, true), ms(400));
    }
    #[test]
    fn eco_preserves_winners_and_ties_across_independent_pools() {
        let mut tabs = [
            (3., 0, false),
            (1., 5, true),
            (2., 8, false),
            (1., 6, true),
            (1., 6, true),
            (1., 3, false),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, (score, hidden_at, private))| Candidate {
            index,
            score,
            hidden_at: Duration::from_secs(hidden_at),
            private,
        })
        .collect::<Vec<_>>();
        for mode in [Mode::Economy, Mode::Adaptive, Mode::Fast] {
            let mut ranked = mode.ranked(&mut tabs).collect::<Vec<_>>();
            ranked.sort_unstable();
            let last = if matches!(mode, Mode::Economy) { 1 } else { 2 };
            assert_eq!(
                ranked,
                [(0, 0), (1, last), (2, 1), (3, 1), (4, 0), (5, last)]
            );
        }
    }

    #[test]
    fn rapid_switches_prefer_the_last_hidden_tab_over_a_higher_index() {
        let mut tabs = [(0, 780), (1, 160)].map(|(index, millis)| Candidate {
            index,
            score: 1.,
            hidden_at: Duration::from_millis(millis),
            private: false,
        });
        for mode in [Mode::Economy, Mode::Adaptive, Mode::Fast] {
            assert_eq!(
                mode.ranked(&mut tabs).find(|&(_, rank)| rank == 0),
                Some((0, 0))
            );
        }
    }

    #[test]
    fn repeated_scores_follow_the_last_interaction_even_in_the_same_second() {
        let mut tab = Usage::new(0);
        assert_eq!(tab.score(900), 0.5);
        assert_eq!(tab.score(900), 0.5);
        tab.record(900, 60);
        assert_eq!(tab.score(900), 1.5);
        tab.visit(900);
        assert_eq!(tab.score(900), 2.5);
        assert_eq!(tab.score(1800), 1.25);
        assert_eq!(tab.score(2700), 0.625);
    }

    #[test]
    fn bounded_ranks_match_full_priority_order_for_each_sleep_budget() {
        for len in [0, 1, 9, 32, 33, 65, 127, 128] {
            for private_every in [1, 2, 7, 129] {
                let mut tabs: Vec<_> = (0..len)
                    .map(|index| Candidate {
                        index,
                        private: (index + 1) % private_every == 0,
                        score: ((index * 13) % 7) as f64,
                        hidden_at: Duration::from_millis((index % 5) as u64),
                    })
                    .collect();
                for (mode, limit) in [(Mode::Economy, 1), (Mode::Adaptive, 4), (Mode::Fast, 8)] {
                    let mut expected = vec![0; len];
                    for tab in &tabs {
                        let ahead = tabs
                            .iter()
                            .filter(|other| {
                                other.private == tab.private && other.priority(tab).is_gt()
                            })
                            .count();
                        expected[tab.index] = ahead.min(limit);
                        for state in [NORMAL, WindowState::Inactive, WindowState::Minimized(60)] {
                            assert_eq!(
                                mode.suspend_after(state, ahead, false, len),
                                mode.suspend_after(state, expected[tab.index], false, len)
                            );
                        }
                    }
                    let mut actual = vec![usize::MAX; len];
                    for (index, rank) in mode.ranked(&mut tabs) {
                        actual[index] = rank;
                    }
                    assert_eq!(
                        actual, expected,
                        "len={len}, private_every={private_every}, limit={limit}"
                    );
                }
            }
        }
    }

    #[test]
    fn shared_budgets_match_individual_deadlines_in_both_pools() {
        let brief = Usage::new(0);
        let mut engaged = Usage::new(0);
        engaged.visit(1);
        for mode in [Mode::Economy, Mode::Adaptive, Mode::Fast] {
            for state in [
                NORMAL,
                WindowState::Inactive,
                WindowState::Minimized(14),
                WindowState::Minimized(15),
                WindowState::Minimized(60),
                WindowState::Minimized(300),
                WindowState::Minimized(900),
            ] {
                for pages in [[2, 3], [5, 6], [128, 1]] {
                    for pressure in [false, true] {
                        let mut budget = mode.budgets(state, pressure, pages);
                        for rank in (0..=10).rev().chain(0..=10) {
                            for private in [true, false] {
                                for usage in [&brief, &engaged] {
                                    let count = pages[usize::from(private)];
                                    assert_eq!(
                                        budget(private, rank, usage),
                                        mode.sleep_budget(state, rank, pressure, count, usage)
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn factory_mode_keeps_one_favorite_while_focused() {
        let mode = Mode::default();
        assert!(matches!(mode, Mode::Economy));
        assert_eq!(mode.suspend_after(NORMAL, 0, false, 10), 600);
        assert_eq!(mode.suspend_after(NORMAL, 1, false, 10), 3);
    }

    #[test]
    fn background_burst_suspends_the_brief_reserve_without_penalizing_returns() {
        let mut t = Usage::new(0);
        let wait = |mode: Mode, state, pressure, count, usage: &Usage| {
            mode.sleep_budget(state, 0, pressure, count, usage)
        };
        let s = Duration::from_secs;
        let away = WindowState::Inactive;
        assert_eq!(wait(Mode::Economy, away, false, 6, &t), s(2));
        assert_eq!(
            wait(Mode::Economy, WindowState::Minimized(0), false, 10, &t),
            s(2)
        );
        assert_eq!(wait(Mode::Economy, NORMAL, false, 6, &t), s(6));
        assert_eq!(wait(Mode::Economy, away, true, 10, &t), s(0));
        assert_eq!(wait(Mode::Economy, away, false, 5, &t), s(15));
        assert_eq!(wait(Mode::Adaptive, away, false, 10, &t), s(900));
        t.visit(1);
        assert_eq!(wait(Mode::Economy, away, false, 10, &t), s(15));
    }

    #[test]
    fn inactive_small_group_only_accelerates_brief_non_reserved_tabs() {
        let s = Duration::from_secs;
        let mut tab = Usage::new(0);
        for state in [WindowState::Inactive, WindowState::Minimized(1)] {
            for pages in 3..=5 {
                let mode = Mode::Economy;
                assert_eq!(mode.sleep_budget(state, 1, false, pages, &tab), s(1));
                assert_eq!(mode.sleep_budget(state, 0, false, pages, &tab), s(15));
                assert_eq!(mode.sleep_budget(state, 1, true, pages, &tab), s(0));
                assert_eq!(mode.sleep_budget(NORMAL, 1, false, pages, &tab), s(3));
            }
        }
        tab.visit(1);
        assert_eq!(
            Mode::Economy.sleep_budget(WindowState::Inactive, 1, false, 4, &tab),
            s(3)
        );
    }

    #[test]
    fn quick_visits_release_cpu_before_repeated_visits_only_in_economy() {
        let s = Duration::from_secs;
        let mut tab = Usage::new(10);
        let wait = |mode: Mode, usage: &Usage, rank, pages| {
            mode.sleep_budget(NORMAL, rank, false, pages, usage)
        };
        assert_eq!(wait(Mode::Economy, &tab, 0, 2), s(15));
        assert_eq!(wait(Mode::Economy, &tab, 0, 10), s(6));
        let half = Duration::from_millis(500);
        assert_eq!(wait(Mode::Economy, &tab, 1, 10), half);
        assert_eq!(wait(Mode::Economy, &tab, 1, 5), s(3));
        assert_eq!(wait(Mode::Economy, &tab, 1, 6), half);
        assert_eq!(Mode::Economy.sleep_budget(NORMAL, 1, true, 6, &tab), s(0));
        let hidden = Duration::from_millis(10_980);
        assert_eq!(
            Mode::Economy.sleep_at(hidden, half, ReturnTime::Unknown, None),
            hidden + half
        );
        assert_eq!(wait(Mode::Adaptive, &tab, 0, 2), s(1800));
        assert_eq!(wait(Mode::Fast, &tab, 0, 2), s(3600));
        tab.visit(50);
        assert!(!tab.brief());
        assert_eq!(wait(Mode::Economy, &tab, 0, 10), s(90));
        assert_eq!(
            Mode::Economy.sleep_budget(WindowState::Inactive, 0, false, 2, &tab),
            s(15)
        );
        assert_eq!(Mode::Economy.sleep_budget(NORMAL, 0, true, 10, &tab), s(0));
        let mut engaged = Usage::new(0);
        engaged.record(30, 30);
        assert_eq!(wait(Mode::Economy, &engaged, 0, 2), s(90));
    }

    #[test]
    fn switching_other_pages_does_not_restart_a_favorites_deadline() {
        let s = Duration::from_secs;
        let mut tabs = Alternation::default();
        tabs.switch(1, 2, s(1));
        for (a, b) in [(2, 3), (3, 2), (2, 3), (3, 2), (2, 3), (3, 2)] {
            tabs.switch(a, b, s(2));
            let due = Mode::Economy.sleep_at(s(10), s(90), tabs.expected(1, 0, 3), None);
            assert_eq!(due, s(18));
        }
        assert_eq!(tabs.expected(2, 0, 3), ReturnTime::Unknown);
        assert_eq!(tabs.expected(3, 0, 3), ReturnTime::Quick);
    }

    #[test]
    fn losing_focus_or_leaving_the_pair_keeps_an_earlier_deadline() {
        let s = Duration::from_secs;
        let mut pair = Alternation::default();
        for _ in 0..3 {
            pair.switch(1, 2, s(1));
            pair.switch(2, 1, s(1));
        }
        let mut tab = crate::Tab::new(2, 10, false);
        let expected = tab.idle_pattern(&pair, 0, 3);
        assert_eq!(expected, ReturnTime::Quick);
        assert_eq!(
            Mode::Economy.sleep_at(tab.idle_since(), s(90), expected, None),
            s(16)
        );
        pair = Alternation::default();
        let expected = tab.idle_pattern(&pair, 0, 3);
        assert_eq!(
            Mode::Economy.sleep_at(tab.idle_since(), s(90), expected, Some(15)),
            s(16)
        );
        pair.switch(1, 3, s(1));
        assert_eq!(tab.idle_pattern(&pair, 0, 3), ReturnTime::Quick);
        tab.begin_idle(s(21));
        assert_eq!(tab.idle_pattern(&pair, 0, 3), ReturnTime::Unknown);
    }

    #[test]
    fn return_times_need_two_round_trips_and_are_directional() {
        let s = Duration::from_secs;
        let mut pair = Alternation::default();
        pair.switch(8, 9, s(0));
        pair.switch(9, 8, Duration::from_millis(9_350));
        pair.switch(8, 9, Duration::from_millis(450));
        assert_eq!(pair.expected(8, 0, 2), ReturnTime::Unknown);
        pair.switch(9, 8, s(9));
        assert_eq!(pair.expected(9, 0, 2), ReturnTime::Unknown);
        pair.switch(8, 9, s(1));
        assert_eq!(pair.expected(8, 0, 2), ReturnTime::Regular(10));
        let mut tab = crate::Tab::new(8, 10, false);
        assert_eq!(tab.idle_pattern(&pair, 0, 2), ReturnTime::Regular(10));
        assert_eq!(
            tab.idle_pattern(&Alternation::default(), 0, 2),
            ReturnTime::Unknown
        );
        assert_eq!(pair.expected(8, 1, 2), ReturnTime::Unknown);
        assert_eq!(pair.expected(8, 0, 6), ReturnTime::Unknown);
        assert_eq!(pair.expected(9, 0, 2), ReturnTime::Unknown);
        pair.switch(9, 8, s(1));
        assert_eq!(pair.expected(9, 0, 2), ReturnTime::Quick);
        pair.switch(8, 9, s(2));
        assert_eq!(pair.expected(8, 0, 2), ReturnTime::Unknown);
    }

    #[test]
    fn stale_or_discontinuous_switches_lose_both_directions() {
        let s = Duration::from_secs;
        let mut tabs = Alternation::default();
        for _ in 0..3 {
            tabs.switch(3, 4, s(1));
            tabs.switch(4, 3, s(1));
        }
        tabs.forget(5);
        assert_eq!(tabs.expected(4, 0, 2), ReturnTime::Quick);
        tabs.switch(3, 4, s(11) + Duration::from_nanos(1));
        assert_eq!(tabs.expected(3, 0, 2), ReturnTime::Unknown);
        tabs.switch(4, 3, s(1));
        assert_eq!(tabs.expected(4, 0, 2), ReturnTime::Unknown);
        for _ in 0..2 {
            tabs.switch(3, 4, s(1));
            tabs.switch(4, 3, s(1));
        }
        assert_eq!(tabs.expected(4, 0, 2), ReturnTime::Quick);
        tabs.forget(3);
        assert_eq!(tabs.expected(4, 0, 2), ReturnTime::Unknown);
        tabs.switch(3, 4, s(1));
        assert_eq!(tabs.expected(3, 0, 2), ReturnTime::Unknown);
    }

    #[test]
    fn leaving_a_window_caps_hidden_work_without_cutting_short_a_quick_switch() {
        use ReturnTime::{Quick, Regular, Unknown};
        let s = Duration::from_secs;
        let mode = Mode::Economy;
        // Regaining focus doesn't restart the countdown from the last switch.
        assert_eq!(mode.sleep_at(s(17), s(15), Unknown, Some(20)), s(25));
        assert_eq!(mode.sleep_at(s(17), s(15), Unknown, None), s(25));
        assert_eq!(mode.sleep_at(s(17), s(15), Quick, Some(20)), s(23));
        // A new background navigation also gets a settling period.
        assert_eq!(mode.sleep_at(s(50), s(15), Unknown, Some(20)), s(57));
        // Never postpone a shorter deadline, especially under pressure.
        assert_eq!(mode.sleep_at(s(50), s(1), Regular(10), Some(20)), s(51));
        assert_eq!(mode.sleep_at(s(50), s(0), Regular(11), None), s(50));
        for other in [Mode::Adaptive, Mode::Fast] {
            assert_eq!(other.sleep_at(s(12), s(90), Quick, Some(20)), s(102));
        }
    }

    #[test]
    fn warm_slot_tracks_switches_but_never_outlives_its_budget() {
        use ReturnTime::{Quick, Regular, Unknown};
        let s = Duration::from_secs;
        let mode = Mode::Economy;
        assert_eq!(mode.sleep_at(s(10), s(90), Unknown, None), s(18));
        assert_eq!(mode.sleep_at(s(10), s(90), Quick, None), s(16));
        assert_eq!(mode.sleep_at(s(10), s(90), Regular(10), None), s(21));
        assert_eq!(mode.sleep_at(s(10), s(90), Regular(11), None), s(22));
        let late = Duration::from_millis(10_980);
        assert_eq!(mode.sleep_at(late, s(6), Regular(11), None), late + s(6));
        assert_eq!(mode.sleep_at(late, s(90), Unknown, None), late + s(8));
    }

    #[test]
    fn economy_bounds_background_work_even_with_only_two_tabs() {
        for state in [WindowState::Inactive, WindowState::Minimized(5)] {
            assert_eq!(Mode::Economy.suspend_after(state, 0, false, 2), 15);
            assert_eq!(Mode::Economy.suspend_after(state, 1, false, 10), 3);
            assert_eq!(Mode::Economy.suspend_after(state, 0, true, 2), 0);
        }
    }
    #[test]
    fn crowded_windows_prioritize_return_visits_without_changing_fast_mode() {
        let wait = |mode: Mode, state, rank, pages| mode.suspend_after(state, rank, false, pages);
        assert_eq!(wait(Mode::Adaptive, NORMAL, 4, 5), 300);
        assert_eq!(wait(Mode::Adaptive, NORMAL, 2, 10), 1800);
        assert_eq!(wait(Mode::Adaptive, NORMAL, 3, 10), 8);
        assert_eq!(wait(Mode::Adaptive, WindowState::Inactive, 2, 6), 5);
        assert_eq!(wait(Mode::Adaptive, WindowState::Inactive, 1, 6), 900);
        assert_eq!(wait(Mode::Economy, NORMAL, 1, 3), 3);
        assert_eq!(wait(Mode::Fast, NORMAL, 8, 10), 600);
        for mode in [Mode::Adaptive, Mode::Economy, Mode::Fast] {
            assert_eq!(mode.suspend_after(NORMAL, 0, true, 10), 0);
            assert_eq!(wait(mode, WindowState::Minimized(900), 0, 10), 0);
        }
    }
    #[test]
    fn frequent_tab_outlives_one_off_visits_but_not_forever() {
        let mut frequent = Usage::new(0);
        for t in [10, 20, 30, 40] {
            frequent.visit(t);
        }
        let single = Usage::new(50);
        assert!(frequent.score(55) > single.score(55));
        assert!(frequent.score(7200) < Usage::new(7200).score(7200));
        assert!(delay(NORMAL, 0, false) > delay(NORMAL, 4, false));
    }
    #[test]
    fn progressive_minimization() {
        let slots = |t| warm_slots(WindowState::Minimized(t));
        assert_eq!([slots(15), slots(60), slots(300), slots(900)], [4, 3, 2, 0]);
        assert_eq!(delay(WindowState::Minimized(15), 4, false), 0);
        assert!(delay(WindowState::Minimized(15), 0, false) > 0);
        assert_eq!(delay(WindowState::Minimized(900), 0, false), 0);
    }
    #[test]
    fn pressure_and_focus_reduce_wait() {
        assert!(delay(WindowState::Inactive, 4, false) < delay(NORMAL, 4, false));
        assert_eq!(delay(NORMAL, 0, true), 0);
    }
    #[test]
    fn protected_and_selected_pages_never_sleep() {
        for (selected, protected, audio) in [
            (true, false, false),
            (false, true, false),
            (false, false, true),
        ] {
            assert!(!eligible(selected, protected, audio));
        }
        assert!(eligible(false, false, false));
    }
    #[test]
    fn focused_time_counts_only_while_active() {
        let mut a = Usage::new(0);
        let b = Usage::new(0);
        a.record(90, 90);
        assert!(a.score(95) > b.score(95));
    }

    #[test]
    fn economy_keeps_one_recent_page_and_performance_keeps_more() {
        let background = WindowState::Minimized(15);
        assert!(Mode::Economy.timeout(background, 0, false) > 0);
        assert_eq!(Mode::Economy.timeout(background, 1, false), 0);
        assert!(Mode::Fast.timeout(background, 7, false) > 0);
        assert_eq!(Mode::Fast.timeout(background, 8, false), 0);
        for mode in [Mode::Economy, Mode::Adaptive, Mode::Fast] {
            assert_eq!(mode.timeout(background, 0, true), 0);
            assert_eq!(mode.timeout(WindowState::Minimized(900), 0, false), 0);
        }
    }
}
