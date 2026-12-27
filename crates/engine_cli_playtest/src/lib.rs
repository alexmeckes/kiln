#![forbid(unsafe_code)]
//! Parallel deterministic bot playtest harness (`kiln playtest` / `kiln_playtest`).
//!
//! Runs `N` seeded episodes in parallel across CPU cores via `engine_model::parallel::ParallelPool::for_each_chunk`
//! while aggregating results in strict seed order so reports are bit-for-bit identical regardless
//! of thread count. Produces actionable "proxies for fun" telemetry: outcome rates, pacing
//! percentiles, spatial coverage & unreachable-area detection, action entropy & dominant-strategy
//! warnings, skill differentiation (`compare` mode), and reproducible outlier seeds.

pub use engine_cli_core::{CliError, serialization_error};

mod cli;
mod config;
mod policies;
mod replay;
mod runner;
mod telemetry;
#[cfg(test)]
mod tests;

pub use cli::{
    ActionWeightSpec, BotPolicyKind, PlaytestArgs, PlaytestRequest, ReplaySelector, SpatialPlane,
    TargetPointSpec, mcp_properties, parse_mcp_request, validate_request,
};
pub use config::resolve_scene_path;
pub use runner::{PlaytestStateTracker, run_scene_playtest_with_factory};
pub use telemetry::{
    ComparePlaytestReport, DominantStrategyWarning, EpisodeOutcomeKind, HeatmapCell,
    OutcomeSummary, OutlierSeed, OutlierSeeds, PacingWarning, PercentileStats,
    PolicyPlaytestReport, ReplaySpec, SkillSpread, SpatialReport, StrategyReport, UnreachableArea,
};

pub const MAX_REPLAY_TICKS: u32 = 3600;
pub const MAX_PLAYTEST_RUNS: usize = 10_000;
pub const MAX_PLAYTEST_TICKS: u32 = 100_000;
pub const DEFAULT_PLAYTEST_RUNS: usize = 50;
pub const DEFAULT_PLAYTEST_TICKS: u32 = 600;
pub const DEFAULT_HOLD_TICKS: u32 = 6;
pub const DEFAULT_CELL_SIZE: f32 = 2.0;

pub(crate) const INSTANT_DEATH_TICKS: u32 = 60;
pub(crate) const DOMINANT_ACTION_THRESHOLD: f64 = 0.75;
pub(crate) const PASSIVE_WIN_THRESHOLD: f64 = 0.20;
pub(crate) const HEATMAP_TOP_CELLS: usize = 8;
pub(crate) const DEFAULT_GOAL_INTERACT_RADIUS: f32 = 2.2;
pub(crate) const DEFAULT_HAZARD_AVOID_RADIUS: f32 = 4.0;
pub(crate) const STALL_DISTANCE_EPSILON: f32 = 0.15;

// ---------------------------------------------------------------------------
// Deterministic Seeded PRNG (SplitMix64 -> Xoshiro128**)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    pub(crate) fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    pub(crate) fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
}

/// Pure deterministic `xoshiro128**` PRNG — zero OS entropy, zero float drift.
#[derive(Clone, Debug)]
pub(crate) struct DeterministicRng {
    s: [u32; 4],
}

impl DeterministicRng {
    pub(crate) fn from_seed(seed: u64, salt: u64) -> Self {
        let mut sm = SplitMix64::new(seed ^ salt);
        let a = sm.next_u64();
        let b = sm.next_u64();
        let mut s = [a as u32, (a >> 32) as u32, b as u32, (b >> 32) as u32];
        if s == [0, 0, 0, 0] {
            s[0] = 0x9e37_79b9;
        }
        Self { s }
    }

    #[inline]
    pub(crate) fn next_u32(&mut self) -> u32 {
        let result = self.s[1].wrapping_mul(5).rotate_left(7).wrapping_mul(9);
        let t = self.s[1] << 9;
        self.s[2] ^= self.s[0];
        self.s[3] ^= self.s[1];
        self.s[1] ^= self.s[2];
        self.s[0] ^= self.s[3];
        self.s[2] ^= t;
        self.s[3] = self.s[3].rotate_left(11);
        result
    }

    /// Uniform float in `[0.0, 1.0)`.
    #[inline]
    pub(crate) fn next_f32(&mut self) -> f32 {
        ((self.next_u32() >> 8) as f32) * (1.0 / 16_777_216.0)
    }

    #[inline]
    pub(crate) fn gen_range(&mut self, upper: usize) -> usize {
        if upper <= 1 {
            return 0;
        }
        (self.next_u32() as usize) % upper
    }
}
