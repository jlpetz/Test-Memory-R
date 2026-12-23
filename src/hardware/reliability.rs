use std::time::Instant;

use serde::{Deserialize, Serialize};

use super::FeedStatus;
use super::poll::{ProviderClock, Refresh};

/// Measurements from the run's live sensor sampler. The accepted opening sample counts once. Readiness probes and retry backoff do not.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedReliability {
    pub attempted: u64,
    /// No usable numeric response for any registered sensor. A repeat succeeds, while a regressing refresh within one instance fails.
    pub failed: u64,
    pub failure_episodes: u64,
    /// Periods in which the feed expired under its existing grace policy or the provider reported stale data.
    pub delayed_episodes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distinct_refreshes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeated_refreshes: Option<u64>,
    /// Monotonic time between observations of distinct numeric provider updates, including the tail at suite end. An unstamped numeric
    /// reply interrupts timing. Neither differences in wall clock nor sequence jumps are evidence of a missed TMR poll.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub longest_refresh_gap_ms: Option<u64>,
}

impl FeedReliability {
    pub fn successful(&self) -> u64 {
        self.attempted.saturating_sub(self.failed)
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct RunFeed {
    pub(super) totals: FeedReliability,
    failing: bool,
    delayed: bool,
    last_clock: Option<ProviderClock>,
    last_distinct: Option<Instant>,
}

impl RunFeed {
    pub(super) fn freeze(&mut self) {
        self.last_distinct = None;
    }

    pub(super) fn check_time(&mut self, now: Instant, status: FeedStatus) {
        if let Some(last) = self.last_distinct {
            let gap = u64::try_from(now.saturating_duration_since(last).as_millis()).unwrap_or(u64::MAX);
            let longest = self.totals.longest_refresh_gap_ms.get_or_insert(0);
            *longest = (*longest).max(gap);
        }
        match status {
            FeedStatus::Delayed if !self.delayed => {
                self.totals.delayed_episodes += 1;
                self.delayed = true;
            }
            FeedStatus::Receiving | FeedStatus::SlowCadence => self.delayed = false,
            _ => {}
        }
    }

    pub(super) fn record(&mut self, usable: bool, clock: Option<ProviderClock>, now: Instant) {
        self.totals.attempted += 1;
        let change = clock.as_ref().zip(self.last_clock.as_ref()).map_or(Refresh::First, |(now, last)| now.change_since(last));
        if !usable || change == Refresh::Backwards {
            self.totals.failed += 1;
            if !self.failing {
                self.totals.failure_episodes += 1;
            }
            self.failing = true;
            return;
        }
        self.failing = false;
        let Some(stamp @ (ProviderClock::Batch(_) | ProviderClock::LegacyZen(_))) = clock else {
            self.last_distinct = None;
            return;
        };
        if change.advances() {
            *self.totals.distinct_refreshes.get_or_insert(0) += 1;
            self.totals.repeated_refreshes.get_or_insert(0);
            self.totals.longest_refresh_gap_ms.get_or_insert(0);
            self.last_distinct = Some(now);
            self.last_clock = Some(stamp);
        } else {
            *self.totals.repeated_refreshes.get_or_insert(0) += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::hardware::poll::ProviderRefresh;

    #[test]
    fn unstamped_replies_interrupt_the_measurable_gap_and_restarts_can_reuse_a_sequence() {
        let mut run = RunFeed::default();
        let start = Instant::now();
        let mut poll = |seconds, instance: Option<&str>, sequence| {
            let now = start + Duration::from_secs(seconds);
            let clock = instance
                .map(|id| ProviderClock::Batch(ProviderRefresh { instance_id: id.to_owned(), sequence, completed_at_unix_ms: 100 }));
            run.check_time(now, FeedStatus::Receiving);
            run.record(true, clock, now);
        };
        poll(0, Some("a"), 2);
        poll(4, Some("a"), 2);
        poll(5, None, 0);
        poll(40, None, 0);
        poll(41, Some("a"), 2);
        poll(42, Some("b"), 2);
        poll(44, Some("b"), 1);
        run.check_time(start + Duration::from_secs(45), FeedStatus::Receiving);
        assert_eq!(
            (run.totals.distinct_refreshes, run.totals.repeated_refreshes, run.totals.longest_refresh_gap_ms),
            (Some(2), Some(2), Some(5000))
        );
        assert_eq!((run.totals.successful(), run.totals.failed, run.totals.failure_episodes), (6, 1, 1));
    }
}
