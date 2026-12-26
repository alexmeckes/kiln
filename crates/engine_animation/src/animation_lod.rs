//! Deterministic distance-based animation LOD (`engine.animation_lod@1`).
//!
//! Opt-in per-rig LOD driven purely by deterministic simulation focus points
//! (`AnimationLodFocus`), never by presentation camera state. Rigs without
//! `AnimationLod` behave 100% identically to un-decimated rigs.
use crate::RIG;
use engine_core::{Component, EngineBuilder, EngineWorld, MAX_TICK, Plugin};
use engine_model::Diagnostic;
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const ANIMATION_LOD: &str = "engine.animation_lod@1";
pub const ANIMATION_LOD_STATE: &str = "engine.animation_lod_state@1";
pub const ANIMATION_LOD_FOCUS: &str = "engine.animation_lod_focus@1";

pub const DEFAULT_NEAR_DISTANCE: f32 = 25.0;
pub const DEFAULT_MID_DISTANCE: f32 = 60.0;
pub const DEFAULT_FAR_DISTANCE: f32 = 120.0;
pub const DEFAULT_MID_STEP_INTERVAL: u32 = 2;
pub const DEFAULT_FAR_STEP_INTERVAL: u32 = 4;
pub const DEFAULT_HYSTERESIS: f32 = 2.0;
pub const MAX_LOD_DISTANCE: f32 = 100_000.0;
pub const MAX_STEP_INTERVAL: u32 = 60;
pub const MAX_FOCUS_POINTS: usize = 8;

fn default_near_distance() -> f32 {
    DEFAULT_NEAR_DISTANCE
}

fn default_mid_distance() -> f32 {
    DEFAULT_MID_DISTANCE
}

fn default_far_distance() -> f32 {
    DEFAULT_FAR_DISTANCE
}

fn default_mid_step_interval() -> u32 {
    DEFAULT_MID_STEP_INTERVAL
}

fn default_far_step_interval() -> u32 {
    DEFAULT_FAR_STEP_INTERVAL
}

fn default_hysteresis() -> f32 {
    DEFAULT_HYSTERESIS
}

/// Deterministic animation quality tier ordered from highest detail (`Full`) to lowest (`Frozen`).
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum AnimationLodTier {
    /// Tier 0: 60 Hz pose evaluation + secondary IK, foot-plant, and orientation constraints.
    #[default]
    Full = 0,
    /// Tier 1: Decimated pose evaluation (default every 2 ticks / 30 Hz); secondary solvers skipped.
    Reduced = 1,
    /// Tier 2: Coarse pose evaluation (default every 4 ticks / 15 Hz); secondary solvers skipped.
    Distant = 2,
    /// Tier 3: Pose & secondary solver writes skipped while clip clocks still advance every tick.
    Frozen = 3,
}

impl AnimationLodTier {
    /// Alias for [`AnimationLodTier::Distant`] (far distance tier eligible for automatic VAT promotion).
    pub const FAR: Self = Self::Distant;

    /// Returns `true` when secondary solvers (IK, full-body IK, foot plant, pose constraints)
    /// are enabled for this tier.
    #[inline]
    pub const fn secondary_solvers_enabled(self) -> bool {
        matches!(self, Self::Full)
    }

    /// Returns `true` when this tier is far enough for automatic GPU VAT promotion
    /// ([`AnimationLodTier::Distant`] / `FAR` or [`AnimationLodTier::Frozen`]).
    #[inline]
    pub const fn is_far_or_frozen(self) -> bool {
        matches!(self, Self::Distant | Self::Frozen)
    }

    /// Returns `true` when `self` has strictly higher fidelity than `other`
    /// (e.g., `Full` vs `Frozen` or `Reduced` vs `Distant`).
    #[inline]
    pub const fn is_higher_detail_than(self, other: Self) -> bool {
        (self as u8) < (other as u8)
    }
}

/// Opt-in per-rig deterministic distance-based animation LOD configuration.
///
/// Rigs without this component always evaluate at full fidelity every tick.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationLod {
    /// Distance threshold for Tier 0 (`Full`): full cadence + secondary solvers.
    #[serde(default = "default_near_distance")]
    pub near_distance: f32,
    /// Distance threshold for Tier 1 (`Reduced`): `mid_step_interval` cadence, no secondary solvers.
    #[serde(default = "default_mid_distance")]
    pub mid_distance: f32,
    /// Distance threshold for Tier 2 (`Distant`): `far_step_interval` cadence, no secondary solvers.
    /// Beyond `far_distance`, the rig enters Tier 3 (`Frozen`).
    #[serde(default = "default_far_distance")]
    pub far_distance: f32,
    /// Tick interval for Tier 1 (`Reduced`) pose evaluation (default `2`, i.e., 30 Hz at 60 TPS).
    #[serde(default = "default_mid_step_interval")]
    pub mid_step_interval: u32,
    /// Tick interval for Tier 2 (`Distant`) pose evaluation (default `4`, i.e., 15 Hz at 60 TPS).
    #[serde(default = "default_far_step_interval")]
    pub far_step_interval: u32,
    /// Hysteresis margin around tier thresholds preventing boundary chatter.
    #[serde(default = "default_hysteresis")]
    pub hysteresis: f32,
}

impl Default for AnimationLod {
    fn default() -> Self {
        Self {
            near_distance: DEFAULT_NEAR_DISTANCE,
            mid_distance: DEFAULT_MID_DISTANCE,
            far_distance: DEFAULT_FAR_DISTANCE,
            mid_step_interval: DEFAULT_MID_STEP_INTERVAL,
            far_step_interval: DEFAULT_FAR_STEP_INTERVAL,
            hysteresis: DEFAULT_HYSTERESIS,
        }
    }
}

/// Deterministic simulation focus points driving `AnimationLod` distance tiers.
///
/// Up to [`MAX_FOCUS_POINTS`] world-space positions (e.g., local or co-op players).
/// The nearest focus point determines a rig's distance; when empty, all rigs default
/// to [`AnimationLodTier::Full`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationLodFocus {
    #[serde(default)]
    pub points: Vec<[f32; 3]>,
}

impl AnimationLodFocus {
    pub fn new(points: Vec<[f32; 3]>) -> Self {
        Self { points }
    }

    pub fn single(point: [f32; 3]) -> Self {
        Self {
            points: vec![point],
        }
    }

    /// Nearest squared Euclidean distance in `f64` (no `sqrt`, exact at large world coords).
    /// Returns `None` when `points` is empty.
    #[inline]
    pub fn nearest_distance_sq(&self, position: [f32; 3]) -> Option<f64> {
        let mut min_sq: Option<f64> = None;
        let px = f64::from(position[0]);
        let py = f64::from(position[1]);
        let pz = f64::from(position[2]);
        for point in &self.points {
            let dx = px - f64::from(point[0]);
            let dy = py - f64::from(point[1]);
            let dz = pz - f64::from(point[2]);
            let d2 = dx * dx + dy * dy + dz * dz;
            min_sq = Some(match min_sq {
                Some(best) if best <= d2 => best,
                _ => d2,
            });
        }
        min_sq
    }
}

/// Runtime per-rig animation LOD state, checkpointed for deterministic replay and telemetry.
#[derive(Component, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationLodState {
    pub tier: AnimationLodTier,
    pub stagger_offset: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_evaluated_tick: Option<u64>,
    #[serde(default)]
    pub evaluated_this_tick: bool,
    #[serde(default)]
    pub pose_evals_skipped: u64,
    #[serde(default)]
    pub ik_evals_skipped: u64,
}

/// Pure per-tick LOD evaluation result for a single rig.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnimationLodDecision {
    pub tier: AnimationLodTier,
    pub stagger_offset: u32,
    pub evaluate_pose: bool,
    pub evaluate_secondary_solvers: bool,
    pub tier_upgraded: bool,
}

impl AnimationLodDecision {
    /// Whether a clip step taken this tick must write its pose. The step that finishes a
    /// non-looping clip is the last one the rig takes, so every tier except `Frozen`
    /// (whose next upgrade re-poses) writes the final pose even off-cadence.
    #[inline]
    pub(crate) fn evaluates_step(&self, finished: bool) -> bool {
        self.evaluate_pose || (finished && self.tier != AnimationLodTier::Frozen)
    }

    /// Decision to record for a rig that was not re-posed because it is inactive. An upgrade
    /// keeps the previous tier, so the first active tick still sees it and re-poses.
    #[inline]
    pub(crate) fn hold_upgrade(self, previous: Option<&AnimationLodState>) -> Self {
        match previous {
            Some(previous) if self.tier_upgraded => Self {
                tier: previous.tier,
                tier_upgraded: false,
                ..self
            },
            _ => self,
        }
    }
}

/// Telemetry snapshot aggregated across all rigs with [`AnimationLodState`] in a world.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationLodSummary {
    pub full: u32,
    pub reduced: u32,
    pub distant: u32,
    pub frozen: u32,
    pub pose_evals_skipped: u64,
    pub ik_evals_skipped: u64,
}

/// Opt-in plugin registering `AnimationLod`, `AnimationLodState`, and `AnimationLodFocus`.
pub struct AnimationLodPlugin;

impl Plugin for AnimationLodPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        register(builder)
    }
}

/// Stable 32-bit FNV-1a hash of a rig entity UUID for deterministic cadence staggering.
#[inline]
pub fn fnv1a_stagger_hash(entity_id: &str) -> u32 {
    const FNV_OFFSET_BASIS: u32 = 0x811c_9dc5;
    const FNV_PRIME: u32 = 0x0100_0193;
    let mut hash = FNV_OFFSET_BASIS;
    for byte in entity_id.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

/// Returns `true` when `(tick + stagger) % interval == 0` without overflow.
#[inline]
pub const fn is_cadence_tick(tick: u64, stagger: u32, interval: u32) -> bool {
    if interval <= 1 {
        return true;
    }
    let m = interval as u64;
    ((tick % m) + ((stagger as u64) % m)).is_multiple_of(m)
}

#[inline]
fn sq_f64(value: f64) -> f64 {
    value * value
}

/// Select the LOD tier from squared distance in `f64` with optional hysteresis.
///
/// When `previous_tier` is `Some`, degrading across a boundary `T` requires
/// `dist_sq > (T + hysteresis)^2`, while upgrading back across `T` requires
/// `dist_sq <= (T - min(hysteresis, T / 2))^2`. Capping the upgrade margin at half the
/// threshold keeps higher tiers reachable when `hysteresis` is as large as `T`.
pub fn select_tier_with_hysteresis(
    lod: &AnimationLod,
    dist_sq: f64,
    previous_tier: Option<AnimationLodTier>,
) -> AnimationLodTier {
    let near = f64::from(lod.near_distance);
    let mid = f64::from(lod.mid_distance);
    let far = f64::from(lod.far_distance);
    let h = f64::from(lod.hysteresis);

    let up_near_sq = sq_f64(near + h);
    let up_mid_sq = sq_f64(mid + h);
    let up_far_sq = sq_f64(far + h);

    let down_near_sq = sq_f64(near - h.min(near * 0.5));
    let down_mid_sq = sq_f64(mid - h.min(mid * 0.5));
    let down_far_sq = sq_f64(far - h.min(far * 0.5));

    match previous_tier {
        None => {
            if dist_sq <= sq_f64(near) {
                AnimationLodTier::Full
            } else if dist_sq <= sq_f64(mid) {
                AnimationLodTier::Reduced
            } else if dist_sq <= sq_f64(far) {
                AnimationLodTier::Distant
            } else {
                AnimationLodTier::Frozen
            }
        }
        Some(AnimationLodTier::Full) => {
            if dist_sq <= up_near_sq {
                AnimationLodTier::Full
            } else if dist_sq <= up_mid_sq {
                AnimationLodTier::Reduced
            } else if dist_sq <= up_far_sq {
                AnimationLodTier::Distant
            } else {
                AnimationLodTier::Frozen
            }
        }
        Some(AnimationLodTier::Reduced) => {
            if dist_sq <= down_near_sq {
                AnimationLodTier::Full
            } else if dist_sq <= up_mid_sq {
                AnimationLodTier::Reduced
            } else if dist_sq <= up_far_sq {
                AnimationLodTier::Distant
            } else {
                AnimationLodTier::Frozen
            }
        }
        Some(AnimationLodTier::Distant) => {
            if dist_sq <= down_near_sq {
                AnimationLodTier::Full
            } else if dist_sq <= down_mid_sq {
                AnimationLodTier::Reduced
            } else if dist_sq <= up_far_sq {
                AnimationLodTier::Distant
            } else {
                AnimationLodTier::Frozen
            }
        }
        Some(AnimationLodTier::Frozen) => {
            if dist_sq <= down_near_sq {
                AnimationLodTier::Full
            } else if dist_sq <= down_mid_sq {
                AnimationLodTier::Reduced
            } else if dist_sq <= down_far_sq {
                AnimationLodTier::Distant
            } else {
                AnimationLodTier::Frozen
            }
        }
    }
}

/// Pure deterministic per-tick LOD evaluation for a single rig.
///
/// - Defaults to [`AnimationLodTier::Full`] when `focus` is absent or empty.
/// - Uses squared distance (`f64`) with hysteresis and FNV-1a UUID cadence staggering.
/// - Forces immediate pose evaluation whenever transitioning into a higher-detail tier.
pub fn evaluate_rig_lod(
    lod: &AnimationLod,
    rig_position: [f32; 3],
    focus: Option<&AnimationLodFocus>,
    previous_tier: Option<AnimationLodTier>,
    rig_id: &str,
    tick: u64,
) -> AnimationLodDecision {
    let stagger_offset = fnv1a_stagger_hash(rig_id);
    let tier = match focus.and_then(|f| f.nearest_distance_sq(rig_position)) {
        Some(dist_sq) => select_tier_with_hysteresis(lod, dist_sq, previous_tier),
        None => AnimationLodTier::Full,
    };
    let tier_upgraded = previous_tier.is_some_and(|prev| tier.is_higher_detail_than(prev));
    let evaluate_pose = if tier_upgraded {
        true
    } else {
        match tier {
            AnimationLodTier::Full => true,
            AnimationLodTier::Reduced => {
                is_cadence_tick(tick, stagger_offset, lod.mid_step_interval)
            }
            AnimationLodTier::Distant => {
                is_cadence_tick(tick, stagger_offset, lod.far_step_interval)
            }
            AnimationLodTier::Frozen => false,
        }
    };
    let evaluate_secondary_solvers = evaluate_pose && tier.secondary_solvers_enabled();
    AnimationLodDecision {
        tier,
        stagger_offset,
        evaluate_pose,
        evaluate_secondary_solvers,
        tier_upgraded,
    }
}

/// Build the updated [`AnimationLodState`] for a rig after applying its tick decision.
#[inline]
pub(crate) fn next_lod_state(
    previous: Option<&AnimationLodState>,
    decision: AnimationLodDecision,
    tick: u64,
    evaluated_pose: bool,
    skipped_pose: bool,
    skipped_secondary_solvers: bool,
) -> AnimationLodState {
    let prev_pose_skipped = previous.map_or(0, |s| s.pose_evals_skipped);
    let prev_ik_skipped = previous.map_or(0, |s| s.ik_evals_skipped);
    let pose_evals_skipped = if skipped_pose {
        prev_pose_skipped
            .saturating_add(1)
            .min(crate::SAFE_WIRE_U64_LIMIT)
    } else {
        prev_pose_skipped
    };
    let ik_evals_skipped = if skipped_secondary_solvers {
        prev_ik_skipped
            .saturating_add(1)
            .min(crate::SAFE_WIRE_U64_LIMIT)
    } else {
        prev_ik_skipped
    };
    let last_evaluated_tick = if evaluated_pose {
        Some(tick)
    } else {
        previous.and_then(|s| s.last_evaluated_tick)
    };
    AnimationLodState {
        tier: decision.tier,
        stagger_offset: decision.stagger_offset,
        last_evaluated_tick,
        evaluated_this_tick: evaluated_pose,
        pose_evals_skipped,
        ik_evals_skipped,
    }
}

/// Aggregate an [`AnimationLodSummary`] telemetry snapshot across all rigs in `world`.
pub fn summarize_animation_lod(world: &EngineWorld) -> AnimationLodSummary {
    let mut summary = AnimationLodSummary::default();
    if !world.has_component_type::<AnimationLodState>() {
        return summary;
    }
    for (_, state) in world.iter::<AnimationLodState>() {
        match state.tier {
            AnimationLodTier::Full => summary.full = summary.full.saturating_add(1),
            AnimationLodTier::Reduced => summary.reduced = summary.reduced.saturating_add(1),
            AnimationLodTier::Distant => summary.distant = summary.distant.saturating_add(1),
            AnimationLodTier::Frozen => summary.frozen = summary.frozen.saturating_add(1),
        }
        summary.pose_evals_skipped = summary
            .pose_evals_skipped
            .saturating_add(state.pose_evals_skipped);
        summary.ik_evals_skipped = summary
            .ik_evals_skipped
            .saturating_add(state.ik_evals_skipped);
    }
    summary
}

/// Returns `true` when `rig` currently has an [`AnimationLodState`] whose tier disables
/// secondary solvers (`Reduced`, `Distant`, or `Frozen`). Rigs without `AnimationLodState`
/// always return `Ok(false)`.
#[inline]
pub(crate) fn secondary_solvers_disabled<W: crate::world_read::AnimWorldRead>(
    world: &W,
    rig: &str,
) -> Result<bool, String> {
    if !world.has_component_type::<AnimationLodState>() {
        return Ok(false);
    }
    Ok(world
        .get::<AnimationLodState>(rig)?
        .is_some_and(|state| !state.tier.secondary_solvers_enabled()))
}

/// Same as [`secondary_solvers_disabled`], allowing callers that already computed the
/// current tick's tier (e.g., `rig::update_parallel` over `ReadWorld`) to supply it directly.
#[inline]
pub(crate) fn secondary_solvers_disabled_with_tier<W: crate::world_read::AnimWorldRead>(
    world: &W,
    rig: &str,
    tier_override: Option<AnimationLodTier>,
) -> Result<bool, String> {
    if let Some(tier) = tier_override {
        return Ok(!tier.secondary_solvers_enabled());
    }
    secondary_solvers_disabled(world, rig)
}

pub fn validate_animation_lod(lod: &AnimationLod) -> Result<(), String> {
    let valid_dist = |v: f32| v.is_finite() && (0.0..=MAX_LOD_DISTANCE).contains(&v);
    if !valid_dist(lod.near_distance)
        || !valid_dist(lod.mid_distance)
        || !valid_dist(lod.far_distance)
        || !valid_dist(lod.hysteresis)
    {
        return Err(
            "AnimationLod distances and hysteresis must be finite and within 0..=100000".into(),
        );
    }
    if lod.near_distance > lod.mid_distance || lod.mid_distance > lod.far_distance {
        return Err(
            "AnimationLod thresholds must satisfy near_distance <= mid_distance <= far_distance"
                .into(),
        );
    }
    if !(1..=MAX_STEP_INTERVAL).contains(&lod.mid_step_interval)
        || !(1..=MAX_STEP_INTERVAL).contains(&lod.far_step_interval)
        || lod.mid_step_interval > lod.far_step_interval
    {
        return Err(
            "AnimationLod step intervals must be in 1..=60 with mid_step_interval <= far_step_interval"
                .into(),
        );
    }
    Ok(())
}

pub fn validate_animation_lod_state(state: &AnimationLodState) -> Result<(), String> {
    if state.last_evaluated_tick.is_some_and(|t| t > MAX_TICK)
        || !crate::wire_u64(state.pose_evals_skipped)
        || !crate::wire_u64(state.ik_evals_skipped)
    {
        return Err("AnimationLodState tick/counters exceed deterministic wire bounds".into());
    }
    Ok(())
}

pub fn validate_animation_lod_focus(focus: &AnimationLodFocus) -> Result<(), String> {
    if focus.points.len() > MAX_FOCUS_POINTS {
        return Err(format!(
            "AnimationLodFocus supports at most {MAX_FOCUS_POINTS} focus points"
        ));
    }
    for point in &focus.points {
        if point
            .iter()
            .any(|v| !v.is_finite() || v.abs() > MAX_LOD_DISTANCE)
        {
            return Err(
                "AnimationLodFocus points must contain finite coordinates within +/-100000".into(),
            );
        }
    }
    Ok(())
}

pub fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if let Some(focus) = world.resource::<AnimationLodFocus>() {
        validate_animation_lod_focus(focus)?;
    }
    if world.has_component_type::<AnimationLod>() {
        for (handle, lod) in world.iter_handles::<AnimationLod>() {
            validate_animation_lod(lod)?;
            if world.get_by_handle::<crate::Rig>(handle).is_none() {
                return Err("AnimationLod requires a Rig component on the same entity".into());
            }
        }
    }
    if world.has_component_type::<AnimationLodState>() {
        for (handle, state) in world.iter_handles::<AnimationLodState>() {
            validate_animation_lod_state(state)?;
            if world.get_by_handle::<AnimationLod>(handle).is_none() {
                return Err(
                    "Orphan AnimationLodState requires AnimationLod on the same entity".into(),
                );
            }
        }
    }
    Ok(())
}

fn animation_lod_runtime_eligible(lod: &AnimationLod) -> bool {
    crate::wire_f32(lod.near_distance)
        && crate::wire_f32(lod.mid_distance)
        && crate::wire_f32(lod.far_distance)
        && crate::wire_f32(lod.hysteresis)
}

fn animation_lod_state_runtime_eligible(state: &AnimationLodState) -> bool {
    state.last_evaluated_tick.is_none_or(crate::wire_u64)
        && crate::wire_u64(state.pose_evals_skipped)
        && crate::wire_u64(state.ik_evals_skipped)
}

fn animation_lod_focus_runtime_eligible(focus: &AnimationLodFocus) -> bool {
    focus
        .points
        .iter()
        .flatten()
        .all(|&v| v.is_finite() && crate::wire_f32(v))
}

pub fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<AnimationLod>(
        ANIMATION_LOD,
        json!({
            "requires": [RIG],
            "description": "Opt-in deterministic distance-based animation LOD for skeletal rigs. Rigs without this component evaluate at full fidelity every tick.",
            "fields": {
                "near_distance": {"type": "number", "minimum": 0, "maximum": MAX_LOD_DISTANCE, "default": DEFAULT_NEAR_DISTANCE},
                "mid_distance": {"type": "number", "minimum": 0, "maximum": MAX_LOD_DISTANCE, "default": DEFAULT_MID_DISTANCE},
                "far_distance": {"type": "number", "minimum": 0, "maximum": MAX_LOD_DISTANCE, "default": DEFAULT_FAR_DISTANCE},
                "mid_step_interval": {"type": "integer", "minimum": 1, "maximum": MAX_STEP_INTERVAL, "default": DEFAULT_MID_STEP_INTERVAL},
                "far_step_interval": {"type": "integer", "minimum": 1, "maximum": MAX_STEP_INTERVAL, "default": DEFAULT_FAR_STEP_INTERVAL},
                "hysteresis": {"type": "number", "minimum": 0, "maximum": MAX_LOD_DISTANCE, "default": DEFAULT_HYSTERESIS}
            }
        }),
        validate_animation_lod,
    )?;
    builder.enable_runtime_component_validation::<AnimationLod>(
        ANIMATION_LOD,
        animation_lod_runtime_eligible,
    )?;
    builder.enable_runtime_component_hash::<AnimationLod>(ANIMATION_LOD)?;

    builder.register_component::<AnimationLodState>(
        ANIMATION_LOD_STATE,
        json!({
            "scope": "runtime",
            "requires": [ANIMATION_LOD],
            "description": "Deterministic runtime LOD tier, FNV-1a stagger offset, last evaluated tick, and skipped pose/IK counters.",
            "fields": {
                "tier": {"enum": ["full", "reduced", "distant", "frozen"]},
                "stagger_offset": {"type": "integer", "minimum": 0, "maximum": u32::MAX},
                "last_evaluated_tick": {"type": "integer_or_null", "minimum": 0, "maximum": MAX_TICK},
                "evaluated_this_tick": {"type": "boolean"},
                "pose_evals_skipped": {"type": "integer", "minimum": 0},
                "ik_evals_skipped": {"type": "integer", "minimum": 0}
            }
        }),
        validate_animation_lod_state,
    )?;
    builder.enable_runtime_component_validation::<AnimationLodState>(
        ANIMATION_LOD_STATE,
        animation_lod_state_runtime_eligible,
    )?;
    builder.enable_runtime_component_hash::<AnimationLodState>(ANIMATION_LOD_STATE)?;

    builder.register_resource(
        ANIMATION_LOD_FOCUS,
        AnimationLodFocus::default(),
        validate_animation_lod_focus,
    )?;
    builder.enable_runtime_resource_hash::<AnimationLodFocus>(
        ANIMATION_LOD_FOCUS,
        animation_lod_focus_runtime_eligible,
    )?;

    builder.model_registry_mut().register_scene_validator(
        "engine.animation_lod.scene@1",
        |scene| {
            let mut errors = Vec::new();
            for (id, entity) in &scene.entities {
                if entity.components.contains_key(ANIMATION_LOD)
                    && !entity.components.contains_key(RIG)
                {
                    errors.push(Diagnostic::new(
                        "animation_lod_rig_required",
                        format!("/entities/{id}/components/{ANIMATION_LOD}"),
                        "AnimationLod requires engine.rig@1 on the same entity",
                    ));
                }
            }
            errors
        },
    )?;
    builder
        .model_registry_mut()
        .declare_builtin_scene_validator_watch(
            "engine.animation_lod.scene@1",
            &[ANIMATION_LOD, RIG],
            &[],
            false,
            false,
        )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AnimationMarker, AnimationProperty, BodyEffector, FootPlant, FootPlantState, FullBodyIk,
        FullBodyIkState, JOINT, Joint, JointConstraint, JointConstraintKind, JointConstraintState,
        JointTrack, Keyframe, RIG, Rig, RigClip, RigState, TWO_BONE_IK, TwoBoneIk, TwoBoneIkState,
    };
    use engine_core::{EngineBuilder, SystemDescriptor, Transform};
    use std::collections::BTreeMap;

    fn make_walk_clips(duration_ticks: u32, looped: bool) -> BTreeMap<String, RigClip> {
        BTreeMap::from([(
            "walk".into(),
            RigClip {
                duration_ticks,
                looped,
                markers: vec![AnimationMarker {
                    tick: duration_ticks / 2,
                    name: "step".into(),
                }],
                tracks: vec![
                    JointTrack {
                        joint: "root".into(),
                        property: AnimationProperty::Translation,
                        keys: vec![
                            Keyframe {
                                tick: 0,
                                value: vec![0.0, 0.0, 0.0],
                            },
                            Keyframe {
                                tick: duration_ticks / 2,
                                value: vec![1.5, 0.5, -0.25],
                            },
                            Keyframe {
                                tick: duration_ticks,
                                value: vec![0.0, 0.0, 0.0],
                            },
                        ],
                    },
                    JointTrack {
                        joint: "mid".into(),
                        property: AnimationProperty::Rotation,
                        keys: vec![
                            Keyframe {
                                tick: 0,
                                value: vec![0.0, 0.0, 0.0, 1.0],
                            },
                            Keyframe {
                                tick: duration_ticks,
                                value: vec![
                                    0.0,
                                    std::f32::consts::FRAC_1_SQRT_2,
                                    0.0,
                                    std::f32::consts::FRAC_1_SQRT_2,
                                ],
                            },
                        ],
                    },
                    JointTrack {
                        joint: "tip".into(),
                        property: AnimationProperty::Scale,
                        keys: vec![
                            Keyframe {
                                tick: 0,
                                value: vec![1.0, 1.0, 1.0],
                            },
                            Keyframe {
                                tick: duration_ticks,
                                value: vec![1.25, 1.25, 1.25],
                            },
                        ],
                    },
                ],
            },
        )])
    }

    fn make_uuid(group: u16, idx: u32) -> String {
        format!("00000000-0000-4000-8000-{group:04x}{idx:08x}")
    }

    fn add_three_joint_rig(
        entities: &mut BTreeMap<String, engine_model::EntityDef>,
        idx: u32,
        position: [f32; 3],
        clips: &BTreeMap<String, RigClip>,
        lod: Option<AnimationLod>,
    ) -> (String, String, String, String) {
        let rig_id = make_uuid(0x1000, idx);
        let root_id = make_uuid(0x2000, idx);
        let mid_id = make_uuid(0x3000, idx);
        let tip_id = make_uuid(0x4000, idx);

        let mut rig_components = BTreeMap::from([
            (
                "engine.transform3d@1".into(),
                serde_json::to_value(Transform {
                    translation: position,
                    ..Default::default()
                })
                .unwrap(),
            ),
            (
                RIG.into(),
                serde_json::to_value(Rig {
                    autoplay: Some("walk".into()),
                    clips_asset: None,
                    clips: clips.clone().into(),
                })
                .unwrap(),
            ),
        ]);
        if let Some(lod) = lod {
            rig_components.insert(ANIMATION_LOD.into(), serde_json::to_value(lod).unwrap());
        }
        entities.insert(
            rig_id.clone(),
            engine_model::EntityDef {
                label: format!("rig_{idx}"),
                parent: None,
                components: rig_components,
            },
        );
        entities.insert(
            root_id.clone(),
            engine_model::EntityDef {
                label: format!("root_{idx}"),
                parent: Some(rig_id.clone()),
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        serde_json::to_value(Transform::default()).unwrap(),
                    ),
                    (
                        JOINT.into(),
                        serde_json::to_value(Joint {
                            rig: rig_id.clone(),
                            name: "root".into(),
                            rest: Transform::default(),
                        })
                        .unwrap(),
                    ),
                ]),
            },
        );
        entities.insert(
            mid_id.clone(),
            engine_model::EntityDef {
                label: format!("mid_{idx}"),
                parent: Some(root_id.clone()),
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        serde_json::to_value(Transform {
                            translation: [0.0, 1.0, 0.0],
                            ..Default::default()
                        })
                        .unwrap(),
                    ),
                    (
                        JOINT.into(),
                        serde_json::to_value(Joint {
                            rig: rig_id.clone(),
                            name: "mid".into(),
                            rest: Transform {
                                translation: [0.0, 1.0, 0.0],
                                ..Default::default()
                            },
                        })
                        .unwrap(),
                    ),
                ]),
            },
        );
        entities.insert(
            tip_id.clone(),
            engine_model::EntityDef {
                label: format!("tip_{idx}"),
                parent: Some(mid_id.clone()),
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        serde_json::to_value(Transform {
                            translation: [0.0, 1.0, 0.0],
                            ..Default::default()
                        })
                        .unwrap(),
                    ),
                    (
                        JOINT.into(),
                        serde_json::to_value(Joint {
                            rig: rig_id.clone(),
                            name: "tip".into(),
                            rest: Transform {
                                translation: [0.0, 1.0, 0.0],
                                ..Default::default()
                            },
                        })
                        .unwrap(),
                    ),
                ]),
            },
        );
        (rig_id, root_id, mid_id, tip_id)
    }

    fn make_builder(use_parallel_write_system: bool) -> EngineBuilder {
        let mut builder = EngineBuilder::new();
        crate::animation_observations::register(&mut builder).unwrap();
        crate::rig::register(&mut builder).unwrap();
        crate::ik::register(&mut builder).unwrap();
        crate::full_body_ik::register(&mut builder).unwrap();
        crate::foot_plant::register(&mut builder).unwrap();
        crate::pose_constraints::register(&mut builder).unwrap();
        register(&mut builder).unwrap();
        builder
            .add_startup_system(SystemDescriptor::new("rig.init"), crate::rig::initialize)
            .unwrap();
        if use_parallel_write_system {
            builder
                .add_parallel_write_system_when(
                    SystemDescriptor::new("rig.update")
                        .reads(engine_core::system_access::ENTITIES)
                        .reads(RIG)
                        .reads(JOINT)
                        .reads(ANIMATION_LOD)
                        .reads(ANIMATION_LOD_FOCUS)
                        .reads(TWO_BONE_IK)
                        .reads(crate::FULL_BODY_IK)
                        .reads(crate::FOOT_PLANT)
                        .reads(crate::FOOT_PLANT_SURFACE)
                        .reads(crate::JOINT_CONSTRAINT)
                        .writes(crate::ANIMATION_OBSERVATIONS)
                        .writes(crate::RIG_STATE)
                        .writes(ANIMATION_LOD_STATE)
                        .writes(crate::TWO_BONE_IK_STATE)
                        .writes(crate::FULL_BODY_IK_STATE)
                        .writes(crate::FOOT_PLANT_STATE)
                        .writes(crate::JOINT_CONSTRAINT_STATE)
                        .writes("engine.transform3d@1"),
                    |w, _| w.has_component_type::<Rig>(),
                    crate::rig::update_parallel,
                )
                .unwrap();
        } else {
            builder
                .add_system(SystemDescriptor::new("rig.update"), crate::rig::update)
                .unwrap();
        }
        builder
            .add_named_restore_validator("anim.lod.validate", |world| {
                crate::rig::validate_world(world)?;
                crate::ik::validate_world(world)?;
                validate_world(world)
            })
            .unwrap();
        builder
    }

    fn pose_bits(t: &Transform) -> ([u32; 3], [u32; 4], [u32; 3]) {
        (
            t.translation.map(f32::to_bits),
            t.rotation.map(f32::to_bits),
            t.scale.map(f32::to_bits),
        )
    }

    #[test]
    fn tier_selection_multi_focus_and_hysteresis_prevent_chatter() {
        let lod = AnimationLod::default(); // near=25, mid=60, far=120, h=2
        let rig_id = make_uuid(0x1000, 1);

        // Empty focus defaults to Tier 0 Full regardless of rig position.
        let empty = AnimationLodFocus::default();
        let d_empty = evaluate_rig_lod(&lod, [500.0, 0.0, 0.0], Some(&empty), None, &rig_id, 1);
        assert_eq!(d_empty.tier, AnimationLodTier::Full);
        assert!(d_empty.evaluate_pose);
        assert!(d_empty.evaluate_secondary_solvers);

        // Single focus at origin: verify all 4 tiers without prior state.
        let focus = AnimationLodFocus::single([0.0, 0.0, 0.0]);
        assert_eq!(
            evaluate_rig_lod(&lod, [25.0, 0.0, 0.0], Some(&focus), None, &rig_id, 0).tier,
            AnimationLodTier::Full
        );
        assert_eq!(
            evaluate_rig_lod(&lod, [25.01, 0.0, 0.0], Some(&focus), None, &rig_id, 0).tier,
            AnimationLodTier::Reduced
        );
        assert_eq!(
            evaluate_rig_lod(&lod, [60.0, 0.0, 0.0], Some(&focus), None, &rig_id, 0).tier,
            AnimationLodTier::Reduced
        );
        assert_eq!(
            evaluate_rig_lod(&lod, [60.01, 0.0, 0.0], Some(&focus), None, &rig_id, 0).tier,
            AnimationLodTier::Distant
        );
        assert_eq!(
            evaluate_rig_lod(&lod, [120.0, 0.0, 0.0], Some(&focus), None, &rig_id, 0).tier,
            AnimationLodTier::Distant
        );
        assert_eq!(
            evaluate_rig_lod(&lod, [120.01, 0.0, 0.0], Some(&focus), None, &rig_id, 0).tier,
            AnimationLodTier::Frozen
        );

        // Multiple focus points: nearest point wins (e.g., co-op player 2 is near the rig).
        let coop = AnimationLodFocus::new(vec![[0.0, 0.0, 0.0], [200.0, 0.0, 0.0]]);
        assert_eq!(
            evaluate_rig_lod(&lod, [190.0, 0.0, 0.0], Some(&coop), None, &rig_id, 0).tier,
            AnimationLodTier::Full
        );

        // Hysteresis prevents boundary chatter around near=25 +/- 2 => [23, 27].
        let mut tier = AnimationLodTier::Full;
        for &x in &[25.5_f32, 26.5, 24.5, 26.9, 25.1] {
            let d = evaluate_rig_lod(&lod, [x, 0.0, 0.0], Some(&focus), Some(tier), &rig_id, 1);
            assert_eq!(
                d.tier,
                AnimationLodTier::Full,
                "should hold Full inside hysteresis band at x={x}"
            );
            tier = d.tier;
        }
        // Crossing outward past near + h = 27 degrades to Reduced.
        let d_out = evaluate_rig_lod(
            &lod,
            [27.01, 0.0, 0.0],
            Some(&focus),
            Some(tier),
            &rig_id,
            2,
        );
        assert_eq!(d_out.tier, AnimationLodTier::Reduced);
        assert!(!d_out.tier_upgraded);
        tier = d_out.tier;

        // Oscillating back down to 23.01 stays Reduced (no chatter).
        for &x in &[26.0_f32, 25.0, 24.0, 23.01] {
            let d = evaluate_rig_lod(&lod, [x, 0.0, 0.0], Some(&focus), Some(tier), &rig_id, 3);
            assert_eq!(
                d.tier,
                AnimationLodTier::Reduced,
                "should hold Reduced inside hysteresis band at x={x}"
            );
            tier = d.tier;
        }
        // Crossing inward past near - h = 23 upgrades back to Full and forces immediate pose eval.
        let d_in = evaluate_rig_lod(
            &lod,
            [22.99, 0.0, 0.0],
            Some(&focus),
            Some(tier),
            &rig_id,
            4,
        );
        assert_eq!(d_in.tier, AnimationLodTier::Full);
        assert!(d_in.tier_upgraded);
        assert!(d_in.evaluate_pose);
        assert!(d_in.evaluate_secondary_solvers);

        // Direct jump Frozen -> Distant on an off-cadence tick still forces immediate pose eval.
        let mut off_cadence_tick = 0u64;
        let stagger = fnv1a_stagger_hash(&rig_id);
        while is_cadence_tick(off_cadence_tick, stagger, lod.far_step_interval) {
            off_cadence_tick += 1;
        }
        let d_approach = evaluate_rig_lod(
            &lod,
            [100.0, 0.0, 0.0],
            Some(&focus),
            Some(AnimationLodTier::Frozen),
            &rig_id,
            off_cadence_tick,
        );
        assert_eq!(d_approach.tier, AnimationLodTier::Distant);
        assert!(d_approach.tier_upgraded);
        assert!(
            d_approach.evaluate_pose,
            "upgrading Frozen -> Distant must evaluate pose immediately even off-cadence"
        );
        assert!(!d_approach.evaluate_secondary_solvers);
    }

    #[test]
    fn upgrade_margin_is_capped_at_half_the_threshold() {
        use AnimationLodTier::{Distant, Frozen, Full, Reduced};
        let select = |lod: &AnimationLod, distance: f64, previous| {
            select_tier_with_hysteresis(lod, distance * distance, Some(previous))
        };
        // Hysteresis above every threshold still leaves an upgrade distance.
        let small = AnimationLod {
            near_distance: 2.0,
            mid_distance: 4.0,
            far_distance: 6.0,
            hysteresis: 10.0,
            ..Default::default()
        };
        validate_animation_lod(&small).unwrap();
        for previous in [Reduced, Distant, Frozen] {
            assert_eq!(select(&small, 1.0, previous), Full);
        }
        assert_eq!(select(&small, 1.01, Reduced), Reduced);
        assert_eq!(select(&small, 2.0, Distant), Reduced);
        assert_eq!(select(&small, 2.01, Distant), Distant);
        assert_eq!(select(&small, 3.0, Frozen), Distant);
        assert_eq!(select(&small, 3.01, Frozen), Frozen);
        // Degrading still uses the whole margin.
        assert_eq!(select(&small, 12.0, Full), Full);
        assert_eq!(select(&small, 12.01, Full), Reduced);

        // The default margin equals this near distance.
        let near_two = AnimationLod {
            near_distance: 2.0,
            ..Default::default()
        };
        assert_eq!(select(&near_two, 1.0, Reduced), Full);

        // Up to half the threshold the boundary is exactly `(T - h)^2`.
        for (near, h) in [(25.0f32, 2.0f32), (25.0, 12.5), (0.3, 0.1), (4.0, 2.0)] {
            let lod = AnimationLod {
                near_distance: near,
                hysteresis: h,
                ..Default::default()
            };
            let boundary = sq_f64(f64::from(near) - f64::from(h));
            assert_eq!(
                select_tier_with_hysteresis(&lod, boundary, Some(Reduced)),
                Full
            );
            assert_eq!(
                select_tier_with_hysteresis(&lod, boundary.next_up(), Some(Reduced)),
                Reduced
            );
        }

        // A zero threshold keeps its meaning: Full only at the focus point itself.
        let zero = AnimationLod {
            near_distance: 0.0,
            ..Default::default()
        };
        assert_eq!(select(&zero, 0.0, Reduced), Full);
        assert_eq!(select(&zero, 1e-3, Reduced), Reduced);
    }

    #[test]
    fn staggering_distributes_reduced_and_distant_rigs_evenly_across_ticks() {
        let lod = AnimationLod::default(); // mid_step_interval=2, far_step_interval=4
        let focus = AnimationLodFocus::single([0.0, 0.0, 0.0]);
        let rig_count = 64u32;

        // Reduced tier (30 Hz, interval 2): over 2 ticks, every rig evaluates exactly once,
        // and each tick evaluates a balanced share of the 64 rigs.
        let mut reduced_per_tick = [0usize; 2];
        let mut reduced_per_rig = vec![0usize; rig_count as usize];
        for tick in 0..2u64 {
            for i in 0..rig_count {
                let id = make_uuid(0x1000, i + 1);
                let d = evaluate_rig_lod(
                    &lod,
                    [40.0, 0.0, 0.0],
                    Some(&focus),
                    Some(AnimationLodTier::Reduced),
                    &id,
                    tick,
                );
                assert_eq!(d.tier, AnimationLodTier::Reduced);
                if d.evaluate_pose {
                    reduced_per_tick[tick as usize] += 1;
                    reduced_per_rig[i as usize] += 1;
                }
            }
        }
        assert!(reduced_per_rig.iter().all(|&c| c == 1));
        assert_eq!(
            reduced_per_tick[0] + reduced_per_tick[1],
            rig_count as usize
        );
        assert!(
            reduced_per_tick[0] >= 24 && reduced_per_tick[1] >= 24,
            "Reduced stagger unbalanced: {reduced_per_tick:?}"
        );

        // Distant tier (15 Hz, interval 4): over 4 ticks, every rig evaluates exactly once,
        // and each tick evaluates a balanced share (~16) of the 64 rigs.
        let mut distant_per_tick = [0usize; 4];
        let mut distant_per_rig = vec![0usize; rig_count as usize];
        for tick in 0..4u64 {
            for i in 0..rig_count {
                let id = make_uuid(0x1000, i + 1);
                let d = evaluate_rig_lod(
                    &lod,
                    [90.0, 0.0, 0.0],
                    Some(&focus),
                    Some(AnimationLodTier::Distant),
                    &id,
                    tick,
                );
                assert_eq!(d.tier, AnimationLodTier::Distant);
                if d.evaluate_pose {
                    distant_per_tick[tick as usize] += 1;
                    distant_per_rig[i as usize] += 1;
                }
            }
        }
        assert!(distant_per_rig.iter().all(|&c| c == 1));
        assert_eq!(distant_per_tick.iter().sum::<usize>(), rig_count as usize);
        for (slot, &count) in distant_per_tick.iter().enumerate() {
            assert!(
                (10..=22).contains(&count),
                "Distant stagger slot {slot} unbalanced: {distant_per_tick:?}"
            );
        }
    }

    #[test]
    fn frozen_clock_matches_full_after_180_ticks_and_snaps_bit_exact_on_approach() {
        for use_parallel_write in [false, true] {
            let clips = make_walk_clips(30, true);
            let mut entities = BTreeMap::new();
            let (full_rig, full_root, full_mid, full_tip) = add_three_joint_rig(
                &mut entities,
                1,
                [5.0, 0.0, 0.0],
                &clips,
                Some(AnimationLod::default()),
            );
            let (frozen_rig, frozen_root, frozen_mid, frozen_tip) = add_three_joint_rig(
                &mut entities,
                2,
                [200.0, 0.0, 0.0],
                &clips,
                Some(AnimationLod::default()),
            );

            let mut engine = make_builder(use_parallel_write)
                .build(
                    engine_model::Scene {
                        schema_version: 1,
                        id: "11000000-0000-4000-8000-00000000b001".into(),
                        label: "frozen clock parity".into(),
                        entities,
                    },
                    42,
                )
                .unwrap();

            // Set focus at origin so rig 1 is Full and rig 2 is Frozen.
            engine = engine
                .edited_candidate(|world| {
                    *world.resource_mut::<AnimationLodFocus>().unwrap() =
                        AnimationLodFocus::single([0.0, 0.0, 0.0]);
                    Ok(())
                })
                .unwrap();

            let initial_frozen_root = engine
                .world()
                .get::<Transform>(&frozen_root)
                .unwrap()
                .clone();

            for _ in 0..180 {
                engine.step(Default::default()).unwrap();
            }

            // Clocks are 100% bit-identical after 180 ticks (6 full loops of 30 ticks).
            let full_state = engine.world().get::<RigState>(&full_rig).unwrap();
            let frozen_state = engine.world().get::<RigState>(&frozen_rig).unwrap();
            assert_eq!(full_state, frozen_state);
            assert_eq!(frozen_state.cycles, 6);
            assert_eq!(frozen_state.position_ticks, 0);

            // Frozen rig skipped all 180 pose evaluations and kept its initial joint transform untouched.
            let frozen_lod = engine
                .world()
                .get::<AnimationLodState>(&frozen_rig)
                .unwrap();
            assert_eq!(frozen_lod.tier, AnimationLodTier::Frozen);
            assert_eq!(frozen_lod.pose_evals_skipped, 180);
            assert_eq!(
                engine.world().get::<Transform>(&frozen_root).unwrap(),
                &initial_frozen_root
            );

            // Advance 7 more ticks so both rigs are mid-clip (non-rest pose), still Frozen vs Full.
            for _ in 0..7 {
                engine.step(Default::default()).unwrap();
            }
            assert_ne!(
                pose_bits(engine.world().get::<Transform>(&full_root).unwrap()),
                pose_bits(engine.world().get::<Transform>(&frozen_root).unwrap()),
                "frozen joint should still hold stale pose before approach"
            );

            // Move the Frozen rig into Full range and step 1 tick: it must immediately evaluate
            // and match the always-Full rig bit-for-bit!
            engine = engine
                .edited_candidate(|world| {
                    world.get_mut::<Transform>(&frozen_rig).unwrap().translation = [5.0, 0.0, 0.0];
                    Ok(())
                })
                .unwrap();
            engine.step(Default::default()).unwrap();

            assert_eq!(
                engine
                    .world()
                    .get::<AnimationLodState>(&frozen_rig)
                    .unwrap()
                    .tier,
                AnimationLodTier::Full
            );
            assert_eq!(
                engine.world().get::<RigState>(&full_rig).unwrap(),
                engine.world().get::<RigState>(&frozen_rig).unwrap()
            );
            for (a, b) in [
                (&full_root, &frozen_root),
                (&full_mid, &frozen_mid),
                (&full_tip, &frozen_tip),
            ] {
                assert_eq!(
                    pose_bits(engine.world().get::<Transform>(a).unwrap()),
                    pose_bits(engine.world().get::<Transform>(b).unwrap()),
                    "mode parallel_write={use_parallel_write}: joint {b} must match always-Full rig bit-exact on approach"
                );
            }
        }
    }

    #[test]
    fn secondary_solvers_skipped_below_full_and_active_at_full_and_opt_out_untouched() {
        let clips = make_walk_clips(20, true);
        let mut entities = BTreeMap::new();

        // Rig 1: Opt-in AnimationLod with TwoBoneIk + FootPlant + JointConstraint (tip).
        let (lod_rig, lod_root, lod_mid, lod_tip) = add_three_joint_rig(
            &mut entities,
            1,
            [40.0, 0.0, 0.0], // Reduced tier relative to [0, 0, 0]
            &clips,
            Some(AnimationLod::default()),
        );
        // Rig 2: Opt-out (NO AnimationLod) at the exact same far distance with TwoBoneIk!
        let (opt_out_rig, opt_out_root, opt_out_mid, opt_out_tip) =
            add_three_joint_rig(&mut entities, 2, [200.0, 0.0, 0.0], &clips, None);
        // Rig 3: Opt-in AnimationLod with FullBodyIk (exclusive with TwoBoneIk).
        let (fb_rig, fb_root, fb_mid, fb_tip) = add_three_joint_rig(
            &mut entities,
            3,
            [40.0, 0.0, 0.0],
            &clips,
            Some(AnimationLod::default()),
        );

        let target_id = make_uuid(0x5000, 1);
        let pole_id = make_uuid(0x5000, 2);
        let ik_lod_id = make_uuid(0x6000, 1);
        let constraint_lod_id = make_uuid(0x6000, 2);
        let ik_opt_out_id = make_uuid(0x6000, 3);
        let fb_ik_id = make_uuid(0x6000, 4);

        entities.insert(
            target_id.clone(),
            engine_model::EntityDef {
                label: "ik_target".into(),
                parent: None,
                components: BTreeMap::from([(
                    "engine.transform3d@1".into(),
                    serde_json::to_value(Transform {
                        translation: [1.0, 1.0, 0.5],
                        ..Default::default()
                    })
                    .unwrap(),
                )]),
            },
        );
        entities.insert(
            pole_id.clone(),
            engine_model::EntityDef {
                label: "ik_pole".into(),
                parent: None,
                components: BTreeMap::from([(
                    "engine.transform3d@1".into(),
                    serde_json::to_value(Transform {
                        translation: [0.0, 1.0, 2.0],
                        ..Default::default()
                    })
                    .unwrap(),
                )]),
            },
        );
        entities.insert(
            ik_lod_id.clone(),
            engine_model::EntityDef {
                label: "two_bone_lod".into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        TWO_BONE_IK.into(),
                        serde_json::to_value(TwoBoneIk {
                            rig: lod_rig.clone(),
                            root_joint: lod_root.clone(),
                            middle_joint: lod_mid.clone(),
                            tip_joint: lod_tip.clone(),
                            target: target_id.clone(),
                            pole: pole_id.clone(),
                            weight: 1.0,
                            enabled: true,
                        })
                        .unwrap(),
                    ),
                    (
                        crate::FOOT_PLANT.into(),
                        serde_json::to_value(FootPlant {
                            tracking: false,
                            contact: Some([41.0, 0.0, 0.5]),
                            generation: 1,
                            blend_ticks: 0,
                        })
                        .unwrap(),
                    ),
                ]),
            },
        );
        entities.insert(
            constraint_lod_id.clone(),
            engine_model::EntityDef {
                label: "constraint_lod".into(),
                parent: None,
                components: BTreeMap::from([(
                    crate::JOINT_CONSTRAINT.into(),
                    serde_json::to_value(JointConstraint {
                        rig: lod_rig.clone(),
                        joint: lod_tip.clone(),
                        order: 0,
                        kind: JointConstraintKind::Aim {
                            target: target_id.clone(),
                            axis: [0.0, 1.0, 0.0],
                        },
                        weight: 1.0,
                        enabled: true,
                    })
                    .unwrap(),
                )]),
            },
        );
        entities.insert(
            ik_opt_out_id.clone(),
            engine_model::EntityDef {
                label: "two_bone_opt_out".into(),
                parent: None,
                components: BTreeMap::from([(
                    TWO_BONE_IK.into(),
                    serde_json::to_value(TwoBoneIk {
                        rig: opt_out_rig.clone(),
                        root_joint: opt_out_root,
                        middle_joint: opt_out_mid,
                        tip_joint: opt_out_tip,
                        target: target_id.clone(),
                        pole: pole_id,
                        weight: 1.0,
                        enabled: true,
                    })
                    .unwrap(),
                )]),
            },
        );
        entities.insert(
            fb_ik_id.clone(),
            engine_model::EntityDef {
                label: "full_body_lod".into(),
                parent: None,
                components: BTreeMap::from([(
                    crate::FULL_BODY_IK.into(),
                    serde_json::to_value(FullBodyIk {
                        rig: fb_rig.clone(),
                        root_joint: fb_root.clone(),
                        effectors: vec![BodyEffector {
                            chain: vec![fb_root, fb_mid, fb_tip],
                            target: target_id,
                            weight: 1.0,
                        }],
                        iterations: 4,
                        max_root_offset: 0.25,
                        enabled: true,
                    })
                    .unwrap(),
                )]),
            },
        );

        let mut engine = make_builder(false)
            .build(
                engine_model::Scene {
                    schema_version: 1,
                    id: "11000000-0000-4000-8000-00000000b002".into(),
                    label: "secondary solver lod test".into(),
                    entities,
                },
                9,
            )
            .unwrap();

        // Set focus at [0, 0, 0] before stepping.
        engine = engine
            .edited_candidate(|world| {
                *world.resource_mut::<AnimationLodFocus>().unwrap() =
                    AnimationLodFocus::single([0.0, 0.0, 0.0]);
                Ok(())
            })
            .unwrap();

        let startup_ik_tick = engine
            .world()
            .get::<TwoBoneIkState>(&ik_lod_id)
            .unwrap()
            .sampled_tick;
        let startup_fb_tick = engine
            .world()
            .get::<FullBodyIkState>(&fb_ik_id)
            .unwrap()
            .sampled_tick;

        // Step 6 ticks while lod_rig and fb_rig are at Reduced (distance 40).
        for _ in 0..6 {
            engine.step(Default::default()).unwrap();
        }

        // Secondary solvers MUST be skipped for Reduced rigs (sampled_tick did not advance).
        assert_eq!(
            engine
                .world()
                .get::<AnimationLodState>(&lod_rig)
                .unwrap()
                .tier,
            AnimationLodTier::Reduced
        );
        assert_eq!(
            engine
                .world()
                .get::<AnimationLodState>(&lod_rig)
                .unwrap()
                .ik_evals_skipped,
            6
        );
        assert_eq!(
            engine
                .world()
                .get::<TwoBoneIkState>(&ik_lod_id)
                .unwrap()
                .sampled_tick,
            startup_ik_tick
        );
        assert_eq!(
            engine
                .world()
                .get::<FootPlantState>(&ik_lod_id)
                .unwrap()
                .sampled_tick,
            startup_ik_tick
        );
        assert_eq!(
            engine
                .world()
                .get::<JointConstraintState>(&constraint_lod_id)
                .unwrap()
                .sampled_tick,
            startup_ik_tick
        );
        assert_eq!(
            engine
                .world()
                .get::<FullBodyIkState>(&fb_ik_id)
                .unwrap()
                .sampled_tick,
            startup_fb_tick
        );

        // Opt-out rig (no AnimationLod) at distance 200 STILL evaluates IK every tick!
        // Steps run at 0-indexed world ticks 0..=5, so the 6th step samples at tick 5.
        assert_eq!(
            engine
                .world()
                .get::<TwoBoneIkState>(&ik_opt_out_id)
                .unwrap()
                .sampled_tick,
            5
        );

        // Checkpoint & restore validation passes cleanly while rigs are at Reduced tier.
        let cp_reduced = engine.checkpoint().unwrap();
        assert!(!cp_reduced.checksum.is_empty());

        // Move lod_rig and fb_rig into Full range (distance 10) and step 1 tick (world tick 6):
        // all secondary solvers must immediately resume!
        engine = engine
            .edited_candidate(|world| {
                world.get_mut::<Transform>(&lod_rig).unwrap().translation = [10.0, 0.0, 0.0];
                world.get_mut::<Transform>(&fb_rig).unwrap().translation = [10.0, 0.0, 0.0];
                Ok(())
            })
            .unwrap();
        engine.step(Default::default()).unwrap();

        assert_eq!(
            engine
                .world()
                .get::<AnimationLodState>(&lod_rig)
                .unwrap()
                .tier,
            AnimationLodTier::Full
        );
        assert_eq!(
            engine
                .world()
                .get::<TwoBoneIkState>(&ik_lod_id)
                .unwrap()
                .sampled_tick,
            6
        );
        assert_eq!(
            engine
                .world()
                .get::<FootPlantState>(&ik_lod_id)
                .unwrap()
                .sampled_tick,
            6
        );
        assert_eq!(
            engine
                .world()
                .get::<JointConstraintState>(&constraint_lod_id)
                .unwrap()
                .sampled_tick,
            6
        );
        assert_eq!(
            engine
                .world()
                .get::<FullBodyIkState>(&fb_ik_id)
                .unwrap()
                .sampled_tick,
            6
        );
        // Restore validation passes at Full tier too.
        let cp_full = engine.checkpoint().unwrap();
        assert!(!cp_full.checksum.is_empty());
    }

    #[test]
    fn multi_rig_crowd_reduces_writes_and_evals_with_deterministic_state_hash() {
        // 1. 64-rig pure LOD crowd across all 4 tiers (16 per tier) over 60 ticks.
        let lod = AnimationLod::default();
        let focus = AnimationLodFocus::single([0.0, 0.0, 0.0]);
        let mut tiers = [None; 64];
        let mut total_evals = 0u64;
        let mut total_skipped = 0u64;
        let mut tier_counts = [0u32; 4];
        for tick in 0..60u64 {
            for (i, prev) in tiers.iter_mut().enumerate() {
                let x = match i % 4 {
                    0 => 10.0,  // Full
                    1 => 40.0,  // Reduced (30 Hz)
                    2 => 90.0,  // Distant (15 Hz)
                    _ => 180.0, // Frozen (0 Hz)
                };
                let id = make_uuid(0x1000, i as u32 + 1);
                let d = evaluate_rig_lod(&lod, [x, 0.0, 0.0], Some(&focus), *prev, &id, tick);
                *prev = Some(d.tier);
                if d.evaluate_pose {
                    total_evals += 1;
                } else {
                    total_skipped += 1;
                }
                if tick == 59 {
                    tier_counts[d.tier as usize] += 1;
                }
            }
        }
        assert_eq!(tier_counts, [16, 16, 16, 16]);
        // 64 always-Full rigs over 60 ticks = 3,840 evals.
        // With LOD: 16*60 + 16*30 + 16*15 + 16*0 = 1,680 evals (2,160 skipped = 56.25% reduction).
        assert_eq!(total_evals, 1_680);
        assert_eq!(total_skipped, 2_160);

        // 2. Full EngineWorld 32-rig crowd (max scene capacity: 8 Full, 8 Reduced, 8 Distant,
        // 8 Frozen, 3 joints each = 96 joints) measuring actual Transform writes via change
        // tracking AND verifying 100% deterministic state_hash across repeated runs and
        // serial vs parallel-write execution modes.
        let run_crowd = |enable_lod: bool,
                         use_parallel_write: bool,
                         track_changes: bool|
         -> (String, usize, AnimationLodSummary) {
            let clips = make_walk_clips(24, true);
            let mut entities = BTreeMap::new();
            let mut joint_ids = std::collections::BTreeSet::new();
            for i in 0..32u32 {
                let x = match i % 4 {
                    0 => 10.0,  // Full
                    1 => 40.0,  // Reduced
                    2 => 90.0,  // Distant
                    _ => 180.0, // Frozen
                };
                let (_, root_id, mid_id, tip_id) = add_three_joint_rig(
                    &mut entities,
                    i + 1,
                    [x, 0.0, 0.0],
                    &clips,
                    enable_lod.then(AnimationLod::default),
                );
                joint_ids.insert(root_id);
                joint_ids.insert(mid_id);
                joint_ids.insert(tip_id);
            }

            let mut builder = make_builder(use_parallel_write);
            if track_changes {
                builder
                    .add_plugin(engine_core::change_tracking::ChangeTrackingPlugin::default())
                    .unwrap();
            }
            let mut engine = builder
                .build(
                    engine_model::Scene {
                        schema_version: 1,
                        id: "11000000-0000-4000-8000-00000000b003".into(),
                        label: "crowd lod determinism".into(),
                        entities,
                    },
                    77,
                )
                .unwrap();

            engine = engine
                .edited_candidate(|world| {
                    *world.resource_mut::<AnimationLodFocus>().unwrap() =
                        AnimationLodFocus::single([0.0, 0.0, 0.0]);
                    Ok(())
                })
                .unwrap();

            let mut joint_transform_writes = 0usize;
            for _ in 0..40 {
                let before = track_changes.then(|| engine.world().observe_changes().unwrap());
                engine.step(Default::default()).unwrap();
                if let Some(before) = before {
                    let batch = engine.world().changes_after(&before).unwrap();
                    for record in &batch.records {
                        if let engine_core::change_tracking::ChangeKind::ComponentChanged {
                            component,
                        } = &record.change
                            && component == "engine.transform3d@1"
                            && record
                                .entity_id
                                .as_deref()
                                .is_some_and(|id| joint_ids.contains(id))
                        {
                            joint_transform_writes += 1;
                        }
                    }
                }
            }

            let summary = summarize_animation_lod(engine.world());
            let hash = engine.state_hash().unwrap();
            (hash, joint_transform_writes, summary)
        };

        // Measure exact joint Transform writes via ChangeTrackingPlugin.
        let (_, full_writes, _) = run_crowd(false, false, true);
        let (tracked_hash_a, lod_writes_a, summary_a) = run_crowd(true, false, true);
        let (tracked_hash_b, lod_writes_b, summary_b) = run_crowd(true, false, true);
        let (_, lod_writes_par, summary_par) = run_crowd(true, true, true);
        assert_eq!(tracked_hash_a, tracked_hash_b);
        assert_eq!(lod_writes_a, lod_writes_b);
        assert_eq!(lod_writes_a, lod_writes_par);
        assert_eq!(summary_a, summary_b);
        assert_eq!(summary_a, summary_par);

        // Verify 100% bit-exact state_hash determinism across repeated runs AND serial vs
        // parallel-write execution modes (without journal write-order differences).
        let (full_hash, _, _) = run_crowd(false, false, false);
        let (lod_hash_a, _, _) = run_crowd(true, false, false);
        let (lod_hash_b, _, _) = run_crowd(true, false, false);
        let (lod_hash_par, _, _) = run_crowd(true, true, false);
        assert_eq!(lod_hash_a, lod_hash_b);
        assert_eq!(lod_hash_a, lod_hash_par);
        assert_ne!(full_hash, lod_hash_a);

        // Tier breakdown: 8 rigs in each of Full, Reduced, Distant, Frozen.
        assert_eq!(summary_a.full, 8);
        assert_eq!(summary_a.reduced, 8);
        assert_eq!(summary_a.distant, 8);
        assert_eq!(summary_a.frozen, 8);
        // Skipped pose evals over 40 ticks: 8*0 + 8*20 + 8*30 + 8*40 = 720.
        assert_eq!(summary_a.pose_evals_skipped, 720);

        // Joint Transform writes: Full = 32 * 3 * 40 = 3,840; LOD = (32*40 - 720) * 3 = 1,680!
        assert_eq!(full_writes, 32 * 3 * 40);
        assert_eq!(lod_writes_a, (32 * 40 - 720) * 3);
        assert!(lod_writes_a * 2 < full_writes);
    }

    fn focused_engine(
        use_parallel_write: bool,
        entities: BTreeMap<String, engine_model::EntityDef>,
    ) -> engine_core::Engine {
        let mut builder = make_builder(use_parallel_write);
        builder
            .add_plugin(engine_core::activation::ActivationPlugin)
            .unwrap();
        builder
            .build(
                engine_model::Scene {
                    schema_version: 1,
                    id: "11000000-0000-4000-8000-00000000b004".into(),
                    label: "lod transitions".into(),
                    entities,
                },
                5,
            )
            .unwrap()
            .edited_candidate(|world| {
                *world.resource_mut::<AnimationLodFocus>().unwrap() =
                    AnimationLodFocus::single([0.0, 0.0, 0.0]);
                Ok(())
            })
            .unwrap()
    }

    /// Full, Reduced, Distant and Frozen rigs playing the same clip.
    fn four_tier_rigs(
        clips: &BTreeMap<String, RigClip>,
    ) -> (BTreeMap<String, engine_model::EntityDef>, Vec<[String; 4]>) {
        let mut entities = BTreeMap::new();
        let rigs = [10.0, 40.0, 90.0, 200.0]
            .into_iter()
            .enumerate()
            .map(|(i, x)| {
                let (rig, root, mid, tip) = add_three_joint_rig(
                    &mut entities,
                    i as u32 + 1,
                    [x, 0.0, 0.0],
                    clips,
                    Some(AnimationLod::default()),
                );
                [rig, root, mid, tip]
            })
            .collect();
        (entities, rigs)
    }

    fn joint_bits(
        engine: &engine_core::Engine,
        rig: &[String; 4],
    ) -> Vec<([u32; 3], [u32; 4], [u32; 3])> {
        rig[1..]
            .iter()
            .map(|id| pose_bits(engine.world().get::<Transform>(id).unwrap()))
            .collect()
    }

    #[test]
    fn finishing_clip_writes_its_final_pose_off_cadence() {
        // Consecutive durations cover every cadence phase of both intervals.
        for duration in 5..=8u32 {
            let clips = make_walk_clips(duration, false);
            let mut hashes = Vec::new();
            for use_parallel_write in [false, true] {
                let (entities, rigs) = four_tier_rigs(&clips);
                let mut engine = focused_engine(use_parallel_write, entities);
                let initial = joint_bits(&engine, &rigs[3]);
                for _ in 0..duration + 5 {
                    engine.step(Default::default()).unwrap();
                }
                let expected = joint_bits(&engine, &rigs[0]);
                for rig in &rigs[1..3] {
                    assert!(!engine.world().get::<RigState>(&rig[0]).unwrap().playing);
                    assert_eq!(
                        joint_bits(&engine, rig),
                        expected,
                        "duration={duration} parallel_write={use_parallel_write}"
                    );
                    let lod = engine.world().get::<AnimationLodState>(&rig[0]).unwrap();
                    assert_eq!(lod.last_evaluated_tick, Some(u64::from(duration) - 1));
                    // Every tick before the finishing one follows the cadence.
                    let interval = if lod.tier == AnimationLodTier::Reduced {
                        2
                    } else {
                        4
                    };
                    let skipped = (0..u64::from(duration) - 1)
                        .filter(|&tick| !is_cadence_tick(tick, lod.stagger_offset, interval))
                        .count() as u64;
                    assert_eq!(lod.pose_evals_skipped, skipped);
                }
                // Frozen still writes nothing; its next upgrade re-poses.
                assert_eq!(joint_bits(&engine, &rigs[3]), initial);
                let frozen = engine
                    .world()
                    .get::<AnimationLodState>(&rigs[3][0])
                    .unwrap();
                assert_eq!(frozen.pose_evals_skipped, u64::from(duration));
                hashes.push(engine.state_hash().unwrap());
            }
            assert_eq!(hashes[0], hashes[1]);
        }
    }

    #[test]
    fn pausing_off_cadence_writes_the_paused_pose() {
        let clips = make_walk_clips(30, true);
        for steps in 5..=8 {
            let (entities, rigs) = four_tier_rigs(&clips);
            let mut engine = focused_engine(false, entities);
            let initial = joint_bits(&engine, &rigs[3]);
            for _ in 0..steps {
                engine.step(Default::default()).unwrap();
            }
            engine = engine
                .edited_candidate(|world| {
                    for rig in &rigs {
                        crate::pause_rig(world, &rig[0])?;
                    }
                    Ok(())
                })
                .unwrap();
            engine.step(Default::default()).unwrap();
            let expected = joint_bits(&engine, &rigs[0]);
            assert_eq!(joint_bits(&engine, &rigs[1]), expected, "steps={steps}");
            assert_eq!(joint_bits(&engine, &rigs[2]), expected, "steps={steps}");
            assert_eq!(joint_bits(&engine, &rigs[3]), initial);
        }
    }

    /// One rig at `x` whose chain is driven by a two-bone IK modifier.
    /// Returns the engine, the rig with its joints, and the modifier entity.
    fn ik_engine(
        use_parallel_write: bool,
        x: f32,
        clips: &BTreeMap<String, RigClip>,
        foot: Option<FootPlant>,
    ) -> (engine_core::Engine, [String; 4], String) {
        let mut entities = BTreeMap::new();
        let (rig, root, mid, tip) = add_three_joint_rig(
            &mut entities,
            1,
            [x, 0.0, 0.0],
            clips,
            Some(AnimationLod::default()),
        );
        let target = make_uuid(0x5000, 1);
        let pole = make_uuid(0x5000, 2);
        for (id, translation) in [(&target, [11.0, 1.0, 0.5]), (&pole, [10.0, 1.0, 2.0])] {
            entities.insert(
                id.clone(),
                engine_model::EntityDef {
                    label: format!("point_{id}"),
                    parent: None,
                    components: BTreeMap::from([(
                        "engine.transform3d@1".into(),
                        serde_json::to_value(Transform {
                            translation,
                            ..Default::default()
                        })
                        .unwrap(),
                    )]),
                },
            );
        }
        let modifier = make_uuid(0x6000, 1);
        let mut components = BTreeMap::from([(
            TWO_BONE_IK.into(),
            serde_json::to_value(TwoBoneIk {
                rig: rig.clone(),
                root_joint: root.clone(),
                middle_joint: mid.clone(),
                tip_joint: tip.clone(),
                target,
                pole,
                weight: 1.0,
                enabled: true,
            })
            .unwrap(),
        )]);
        if let Some(foot) = foot {
            components.insert(
                crate::FOOT_PLANT.into(),
                serde_json::to_value(foot).unwrap(),
            );
        }
        entities.insert(
            modifier.clone(),
            engine_model::EntityDef {
                label: "modifier".into(),
                parent: None,
                components,
            },
        );
        (
            focused_engine(use_parallel_write, entities),
            [rig, root, mid, tip],
            modifier,
        )
    }

    fn move_rig(engine: &engine_core::Engine, rig: &str, x: f32) -> engine_core::Engine {
        engine
            .edited_candidate(|world| {
                world.get_mut::<Transform>(rig).unwrap().translation[0] = x;
                Ok(())
            })
            .unwrap()
    }

    fn restored(engine: &engine_core::Engine) -> engine_core::Engine {
        let hash = engine.state_hash().unwrap();
        let restored = engine
            .restored_candidate(engine.checkpoint().unwrap())
            .unwrap();
        assert_eq!(restored.state_hash().unwrap(), hash);
        restored
    }

    #[test]
    fn upgrade_while_inactive_re_poses_on_first_active_tick() {
        let clips = make_walk_clips(20, true);
        for playing in [false, true] {
            let mut hashes = Vec::new();
            for use_parallel_write in [false, true] {
                let run = |deactivate: bool| {
                    let (mut engine, rig, modifier) =
                        ik_engine(use_parallel_write, 40.0, &clips, None);
                    for _ in 0..5 {
                        engine.step(Default::default()).unwrap();
                    }
                    if !playing {
                        engine = engine
                            .edited_candidate(|world| crate::pause_rig(world, &rig[0]))
                            .unwrap();
                    }
                    if deactivate {
                        engine = engine
                            .edited_candidate(|world| world.set_entity_active(&rig[0], false))
                            .unwrap();
                        engine = move_rig(&engine, &rig[0], 10.0);
                        for _ in 0..3 {
                            engine.step(Default::default()).unwrap();
                            engine = restored(&engine);
                            // The joints still hold the Reduced pose, so the tier must too.
                            assert_eq!(
                                engine
                                    .world()
                                    .get::<AnimationLodState>(&rig[0])
                                    .unwrap()
                                    .tier,
                                AnimationLodTier::Reduced
                            );
                        }
                        engine = engine
                            .edited_candidate(|world| world.set_entity_active(&rig[0], true))
                            .unwrap();
                    } else {
                        engine = move_rig(&engine, &rig[0], 10.0);
                    }
                    let tick = engine.world().tick();
                    engine.step(Default::default()).unwrap();
                    let world = engine.world();
                    let lod = world.get::<AnimationLodState>(&rig[0]).unwrap();
                    assert_eq!(lod.tier, AnimationLodTier::Full);
                    assert_eq!(lod.last_evaluated_tick, Some(tick));
                    assert_eq!(
                        world.get::<TwoBoneIkState>(&modifier).unwrap().sampled_tick,
                        tick
                    );
                    engine = restored(&engine);
                    (joint_bits(&engine, &rig), engine.state_hash().unwrap())
                };
                let (pose, hash) = run(true);
                assert_eq!(pose, run(false).0);
                hashes.push(hash);
            }
            assert_eq!(hashes[0], hashes[1]);
        }
    }

    fn set_contact(
        engine: &engine_core::Engine,
        modifier: &str,
        contact: [f32; 3],
    ) -> engine_core::Engine {
        engine
            .edited_candidate(|world| {
                world.get_mut::<FootPlant>(modifier).unwrap().contact = Some(contact);
                Ok(())
            })
            .unwrap()
    }

    #[test]
    fn foot_plant_reacquires_after_lod_but_survives_a_pause() {
        let clips = make_walk_clips(20, true);
        let old = [10.5, 0.5, 0.25];
        let new = [10.25, 0.75, -0.5];
        let foot = FootPlant {
            tracking: false,
            contact: Some(old),
            generation: 0,
            blend_ticks: 4,
        };
        for paused in [false, true] {
            let mut hashes = Vec::new();
            for use_parallel_write in [false, true] {
                let (mut engine, rig, modifier) =
                    ik_engine(use_parallel_write, 10.0, &clips, Some(foot.clone()));
                for _ in 0..6 {
                    engine.step(Default::default()).unwrap();
                }
                let planted = |engine: &engine_core::Engine| {
                    let state = engine.world().get::<FootPlantState>(&modifier).unwrap();
                    (state.anchor_world, state.blend_position)
                };
                assert_eq!(planted(&engine), (Some(old), 4));

                // A paused Full rig keeps its lock: resuming does not capture the new contact.
                engine = engine
                    .edited_candidate(|world| crate::pause_rig(world, &rig[0]))
                    .unwrap();
                engine = set_contact(&engine, &modifier, new);
                for _ in 0..3 {
                    engine.step(Default::default()).unwrap();
                }
                engine = restored(&engine)
                    .edited_candidate(|world| crate::resume_rig(world, &rig[0]))
                    .unwrap();
                engine.step(Default::default()).unwrap();
                assert_eq!(planted(&engine), (Some(old), 4));

                // A LOD round trip while stopped re-solves the same sample.
                engine = engine
                    .edited_candidate(|world| crate::pause_rig(world, &rig[0]))
                    .unwrap();
                for x in [40.0, 10.0] {
                    engine = move_rig(&engine, &rig[0], x);
                    for _ in 0..2 {
                        engine.step(Default::default()).unwrap();
                    }
                }
                engine = restored(&engine)
                    .edited_candidate(|world| crate::resume_rig(world, &rig[0]))
                    .unwrap();
                engine.step(Default::default()).unwrap();
                assert_eq!(planted(&engine), (Some(old), 4));

                // While playing below Full the contact is not sampled, so returning reacquires.
                engine = move_rig(&engine, &rig[0], 40.0);
                for _ in 0..3 {
                    engine.step(Default::default()).unwrap();
                }
                engine = restored(&engine);
                if paused {
                    engine = engine
                        .edited_candidate(|world| crate::pause_rig(world, &rig[0]))
                        .unwrap();
                }
                engine = move_rig(&engine, &rig[0], 10.0);
                engine.step(Default::default()).unwrap();
                assert_eq!(planted(&engine), (Some(new), 1));
                engine = restored(&engine)
                    .edited_candidate(|world| crate::resume_rig(world, &rig[0]))
                    .unwrap();
                engine.step(Default::default()).unwrap();
                assert_eq!(planted(&engine), (Some(new), 2));
                hashes.push(engine.state_hash().unwrap());
            }
            assert_eq!(hashes[0], hashes[1]);
        }
    }

    /// However a rig stops after playing below Full, its next solve must not reuse the anchor.
    #[test]
    fn foot_plant_reacquires_when_the_rig_stops_below_full() {
        #[derive(Clone, Copy, Debug, PartialEq)]
        enum Stop {
            Pause,
            Finish,
        }
        let old = [10.5, 0.5, 0.25];
        let new = [10.25, 0.75, -0.5];
        for blend_ticks in [0, 4] {
            let foot = FootPlant {
                tracking: false,
                contact: Some(old),
                generation: 0,
                blend_ticks,
            };
            // Two start ticks cover both cadence phases of `Reduced`, so one of them pauses
            // before any pose was evaluated below Full.
            for (x, stop, start) in [
                (40.0, Stop::Pause, 6),
                (40.0, Stop::Pause, 7),
                (90.0, Stop::Pause, 6),
                (90.0, Stop::Pause, 7),
                (200.0, Stop::Pause, 6),
                (40.0, Stop::Finish, 6),
                (90.0, Stop::Finish, 6),
                (200.0, Stop::Finish, 6),
            ] {
                let context = format!("x={x} stop={stop:?} start={start} blend={blend_ticks}");
                let clips = make_walk_clips(10, stop == Stop::Pause);
                let mut hashes = Vec::new();
                for use_parallel_write in [false, true] {
                    let (mut engine, rig, modifier) =
                        ik_engine(use_parallel_write, 10.0, &clips, Some(foot.clone()));
                    for _ in 0..start {
                        engine.step(Default::default()).unwrap();
                    }
                    let planted = |engine: &engine_core::Engine| {
                        let state = engine.world().get::<FootPlantState>(&modifier).unwrap();
                        (state.anchor_world, state.blend_position)
                    };
                    assert_eq!(planted(&engine), (Some(old), blend_ticks), "{context}");

                    engine = move_rig(&engine, &rig[0], x);
                    let below = if stop == Stop::Pause { 1 } else { 6 };
                    for _ in 0..below {
                        engine.step(Default::default()).unwrap();
                        engine = restored(&engine);
                    }
                    if stop == Stop::Pause {
                        engine = engine
                            .edited_candidate(|world| crate::pause_rig(world, &rig[0]))
                            .unwrap();
                    }
                    assert!(!engine.world().get::<RigState>(&rig[0]).unwrap().playing);
                    engine = restored(&set_contact(&engine, &modifier, new));
                    engine.step(Default::default()).unwrap();
                    engine = move_rig(&engine, &rig[0], 10.0);
                    engine.step(Default::default()).unwrap();
                    assert_eq!(
                        planted(&engine),
                        (Some(new), blend_ticks.min(1)),
                        "{context}"
                    );
                    hashes.push(restored(&engine).state_hash().unwrap());
                }
                assert_eq!(hashes[0], hashes[1], "{context}");
            }
        }
    }

    #[test]
    fn animation_lod_validation_rejects_invalid_configs() {
        assert!(validate_animation_lod(&AnimationLod::default()).is_ok());
        assert!(
            validate_animation_lod(&AnimationLod {
                near_distance: 70.0,
                mid_distance: 60.0,
                ..Default::default()
            })
            .is_err()
        );
        assert!(
            validate_animation_lod(&AnimationLod {
                mid_step_interval: 0,
                ..Default::default()
            })
            .is_err()
        );
        assert!(
            validate_animation_lod(&AnimationLod {
                mid_step_interval: 8,
                far_step_interval: 4,
                ..Default::default()
            })
            .is_err()
        );
        assert!(
            validate_animation_lod(&AnimationLod {
                hysteresis: -1.0,
                ..Default::default()
            })
            .is_err()
        );
        assert!(
            validate_animation_lod_focus(&AnimationLodFocus {
                points: vec![[0.0, 0.0, 0.0]; MAX_FOCUS_POINTS + 1],
            })
            .is_err()
        );
        assert!(
            validate_animation_lod_focus(&AnimationLodFocus {
                points: vec![[f32::NAN, 0.0, 0.0]],
            })
            .is_err()
        );
    }
}
