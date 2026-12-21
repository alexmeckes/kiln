//! Wall time as recorded facts: stamps, "now", elapsed time, local day and time away.
//!
//! No authoritative system reads a clock. The host sends `clock.sample`; the latest sample
//! is extrapolated by `(tick - at_tick) * 1000 / 60` in integer math (D6, I1). Only a
//! `trust: network` sample raises `trusted_high_water_utc_ms`.
use crate::state::{Ctx, PlatformOwners, PlatformState};
use crate::wire::{ClockSample, MAX_INT, Trust};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Fixed-step rate the extrapolation assumes (`TICK_HZ` of the kernel).
const TICKS_PER_SECOND: u64 = 60;
/// The current time may sit this far below the trusted high-water mark before it counts
/// as going backwards.
pub const BACKWARDS_TOLERANCE_MS: u64 = 600_000;
const MS_PER_DAY: i64 = 86_400_000;

/// A point in time games store in their progress. Field names are stable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WallStamp {
    pub utc_ms: u64,
    pub monotonic_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot: Option<Uuid>,
    pub trust: Trust,
}

/// The extrapolated current time plus the device's UTC offset.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WallNow {
    pub utc_ms: u64,
    pub utc_offset_min: i32,
    pub monotonic_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot: Option<Uuid>,
    pub trust: Trust,
}
impl WallNow {
    pub fn stamp(&self) -> WallStamp {
        WallStamp {
            utc_ms: self.utc_ms,
            monotonic_ms: self.monotonic_ms,
            boot: self.boot,
            trust: self.trust,
        }
    }
    /// The absolute local day number in the device's current offset.
    pub fn local_day(&self) -> i64 {
        local_day(self.utc_ms, self.utc_offset_min)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Basis {
    /// Both stamps share a boot id: the monotonic delta, tamper-resistant within a boot.
    Monotonic,
    /// `max(0, current.utc - stamp.utc)`.
    Wall,
}

/// Time away or since a stamp. `backwards_ms` is nonzero when the clock moved backwards:
/// a negative wall delta, or the current time more than 10 minutes below the trusted
/// high-water mark. `trust` is the lesser trust of the two stamps.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Elapsed {
    pub ms: u64,
    pub basis: Basis,
    pub backwards_ms: u64,
    pub trust: Trust,
}

/// `(utc_ms + offset_min * 60_000).div_euclid(86_400_000)`.
pub fn local_day(utc_ms: u64, offset_min: i32) -> i64 {
    // i128 holds any `u64` plus any offset, and the quotient (below 2^38 days) fits `i64`.
    let local_ms = i128::from(utc_ms) + i128::from(offset_min) * 60_000;
    local_ms.div_euclid(i128::from(MS_PER_DAY)) as i64
}

/// The sample extrapolated to `tick`, clamped to 2^53-1: a wire-legal sample at the top of
/// the integer domain never extrapolates past it (I9, I13), so `now`, stamps, `last_seen`, the
/// away baseline and a rebased sample stay valid.
fn advance(sample: &ClockSample, at_tick: u64, tick: u64) -> (u64, u64) {
    let ms = tick.saturating_sub(at_tick).saturating_mul(1000) / TICKS_PER_SECOND;
    (
        sample.utc_ms.saturating_add(ms).min(MAX_INT),
        sample.monotonic_ms.saturating_add(ms).min(MAX_INT),
    )
}

/// The latest sample extrapolated to `tick`; `None` without a sample.
pub fn now(state: &PlatformState, tick: u64) -> Option<WallNow> {
    let clock = &state.facts.clock;
    let sample = clock.sample.as_ref()?;
    let (utc_ms, monotonic_ms) = advance(sample, clock.at_tick, tick);
    Some(WallNow {
        utc_ms,
        utc_offset_min: sample.utc_offset_min,
        monotonic_ms,
        boot: sample.boot,
        trust: sample.trust,
    })
}

pub fn stamp(state: &PlatformState, tick: u64) -> Option<WallStamp> {
    now(state, tick).map(|now| now.stamp())
}

/// The time the simulation last ran: the sample extrapolated to `tick`, or the durable
/// baseline before the first sample of a session. Durable progress capture persists this
/// into the platform section.
pub fn last_seen(state: &PlatformState, tick: u64) -> Option<WallStamp> {
    stamp(state, tick).or(state.facts.clock.baseline)
}

/// Time between two stamps under the contract's rules.
pub fn elapsed(high_water_utc_ms: u64, from: &WallStamp, current: &WallStamp) -> Elapsed {
    let trust = from.trust.min(current.trust);
    if from.boot.is_some() && from.boot == current.boot {
        return Elapsed {
            ms: current.monotonic_ms.saturating_sub(from.monotonic_ms),
            basis: Basis::Monotonic,
            backwards_ms: from.monotonic_ms.saturating_sub(current.monotonic_ms),
            trust,
        };
    }
    let behind_mark = high_water_utc_ms.saturating_sub(current.utc_ms);
    Elapsed {
        ms: current.utc_ms.saturating_sub(from.utc_ms),
        basis: Basis::Wall,
        backwards_ms: from.utc_ms.saturating_sub(current.utc_ms).max(
            if behind_mark > BACKWARDS_TOLERANCE_MS {
                behind_mark
            } else {
                0
            },
        ),
        trust,
    }
}

/// Time since `since`, measured to the extrapolated now.
pub fn elapsed_since(state: &PlatformState, tick: u64, since: &WallStamp) -> Option<Elapsed> {
    let current = stamp(state, tick)?;
    Some(elapsed(
        state.facts.trusted_high_water_utc_ms,
        since,
        &current,
    ))
}

/// The tick API reads extrapolate to. After world travel the destination's owners companion
/// is unsynced with the session resource until the destination's first platform boundary,
/// where [`rebase`] runs. Until then the destination tick (0 after legacy travel) is not
/// comparable with the sample's `at_tick`, so reads stay at the last tick the previous world
/// observed, exactly where `rebase` will continue from: `now` never steps back across travel.
pub(crate) fn read_tick(state: &PlatformState, owners: Option<&PlatformOwners>, tick: u64) -> u64 {
    match owners {
        Some(owners) if !owners.synced_with(state.boundary) => state.facts.clock.last_tick,
        _ => tick,
    }
}

/// A world's first boundary: the sample runs to the last tick the previous world observed,
/// then counts from this world's tick. Legacy world travel restarts the destination tick
/// at 0, so `(tick - at_tick)` would otherwise saturate to 0 and freeze `now` below the
/// time the previous world reached.
pub(crate) fn rebase(ctx: &mut Ctx) {
    let clock = &mut ctx.state.facts.clock;
    if let Some(sample) = clock.sample.as_mut() {
        (sample.utc_ms, sample.monotonic_ms) = advance(sample, clock.at_tick, clock.last_tick);
        clock.at_tick = ctx.tick;
    }
}

/// A new session or a resume: remember the last time the simulation ran, drop the stale
/// sample and wait for the next `clock.sample` to measure time away.
pub(crate) fn begin_away(ctx: &mut Ctx) {
    let last = last_seen(ctx.state, ctx.tick);
    let clock = &mut ctx.state.facts.clock;
    clock.baseline = last;
    clock.sample = None;
    clock.away_pending = true;
}

pub(crate) fn apply_sample(ctx: &mut Ctx, sample: ClockSample) {
    let tick = ctx.tick;
    let boundary = ctx.state.boundary;
    let facts = &mut ctx.state.facts;
    if sample.trust == Trust::Network {
        facts.trusted_high_water_utc_ms = facts.trusted_high_water_utc_ms.max(sample.utc_ms);
    }
    if facts.clock.away_pending {
        let current = WallStamp {
            utc_ms: sample.utc_ms,
            monotonic_ms: sample.monotonic_ms,
            boot: sample.boot,
            trust: sample.trust,
        };
        facts.last_away = facts
            .clock
            .baseline
            .map(|baseline| elapsed(facts.trusted_high_water_utc_ms, &baseline, &current));
        facts.clock.away_pending = false;
    }
    facts.clock.sample = Some(sample);
    facts.clock.at_tick = tick;
    facts.clock.at_boundary = boundary;
}
