//! Presentation-only per-player co-op camera controller.
//!
//! Each co-op client tracks its own `engine.network_owner@1` entity locally before
//! rendering without ever mutating deterministic simulation state or checkpoints.
//! Supports third-person, first-person, authored scene fallback, auto mode, and
//! optional moving-platform yaw following (via hierarchy parenting or
//! `engine.character_ride@1`).

use crate::Result;
use engine_core::{EngineWorld, RenderEntity, Transform};
use engine_features::{FollowCameraProjection, FollowCameraView};
use engine_runtime::{Simulation, network::NetworkOwner};
use serde::{Deserialize, Serialize};
use std::f32::consts::{FRAC_PI_4, PI, TAU};

pub const DEFAULT_THIRD_PERSON_DISTANCE: f32 = 6.0;
pub const MIN_THIRD_PERSON_DISTANCE: f32 = 0.5;
pub const MAX_THIRD_PERSON_DISTANCE: f32 = 64.0;

pub const DEFAULT_THIRD_PERSON_HEIGHT: f32 = 2.4;
pub const MIN_THIRD_PERSON_HEIGHT: f32 = -16.0;
pub const MAX_THIRD_PERSON_HEIGHT: f32 = 32.0;

pub const DEFAULT_FIRST_PERSON_EYE_HEIGHT: f32 = 1.6;
pub const MIN_FIRST_PERSON_EYE_HEIGHT: f32 = -4.0;
pub const MAX_FIRST_PERSON_EYE_HEIGHT: f32 = 8.0;

const FIRST_PERSON_LOOK_DISTANCE: f32 = 1.0;
const THIRD_PERSON_LOOK_HEIGHT_RATIO: f32 = 0.85;
const MAX_LOCAL_PITCH: f32 = 1.45;
const DEFAULT_FOV_Y: f32 = FRAC_PI_4;
const DEFAULT_ORTHO_HEIGHT: f32 = 22.0;
const DEFAULT_NEAR: f32 = 0.05;
const DEFAULT_FAR: f32 = 4000.0;
const CHARACTER_RIDE_COMPONENT: &str = "engine.character_ride@1";

/// Local presentation-only camera mode for a co-op client.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CoopCameraMode {
    /// Use the shared authored scene camera without per-player override.
    Scene,
    /// Follow the local peer's owned entity from behind and above.
    ThirdPerson,
    /// Place the camera at the local peer's eye height looking forward.
    FirstPerson,
    /// Default in co-op: follow the local peer's owned entity in third-person
    /// when one exists, otherwise fall back cleanly to the authored scene camera.
    #[default]
    Auto,
}

impl CoopCameraMode {
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "auto" => Ok(Self::Auto),
            "third-person" => Ok(Self::ThirdPerson),
            "first-person" => Ok(Self::FirstPerson),
            "scene" => Ok(Self::Scene),
            _ => Err(format!(
                "Invalid --coop-camera '{value}': expected auto, third-person, first-person, or scene"
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::ThirdPerson => "third-person",
            Self::FirstPerson => "first-person",
            Self::Scene => "scene",
        }
    }

    /// Cycle interactively through third-person -> first-person -> scene -> third-person.
    /// Starting from `Auto` (which defaults to third-person when owned) advances immediately
    /// to `FirstPerson` so the first keypress produces a visible switch.
    pub fn cycle(self) -> Self {
        match self {
            Self::Auto | Self::ThirdPerson => Self::FirstPerson,
            Self::FirstPerson => Self::Scene,
            Self::Scene => Self::ThirdPerson,
        }
    }

    /// Effective mode after applying ownership availability.
    pub fn effective(self, has_owned_target: bool) -> Self {
        match self {
            Self::Scene => Self::Scene,
            Self::Auto | Self::ThirdPerson => {
                if has_owned_target {
                    Self::ThirdPerson
                } else {
                    Self::Scene
                }
            }
            Self::FirstPerson => {
                if has_owned_target {
                    Self::FirstPerson
                } else {
                    Self::Scene
                }
            }
        }
    }

    /// Compact F3 HUD tag (`3P`, `1P`, or `SCENE`).
    pub fn hud_tag(self, has_owned_target: bool) -> &'static str {
        match self.effective(has_owned_target) {
            Self::ThirdPerson | Self::Auto => "3P",
            Self::FirstPerson => "1P",
            Self::Scene => "SCENE",
        }
    }
}

/// Validated configuration for a local per-player co-op camera.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CoopCameraConfig {
    pub mode: CoopCameraMode,
    pub third_person_distance: f32,
    pub third_person_height: f32,
    pub first_person_eye_height: f32,
    pub follow_platform_yaw: bool,
}

impl Default for CoopCameraConfig {
    fn default() -> Self {
        Self {
            mode: CoopCameraMode::Auto,
            third_person_distance: DEFAULT_THIRD_PERSON_DISTANCE,
            third_person_height: DEFAULT_THIRD_PERSON_HEIGHT,
            first_person_eye_height: DEFAULT_FIRST_PERSON_EYE_HEIGHT,
            follow_platform_yaw: false,
        }
    }
}

impl CoopCameraConfig {
    pub fn validate(&self) -> Result<()> {
        if !self.third_person_distance.is_finite()
            || !(MIN_THIRD_PERSON_DISTANCE..=MAX_THIRD_PERSON_DISTANCE)
                .contains(&self.third_person_distance)
        {
            return Err(format!(
                "Invalid co-op camera third_person_distance: expected finite value in {MIN_THIRD_PERSON_DISTANCE}..={MAX_THIRD_PERSON_DISTANCE}"
            ));
        }
        if !self.third_person_height.is_finite()
            || !(MIN_THIRD_PERSON_HEIGHT..=MAX_THIRD_PERSON_HEIGHT)
                .contains(&self.third_person_height)
        {
            return Err(format!(
                "Invalid co-op camera third_person_height: expected finite value in {MIN_THIRD_PERSON_HEIGHT}..={MAX_THIRD_PERSON_HEIGHT}"
            ));
        }
        if !self.first_person_eye_height.is_finite()
            || !(MIN_FIRST_PERSON_EYE_HEIGHT..=MAX_FIRST_PERSON_EYE_HEIGHT)
                .contains(&self.first_person_eye_height)
        {
            return Err(format!(
                "Invalid co-op camera first_person_eye_height: expected finite value in {MIN_FIRST_PERSON_EYE_HEIGHT}..={MAX_FIRST_PERSON_EYE_HEIGHT}"
            ));
        }
        Ok(())
    }
}

/// Presentation-only per-client camera state (never stored in simulation checkpoints).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CoopCameraState {
    /// Local presentation world yaw in radians (0 looks along -Z with camera at +Z).
    pub yaw: f32,
    /// Local presentation pitch offset in radians (clamped to `[-1.45, 1.45]`).
    pub pitch: f32,
    /// Entity UUID currently tracked by this local camera, if any.
    pub tracked_entity: Option<String>,
    /// Whether `yaw` has been seeded from an entity heading or explicit look call.
    pub yaw_initialized: bool,
    last_entity_yaw: Option<f32>,
    last_platform: Option<(String, f32)>,
    has_owned_target: bool,
}

impl CoopCameraState {
    pub fn reset_tracking(&mut self) {
        self.tracked_entity = None;
        self.yaw_initialized = false;
        self.last_entity_yaw = None;
        self.last_platform = None;
        self.has_owned_target = false;
    }

    pub fn set_look(&mut self, yaw: f32, pitch: f32) -> Result<()> {
        if !yaw.is_finite() || !pitch.is_finite() {
            return Err("Co-op camera look angles must be finite".into());
        }
        self.yaw = wrap_angle(yaw);
        self.pitch = pitch.clamp(-MAX_LOCAL_PITCH, MAX_LOCAL_PITCH);
        self.yaw_initialized = true;
        Ok(())
    }

    pub fn apply_look_delta(&mut self, delta_yaw: f32, delta_pitch: f32) -> Result<()> {
        if !delta_yaw.is_finite() || !delta_pitch.is_finite() {
            return Err("Co-op camera look delta must be finite".into());
        }
        self.yaw = wrap_angle(self.yaw + delta_yaw);
        self.pitch = (self.pitch + delta_pitch).clamp(-MAX_LOCAL_PITCH, MAX_LOCAL_PITCH);
        self.yaw_initialized = true;
        Ok(())
    }

    pub fn has_owned_target(&self) -> bool {
        self.has_owned_target
    }
}

/// Stateful per-client co-op camera controller owned by the native desktop host.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CoopCameraController {
    config: CoopCameraConfig,
    state: CoopCameraState,
}

impl CoopCameraController {
    pub fn new(config: CoopCameraConfig) -> Result<Self> {
        config.validate()?;
        Ok(Self {
            config,
            state: CoopCameraState::default(),
        })
    }

    pub fn config(&self) -> &CoopCameraConfig {
        &self.config
    }

    pub fn state(&self) -> &CoopCameraState {
        &self.state
    }

    pub fn state_mut(&mut self) -> &mut CoopCameraState {
        &mut self.state
    }

    pub fn mode(&self) -> CoopCameraMode {
        self.config.mode
    }

    pub fn set_mode(&mut self, mode: CoopCameraMode) {
        self.config.mode = mode;
    }

    pub fn cycle_mode(&mut self) -> CoopCameraMode {
        self.config.mode = self.config.mode.cycle();
        self.config.mode
    }

    /// Compact F3 HUD tag reflecting the currently effective camera mode (`3P`, `1P`, or `SCENE`).
    pub fn hud_tag(&self) -> &'static str {
        self.config.mode.hud_tag(self.state.has_owned_target)
    }

    pub fn reset_tracking(&mut self) {
        self.state.reset_tracking();
    }

    pub fn apply_look_delta(&mut self, delta_yaw: f32, delta_pitch: f32) -> Result<()> {
        self.state.apply_look_delta(delta_yaw, delta_pitch)
    }

    pub fn resolve(
        &mut self,
        sim: &Simulation,
        local_peer: &str,
        fallback: Option<&FollowCameraView>,
    ) -> Result<Option<FollowCameraView>> {
        resolve_coop_camera(sim, local_peer, &self.config, &mut self.state, fallback)
    }

    pub fn resolve_for_world(
        &mut self,
        world: &EngineWorld,
        render_entities: Option<&[RenderEntity]>,
        local_peer: &str,
        fallback: Option<&FollowCameraView>,
    ) -> Result<Option<FollowCameraView>> {
        resolve_coop_camera_world(
            world,
            render_entities,
            local_peer,
            &self.config,
            &mut self.state,
            fallback,
        )
    }
}

/// Wrap an angle in radians into `(-PI, PI]`.
#[inline]
pub fn wrap_angle(radians: f32) -> f32 {
    if !radians.is_finite() {
        return 0.0;
    }
    let mut wrapped = (radians + PI).rem_euclid(TAU) - PI;
    if wrapped <= -PI {
        wrapped += TAU;
    }
    wrapped
}

/// Extract the world-Y twist heading (radians in `(-PI, PI]`) from a unit quaternion `[x, y, z, w]`.
/// Matches `engine_physics::character_ride` and `engine_render` camera yaw conventions:
/// yaw `0` faces `-Z`, positive yaw turns counter-clockwise around `+Y`.
#[inline]
pub fn quat_yaw(rotation: [f32; 4]) -> f32 {
    let [_, y, _, w] = rotation;
    if !y.is_finite() || !w.is_finite() {
        return 0.0;
    }
    let len_sq = w * w + y * y;
    if len_sq <= 1e-6 {
        return 0.0;
    }
    let (ny, nw) = if w < 0.0 { (-y, -w) } else { (y, w) };
    wrap_angle(2.0 * ny.atan2(nw))
}

/// Compute the world-space camera eye position matching `engine_render::Camera::eye`.
#[inline]
pub fn coop_camera_eye(view: &FollowCameraView) -> [f32; 3] {
    let cos_p = view.pitch.cos();
    let offset = [
        view.yaw.sin() * cos_p * view.distance,
        view.pitch.sin() * view.distance,
        view.yaw.cos() * cos_p * view.distance,
    ];
    [
        view.target[0] + offset[0],
        view.target[1] + offset[1],
        view.target[2] + offset[2],
    ]
}

/// Compute the unit forward look direction from eye toward target matching `engine_render`.
#[inline]
pub fn coop_camera_forward(view: &FollowCameraView) -> [f32; 3] {
    let cos_p = view.pitch.cos();
    [
        -view.yaw.sin() * cos_p,
        -view.pitch.sin(),
        -view.yaw.cos() * cos_p,
    ]
}

/// Deterministically locate the primary active entity owned by `local_peer`
/// (`engine.network_owner@1` with a `Transform`). When a peer owns a hierarchy,
/// prefers the root-most owned entity; ties break in ascending UUID order.
pub fn find_owned_entity<'a>(world: &'a EngineWorld, local_peer: &str) -> Option<&'a str> {
    if local_peer.is_empty() {
        return None;
    }
    let mut fallback_owned: Option<&'a str> = None;
    for (view, owner) in world.iter_views_with::<NetworkOwner>() {
        if owner.peer != local_peer || !view.is_active() || view.get::<Transform>().is_none() {
            continue;
        }
        let parent_also_owned = view.parent().is_some_and(|parent_id| {
            world
                .get::<NetworkOwner>(parent_id)
                .is_some_and(|parent_owner| parent_owner.peer == local_peer)
        });
        if !parent_also_owned {
            return Some(view.id());
        }
        if fallback_owned.is_none() {
            fallback_owned = Some(view.id());
        }
    }
    fallback_owned
}

/// Pure presentation-only camera resolver operating on a `Simulation`.
/// Never mutates simulation state or checkpoints.
pub fn resolve_coop_camera(
    sim: &Simulation,
    local_peer: &str,
    config: &CoopCameraConfig,
    state: &mut CoopCameraState,
    fallback: Option<&FollowCameraView>,
) -> Result<Option<FollowCameraView>> {
    resolve_coop_camera_world(
        sim.engine().world(),
        None,
        local_peer,
        config,
        state,
        fallback,
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlatformSource {
    HierarchyParent,
    CharacterRide { turn: bool },
}

struct PlatformRelation {
    platform_id: String,
    platform_world_yaw: f32,
    source: PlatformSource,
}

fn render_entity_pose(entities: &[RenderEntity], id: &str) -> Option<([f32; 3], [f32; 4])> {
    if let Ok(index) = entities.binary_search_by_key(&id, |e| e.id.as_str()) {
        let entity = &entities[index];
        return Some((entity.translation, entity.rotation));
    }
    entities
        .iter()
        .find(|e| e.id == id)
        .map(|entity| (entity.translation, entity.rotation))
}

fn world_pose(
    world: &EngineWorld,
    render_entities: Option<&[RenderEntity]>,
    id: &str,
) -> Result<([f32; 3], [f32; 4])> {
    if let Some(entities) = render_entities
        && let Some(pose) = render_entity_pose(entities, id)
    {
        return Ok(pose);
    }
    let transform = world.world_transform(id)?;
    Ok((transform.translation, transform.rotation))
}

fn detect_platform_relation(
    world: &EngineWorld,
    render_entities: Option<&[RenderEntity]>,
    entity_id: &str,
) -> Result<Option<PlatformRelation>> {
    if let Some(parent_id) = world.parent(entity_id)
        && world.contains(parent_id)
    {
        let (_, parent_rot) = world_pose(world, render_entities, parent_id)?;
        return Ok(Some(PlatformRelation {
            platform_id: parent_id.to_owned(),
            platform_world_yaw: quat_yaw(parent_rot),
            source: PlatformSource::HierarchyParent,
        }));
    }
    if world.has_component_named(entity_id, CHARACTER_RIDE_COMPONENT)
        && let Some(value) = world.component_json(entity_id, CHARACTER_RIDE_COMPONENT)?
        && let Some(platform_id) = value
            .get("attachment")
            .and_then(|attachment| attachment.get("platform"))
            .and_then(|platform| platform.get("entity_id"))
            .and_then(|id| id.as_str())
        && world.contains(platform_id)
    {
        let turn = value.get("turn").and_then(|v| v.as_bool()).unwrap_or(true);
        let (_, platform_rot) = world_pose(world, render_entities, platform_id)?;
        return Ok(Some(PlatformRelation {
            platform_id: platform_id.to_owned(),
            platform_world_yaw: quat_yaw(platform_rot),
            source: PlatformSource::CharacterRide { turn },
        }));
    }
    Ok(None)
}

/// Presentation-only camera resolver operating on an `EngineWorld` and optional
/// interpolated `RenderEntity` slice.
pub fn resolve_coop_camera_world(
    world: &EngineWorld,
    render_entities: Option<&[RenderEntity]>,
    local_peer: &str,
    config: &CoopCameraConfig,
    state: &mut CoopCameraState,
    fallback: Option<&FollowCameraView>,
) -> Result<Option<FollowCameraView>> {
    config.validate()?;
    let owned_id = find_owned_entity(world, local_peer);
    state.has_owned_target = owned_id.is_some();

    let effective_mode = config.mode.effective(owned_id.is_some());
    if effective_mode == CoopCameraMode::Scene {
        // Clear frame-delta anchors so returning from Scene mode never applies stale deltas.
        state.last_entity_yaw = None;
        state.last_platform = None;
        return Ok(fallback.cloned());
    }
    let Some(entity_id) = owned_id else {
        state.reset_tracking();
        return Ok(fallback.cloned());
    };

    let (entity_pos, entity_world_rot) = world_pose(world, render_entities, entity_id)?;
    let entity_world_yaw = quat_yaw(entity_world_rot);
    let platform = detect_platform_relation(world, render_entities, entity_id)?;

    let tracked_same_entity = state.tracked_entity.as_deref() == Some(entity_id);
    if !tracked_same_entity {
        state.tracked_entity = Some(entity_id.to_owned());
        if !state.yaw_initialized {
            state.yaw = entity_world_yaw;
            state.yaw_initialized = true;
        }
        state.last_entity_yaw = Some(match &platform {
            Some(rel) if rel.source == PlatformSource::HierarchyParent => world
                .get::<Transform>(entity_id)
                .map(|t| quat_yaw(t.rotation))
                .unwrap_or(0.0),
            _ => entity_world_yaw,
        });
        state.last_platform = platform
            .as_ref()
            .map(|rel| (rel.platform_id.clone(), rel.platform_world_yaw));
    } else {
        let (entity_self_turn, platform_delta, next_entity_yaw, next_platform) = match platform {
            Some(rel) => {
                let same_platform = state
                    .last_platform
                    .as_ref()
                    .is_some_and(|(prev_id, _)| prev_id == &rel.platform_id);
                let prev_platform_yaw = state.last_platform.as_ref().map(|(_, y)| *y);
                let platform_delta = if same_platform {
                    prev_platform_yaw
                        .map(|prev| wrap_angle(rel.platform_world_yaw - prev))
                        .unwrap_or(0.0)
                } else {
                    0.0
                };
                match rel.source {
                    PlatformSource::HierarchyParent => {
                        let local_yaw = world
                            .get::<Transform>(entity_id)
                            .map(|t| quat_yaw(t.rotation))
                            .unwrap_or(0.0);
                        let self_turn = if same_platform {
                            state
                                .last_entity_yaw
                                .map(|prev| wrap_angle(local_yaw - prev))
                                .unwrap_or(0.0)
                        } else {
                            0.0
                        };
                        (
                            self_turn,
                            platform_delta,
                            local_yaw,
                            Some((rel.platform_id, rel.platform_world_yaw)),
                        )
                    }
                    PlatformSource::CharacterRide { turn } => {
                        let self_turn = if same_platform {
                            let raw_delta = state
                                .last_entity_yaw
                                .map(|prev| wrap_angle(entity_world_yaw - prev))
                                .unwrap_or(0.0);
                            if turn {
                                wrap_angle(raw_delta - platform_delta)
                            } else {
                                raw_delta
                            }
                        } else {
                            0.0
                        };
                        (
                            self_turn,
                            platform_delta,
                            entity_world_yaw,
                            Some((rel.platform_id, rel.platform_world_yaw)),
                        )
                    }
                }
            }
            None => {
                let was_unparented = state.last_platform.is_none();
                let self_turn = if was_unparented {
                    state
                        .last_entity_yaw
                        .map(|prev| wrap_angle(entity_world_yaw - prev))
                        .unwrap_or(0.0)
                } else {
                    0.0
                };
                (self_turn, 0.0, entity_world_yaw, None)
            }
        };

        let yaw_delta = if config.follow_platform_yaw {
            entity_self_turn + platform_delta
        } else {
            entity_self_turn
        };
        state.yaw = wrap_angle(state.yaw + yaw_delta);
        state.last_entity_yaw = Some(next_entity_yaw);
        state.last_platform = next_platform;
    }

    let fov_y = fallback
        .map(|f| f.fov_y)
        .filter(|v| v.is_finite() && (0.1..=2.5).contains(v))
        .unwrap_or(DEFAULT_FOV_Y);
    let ortho_height = fallback
        .map(|f| f.ortho_height)
        .filter(|v| v.is_finite() && (0.1..=4000.0).contains(v))
        .unwrap_or(DEFAULT_ORTHO_HEIGHT);
    let near = fallback
        .map(|f| f.near)
        .filter(|v| v.is_finite() && (0.001..=10.0).contains(v))
        .unwrap_or(DEFAULT_NEAR);
    let far = fallback
        .map(|f| f.far)
        .filter(|v| v.is_finite() && *v > near && *v <= 100_000.0)
        .unwrap_or(DEFAULT_FAR);

    let yaw = wrap_angle(state.yaw);
    let view = match effective_mode {
        CoopCameraMode::FirstPerson => {
            let eye = [
                entity_pos[0],
                entity_pos[1] + config.first_person_eye_height,
                entity_pos[2],
            ];
            let look_pitch = state.pitch.clamp(-MAX_LOCAL_PITCH, MAX_LOCAL_PITCH);
            let cos_p = look_pitch.cos();
            let forward = [-yaw.sin() * cos_p, look_pitch.sin(), -yaw.cos() * cos_p];
            let target = [
                eye[0] + forward[0] * FIRST_PERSON_LOOK_DISTANCE,
                eye[1] + forward[1] * FIRST_PERSON_LOOK_DISTANCE,
                eye[2] + forward[2] * FIRST_PERSON_LOOK_DISTANCE,
            ];
            FollowCameraView {
                target,
                yaw,
                pitch: -look_pitch,
                distance: FIRST_PERSON_LOOK_DISTANCE,
                fov_y,
                projection: FollowCameraProjection::Perspective,
                ortho_height,
                near,
                far,
            }
        }
        CoopCameraMode::ThirdPerson | CoopCameraMode::Auto => {
            let look_y = config.first_person_eye_height * THIRD_PERSON_LOOK_HEIGHT_RATIO;
            let target = [entity_pos[0], entity_pos[1] + look_y, entity_pos[2]];
            let dy = config.third_person_height - look_y;
            let base_pitch = dy.atan2(config.third_person_distance);
            let pitch = (base_pitch + state.pitch).clamp(-MAX_LOCAL_PITCH, MAX_LOCAL_PITCH);
            let distance = config.third_person_distance.hypot(dy).clamp(0.1, 1800.0);
            FollowCameraView {
                target,
                yaw,
                pitch,
                distance,
                fov_y,
                projection: FollowCameraProjection::Perspective,
                ortho_height,
                near,
                far,
            }
        }
        CoopCameraMode::Scene => unreachable!("handled above"),
    };
    Ok(Some(view))
}

#[cfg(test)]
#[path = "coop_camera_tests.rs"]
mod tests;
