//! When to (re)fetch each [`Resource`]: once at start, when a daemon event marks it dirty,
//! when the user asks, and periodically as a safety net.

use std::collections::{BTreeSet, HashMap};
use std::time::{Duration, Instant};

use crate::msg::Resource;

/// Refetch local daemon data at least this often.
pub const LOCAL_INTERVAL: Duration = Duration::from_secs(10);
/// Refetch GitHub-backed data periodically while it is on screen (events and `r` refetch sooner).
pub const FORGE_INTERVAL: Duration = Duration::from_secs(90);
/// Coalesce bursts of events: a dirty resource waits this long after its last request.
const LOCAL_GAP: Duration = Duration::from_secs(1);
/// Worktree sizes walk every directory (build output included): seldom, and coalesced.
pub const SIZES_INTERVAL: Duration = Duration::from_secs(120);
const SIZES_GAP: Duration = Duration::from_secs(30);
/// The slow git state of worktrees: the quick map keeps rows current meanwhile.
pub const STATES_INTERVAL: Duration = Duration::from_secs(60);
const STATES_GAP: Duration = Duration::from_secs(5);
const FORGE_GAP: Duration = Duration::from_secs(5);
/// Review requests run `gh` per project, and every `review.*` event marks them dirty (a bulk
/// start sends several per run), so their event refetches are spread further apart.
pub const REQUESTS_GAP: Duration = Duration::from_secs(15);

/// `(interval, gap)` of `r`: refetched at least every `interval`, and when dirty once `gap`
/// has passed since the last request.
fn timing(r: Resource) -> (Duration, Duration) {
    match r {
        Resource::ReviewRequests => (FORGE_INTERVAL, REQUESTS_GAP),
        r if r.is_forge() => (FORGE_INTERVAL, FORGE_GAP),
        Resource::WorktreeSizes => (SIZES_INTERVAL, SIZES_GAP),
        Resource::WorktreeStates => (STATES_INTERVAL, STATES_GAP),
        _ => (LOCAL_INTERVAL, LOCAL_GAP),
    }
}

#[derive(Debug, Default)]
pub struct Refresh {
    inflight: BTreeSet<Resource>,
    dirty: BTreeSet<Resource>,
    requested_at: HashMap<Resource, Instant>,
    /// `refresh.forge_secs` and `refresh.reviews_secs`, once the settings are loaded.
    forge_interval: Option<Duration>,
    reviews_interval: Option<Duration>,
}

impl Refresh {
    /// The periodic intervals from the settings (`None`: the built-in one).
    pub fn set_intervals(&mut self, forge: Option<Duration>, reviews: Option<Duration>) {
        self.forge_interval = forge;
        self.reviews_interval = reviews;
    }

    fn timing(&self, r: Resource) -> (Duration, Duration) {
        let (interval, gap) = timing(r);
        let interval = match r {
            Resource::Reviews => self.reviews_interval.unwrap_or(interval),
            r if r.is_forge() => self.forge_interval.unwrap_or(interval),
            _ => interval,
        };
        (interval, gap)
    }

    /// Resources to fetch now (marked in flight). Forge resources only when in `shown`.
    pub fn due(&mut self, now: Instant, shown: &[Resource]) -> Vec<Resource> {
        let due: Vec<Resource> = Resource::ALL
            .into_iter()
            .filter(|r| !r.only_when_shown() || shown.contains(r))
            .filter(|r| !self.inflight.contains(r))
            .filter(|r| match self.requested_at.get(r) {
                None => true,
                Some(at) => {
                    let since = now.saturating_duration_since(*at);
                    let (interval, gap) = self.timing(*r);
                    since >= interval || (self.dirty.contains(r) && since >= gap)
                }
            })
            .collect();
        for r in &due {
            self.start(*r, now);
        }
        due
    }

    /// The user asked for `r`: fetch it now unless already in flight (then once more after).
    pub fn request(&mut self, r: Resource, now: Instant) -> bool {
        if self.inflight.contains(&r) {
            self.dirty.insert(r);
            return false;
        }
        self.start(r, now);
        true
    }

    pub fn mark_dirty(&mut self, r: Resource) {
        self.dirty.insert(r);
    }

    /// Forces `r` due immediately on the next check (e.g. when focused repos change).
    pub fn invalidate(&mut self, r: Resource) {
        self.requested_at.remove(&r);
        self.dirty.insert(r);
    }

    /// A fetch of `r` finished (either way).
    pub fn done(&mut self, r: Resource) {
        self.inflight.remove(&r);
    }

    /// Records completion at `now` so a slow multi-wave fetch is not immediately
    /// considered due again by `FORGE_INTERVAL` or `FORGE_GAP`.
    pub fn done_at(&mut self, r: Resource, now: Instant) {
        self.inflight.remove(&r);
        self.requested_at.insert(r, now);
    }

    pub fn is_inflight(&self, r: Resource) -> bool {
        self.inflight.contains(&r)
    }

    fn start(&mut self, r: Resource, now: Instant) {
        self.inflight.insert(r);
        self.dirty.remove(&r);
        self.requested_at.insert(r, now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_local_is_due_at_first_and_forge_only_when_shown() {
        let mut r = Refresh::default();
        let now = Instant::now();
        let due = r.due(now, &[Resource::MyPrs]);
        assert!(due.contains(&Resource::Status));
        assert!(due.contains(&Resource::MyPrs));
        assert!(!due.contains(&Resource::ReviewRequests));
        assert!(r.due(now, &[Resource::MyPrs]).is_empty(), "in flight");
    }

    #[test]
    fn the_settings_set_the_intervals() {
        let mut r = Refresh::default();
        r.set_intervals(Some(Duration::from_secs(120)), Some(Duration::from_secs(3)));
        let t0 = Instant::now();
        r.due(t0, &[Resource::MyPrs]);
        for res in Resource::ALL {
            r.done(res);
        }
        let due = r.due(t0 + Duration::from_secs(3), &[Resource::MyPrs]);
        assert_eq!(due, vec![Resource::Reviews], "only reviews after 3 s");
        let due = r.due(t0 + FORGE_INTERVAL, &[Resource::MyPrs]);
        assert!(!due.contains(&Resource::MyPrs), "forge waits 120 s");
        assert!(
            r.due(t0 + Duration::from_secs(120), &[Resource::MyPrs])
                .contains(&Resource::MyPrs)
        );
    }

    #[test]
    fn dirty_waits_for_the_gap_and_interval_refetches() {
        let mut r = Refresh::default();
        let t0 = Instant::now();
        r.due(t0, &[]);
        r.done(Resource::Builds);
        r.mark_dirty(Resource::Builds);
        assert_eq!(r.due(t0 + Duration::from_millis(100), &[]), vec![]);
        assert_eq!(r.due(t0 + LOCAL_GAP, &[]), vec![Resource::Builds]);
        r.done(Resource::Builds);
        assert!(!r.due(t0 + LOCAL_GAP * 2, &[]).contains(&Resource::Builds));
        assert!(
            r.due(t0 + LOCAL_GAP + LOCAL_INTERVAL, &[])
                .contains(&Resource::Builds)
        );
    }

    #[test]
    fn review_request_refetches_after_events_are_spread_out() {
        let shown = [Resource::ReviewRequests];
        let mut r = Refresh::default();
        let t0 = Instant::now();
        r.due(t0, &shown);
        r.done(Resource::ReviewRequests);
        r.mark_dirty(Resource::ReviewRequests);
        assert!(
            !r.due(t0 + FORGE_GAP, &shown)
                .contains(&Resource::ReviewRequests)
        );
        assert!(
            r.due(t0 + REQUESTS_GAP, &shown)
                .contains(&Resource::ReviewRequests)
        );
    }

    #[test]
    fn request_while_in_flight_refetches_after() {
        let mut r = Refresh::default();
        let t0 = Instant::now();
        assert!(r.request(Resource::Tasks, t0));
        assert!(!r.request(Resource::Tasks, t0));
        r.done(Resource::Tasks);
        assert!(r.due(t0 + LOCAL_GAP, &[]).contains(&Resource::Tasks));
    }
}
