//! Driver timing: watchdog, missing dismiss, reward hold, finish retry, store and consent
//! refreshes, and the ad-load schedule. All of it runs on `host_ms` (the host's monotonic
//! clock; derived from the tick in mock and replay modes) and becomes recorded messages, so
//! replay stays exact.

/// A dispatched request with no provider event for this much ACTIVE time resolves
/// `failed{timeout}`. INACTIVE, OBSCURED and BACKGROUND time do not count.
pub const WATCHDOG_ACTIVE_MS: u64 = 120_000;
/// `ads.dismissed` is synthesized this long after `ads.surface_cleared` without it.
pub const MISSING_DISMISS_MS: u64 = 5_000;
/// J7: the terminal `closed` of a rewarded ad waits this long after dismissal for a reward.
pub const REWARD_HOLD_MS: u64 = 2_000;
/// J4: a failed or unanswered finish is retried no sooner than this.
pub const FINISH_RETRY_MS: u64 = 60_000;
/// J4: finishes in flight at once.
pub const MAX_FINISH_IN_FLIGHT: usize = 8;
/// Entitlements, unfinished transactions and the catalog refresh at a resume after at
/// least this long in BACKGROUND.
pub const BACKGROUND_REFRESH_MS: u64 = 60_000;
/// An attach whose consent update or gather has not finished after this long reports the
/// previous session's stored status.
pub const CONSENT_UPDATE_TIMEOUT_MS: u64 = 10_000;
/// A loaded ad is discarded and reloaded this long after it loaded.
pub const AD_RELOAD_MS: u64 = 55 * 60 * 1000;

/// The delay before retry number `failures` (1-based) of an ad load: 10, 30, 60 and 120 s,
/// then every 300 s.
pub fn ad_retry_delay_ms(failures: u32) -> u64 {
    match failures {
        0 | 1 => 10_000,
        2 => 30_000,
        3 => 60_000,
        4 => 120_000,
        _ => 300_000,
    }
}

/// Load state of one `(format, unit)` the game wants preloaded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AdSlot {
    pub loaded_at: Option<u64>,
    pub failures: u32,
    /// When the driver repeats the preload request after a failure.
    pub retry_at: Option<u64>,
}
impl AdSlot {
    pub fn loaded(&mut self, now: u64) {
        self.loaded_at = Some(now);
        self.failures = 0;
        self.retry_at = None;
    }
    pub fn failed(&mut self, now: u64) {
        self.loaded_at = None;
        self.failures += 1;
        self.retry_at = Some(now + ad_retry_delay_ms(self.failures));
    }
    pub fn expired(&mut self) {
        self.loaded_at = None;
        self.retry_at = None;
    }
    /// A loaded ad has outlived the reload age.
    pub fn stale(&self, now: u64) -> bool {
        self.loaded_at
            .is_some_and(|at| now.saturating_sub(at) >= AD_RELOAD_MS)
    }
    /// A failed load is due for another attempt.
    pub fn retry_due(&self, now: u64) -> bool {
        self.retry_at.is_some_and(|at| now >= at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ad_load_schedule() {
        let delays: Vec<u64> = (1..=7).map(ad_retry_delay_ms).collect();
        assert_eq!(
            delays,
            [10_000, 30_000, 60_000, 120_000, 300_000, 300_000, 300_000]
        );
        let mut slot = AdSlot::default();
        slot.failed(1_000);
        assert!(!slot.retry_due(10_999));
        assert!(slot.retry_due(11_000));
        slot.failed(11_000);
        assert_eq!(slot.retry_at, Some(41_000));
        slot.loaded(50_000);
        assert!(!slot.stale(50_000 + AD_RELOAD_MS - 1));
        assert!(slot.stale(50_000 + AD_RELOAD_MS));
        assert_eq!(slot.failures, 0);
    }
}
