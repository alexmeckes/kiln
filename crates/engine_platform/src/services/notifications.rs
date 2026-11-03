//! Notification plan rules beyond the foundation's shape and channel checks.
use crate::clock;
use crate::state::{Ctx, PlatformError};
use crate::wire::{Fire, PlanEntry};

/// A `Local` entry may name a day at most this many days after today.
const MAX_DAYS_AHEAD: i64 = 30;

/// `InvalidPlan` for a `Local` entry more than 30 days after the current local day, or for
/// any `Local` entry while no clock sample exists (brief decision: no clock, no relative
/// plan). `At` entries and past days pass; hosts drop entries whose time has passed.
pub fn check_plan(ctx: &Ctx, plan: &[PlanEntry]) -> Result<(), PlatformError> {
    let mut today = None;
    for entry in plan {
        let Fire::Local { local_day, .. } = entry.fire else {
            continue;
        };
        let today = match today {
            Some(day) => day,
            None => {
                let tick = clock::read_tick(ctx.state, Some(ctx.owners), ctx.tick);
                let now = clock::now(ctx.state, tick).ok_or(PlatformError::InvalidPlan)?;
                *today.insert(now.local_day())
            }
        };
        if local_day > today.saturating_add(MAX_DAYS_AHEAD) {
            return Err(PlatformError::InvalidPlan);
        }
    }
    Ok(())
}
