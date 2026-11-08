//! Device loss accounting (M6, L8; H5, H13): at most three recoveries in any 60,000 ms window of
//! host monotonic time (the clock of `frame_seconds`); the fourth loss inside the window is
//! terminal. `core.rs` owns the re-admission itself, because it needs the surface, the package and
//! the runtime; this module owns the count and the one-shot "counted, not yet re-admitted" state.
use serde_json::{Value, json};
use std::collections::VecDeque;

const WINDOW_MS: u64 = 60_000;
const MAX_RECOVERIES: usize = 3;

pub(crate) enum LossVerdict {
    /// Re-admit the renderer on the next check.
    Recover,
    /// Write exact and progress, release the devices, raise `fault("device_lost")`.
    Terminal,
}
pub(crate) struct DeviceLoss {
    /// Host times of the recoveries still inside the window, oldest first.
    window: VecDeque<u64>,
    total: u64,
    last_reason: Option<String>,
    /// A loss was counted and the renderer is not back yet; the same loss is never counted twice.
    pending: bool,
    last_ms: u64,
}
impl DeviceLoss {
    pub fn new() -> Self {
        Self {
            window: VecDeque::new(),
            total: 0,
            last_reason: None,
            pending: false,
            last_ms: 0,
        }
    }
    /// Count a loss at host time `now_ms`. A recoverable loss stays pending until `readmitted`.
    pub fn lost(&mut self, now_ms: u64, reason: &str) -> LossVerdict {
        let now = now_ms.max(self.last_ms);
        self.last_ms = now;
        while self.window.front().is_some_and(|t| now - t >= WINDOW_MS) {
            self.window.pop_front();
        }
        self.total += 1;
        self.last_reason = Some(reason.to_owned());
        if self.window.len() < MAX_RECOVERIES {
            self.window.push_back(now);
            self.pending = true;
            LossVerdict::Recover
        } else {
            self.pending = false;
            LossVerdict::Terminal
        }
    }
    /// A loss was counted and the renderer has not been re-created yet.
    pub fn pending(&self) -> bool {
        self.pending
    }
    /// The renderer is back (or the devices were released and re-admitted from scratch).
    pub fn readmitted(&mut self) {
        self.pending = false;
    }
    /// The `device_loss` key of the development report.
    pub fn stats(&self, now_ms: u64) -> Value {
        let now = now_ms.max(self.last_ms);
        let in_window = self.window.iter().filter(|t| now - **t < WINDOW_MS).count();
        json!({"recoveries_in_window":in_window,"total":self.total,"last_reason":self.last_reason})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recovers(loss: &mut DeviceLoss, at_ms: u64) -> bool {
        let verdict = matches!(loss.lost(at_ms, "test"), LossVerdict::Recover);
        loss.readmitted();
        verdict
    }

    #[test]
    fn the_fourth_loss_inside_the_window_is_terminal() {
        let mut loss = DeviceLoss::new();
        assert!(recovers(&mut loss, 0));
        assert!(recovers(&mut loss, 10_000));
        assert!(recovers(&mut loss, 59_999));
        assert!(!recovers(&mut loss, 59_999));
        assert_eq!(loss.stats(59_999)["total"], 4);
    }

    #[test]
    fn the_window_slides_and_a_recovery_expires_at_exactly_60_s() {
        let mut loss = DeviceLoss::new();
        for at in [0, 20_000, 40_000] {
            assert!(recovers(&mut loss, at));
        }
        // 59,999 ms after the first: still inside. At 60,000 ms the first one has expired.
        assert_eq!(loss.stats(59_999)["recoveries_in_window"], 3);
        assert!(recovers(&mut loss, 60_000));
        assert_eq!(loss.stats(60_000)["recoveries_in_window"], 3);
        assert!(!recovers(&mut loss, 60_001));
    }

    #[test]
    fn a_counted_loss_stays_pending_until_readmitted() {
        let mut loss = DeviceLoss::new();
        assert!(!loss.pending());
        loss.lost(5, "gpu");
        assert!(loss.pending());
        loss.readmitted();
        assert!(!loss.pending());
        assert_eq!(loss.stats(5)["last_reason"], "gpu");
    }
}
