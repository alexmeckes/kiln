//! Authored follow/orbit intent and checkpointed fixed-tick camera state.
//! Obstruction resolution is an opt-in physics integration; input remains logical.
use bevy_ecs::prelude::Component;
use engine_core::{EngineBuilder, EngineWorld, TickContext};
use engine_model::{Diagnostic, Scene};
use glam::Vec3;
use serde::{Deserialize, Serialize};

pub const FOLLOW_CAMERA: &str = "engine.follow_camera@1";
pub const FOLLOW_CAMERA_STATE: &str = "engine.follow_camera_state@1";
pub const CAMERA_OBSTRUCTION_STATE: &str = "engine.camera_obstruction_state@1";

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FollowCameraProjection {
    #[default]
    Perspective,
    Orthographic,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct CameraObstruction {
    pub radius: f32,
    pub margin: f32,
    pub min_distance: f32,
    /// Explicit collider IDs to ignore, normally including the player body.
    pub exclude: Vec<String>,
}
impl Default for CameraObstruction {
    fn default() -> Self {
        Self {
            radius: 0.2,
            margin: 0.03,
            min_distance: 0.05,
            exclude: Vec::new(),
        }
    }
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CameraObstructionState {
    pub distance: f32,
    pub hit: Option<String>,
    /// No collision-free position exists at the configured minimum distance.
    pub minimum_limited: bool,
}

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct FollowCamera {
    pub target: String,
    /// World-space offset from the target's world position; it does not rotate with the target.
    pub offset: [f32; 3],
    pub distance: f32,
    pub yaw: f32,
    pub pitch: f32,
    pub min_pitch: f32,
    pub max_pitch: f32,
    /// Fraction of remaining target displacement consumed each fixed tick.
    pub follow_factor: f32,
    /// Radians per fixed tick at logical action magnitude one.
    pub orbit_speed: f32,
    pub yaw_action: Option<String>,
    pub pitch_action: Option<String>,
    pub fov_y: f32,
    pub projection: FollowCameraProjection,
    /// Visible vertical world extent for the orthographic projection.
    pub ortho_height: f32,
    pub near: f32,
    pub far: f32,
    pub enabled: bool,
    pub obstruction: Option<CameraObstruction>,
}
impl Default for FollowCamera {
    fn default() -> Self {
        Self {
            target: String::new(),
            offset: [0., 1., 0.],
            distance: 7.,
            yaw: 0.,
            pitch: 0.4,
            min_pitch: -0.3,
            max_pitch: 1.3,
            follow_factor: 0.2,
            orbit_speed: 0.04,
            yaw_action: None,
            pitch_action: None,
            fov_y: std::f32::consts::FRAC_PI_4,
            projection: FollowCameraProjection::Perspective,
            ortho_height: 22.,
            near: 0.05,
            far: 4000.,
            enabled: true,
            obstruction: None,
        }
    }
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FollowCameraState {
    pub target_position: [f32; 3],
    pub yaw: f32,
    pub pitch: f32,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FollowCameraView {
    pub target: [f32; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    pub fov_y: f32,
    pub projection: FollowCameraProjection,
    pub ortho_height: f32,
    pub near: f32,
    pub far: f32,
}

pub fn validate_follow_camera(camera: &FollowCamera) -> Result<(), String> {
    if let Some(obstruction) = &camera.obstruction
        && (!obstruction.radius.is_finite()
            || !(0.001..=10.).contains(&obstruction.radius)
            || !obstruction.margin.is_finite()
            || !(0.0..=10.).contains(&obstruction.margin)
            || !obstruction.min_distance.is_finite()
            || !(0.001..=camera.distance).contains(&obstruction.min_distance)
            || obstruction.exclude.len() > 64
            || obstruction
                .exclude
                .iter()
                .any(|id| uuid::Uuid::parse_str(id).is_err()))
    {
        return Err("Camera obstruction requires a radius 0.001..10, margin 0..10, minimum distance 0.001..desired distance and at most 64 explicit collider UUID exclusions".into());
    }
    if uuid::Uuid::parse_str(&camera.target).is_err() {
        return Err(
            "Follow camera settings exceed target bounds: `target` must be a valid UUID".into(),
        );
    }
    if camera
        .offset
        .iter()
        .any(|v| !v.is_finite() || v.abs() > 10000.)
    {
        return Err(
            "Follow camera settings exceed target bounds: `offset` components must be finite within -10000..=10000"
                .into(),
        );
    }
    if !camera.distance.is_finite() || !(0.1..=500.).contains(&camera.distance) {
        return Err(
            "Follow camera settings exceed orbit bounds: `distance` must be finite within 0.1..=500"
                .into(),
        );
    }
    if !camera.yaw.is_finite() || camera.yaw.abs() > 100000. {
        return Err(
            "Follow camera settings exceed orbit bounds: `yaw` must be finite within -100000..=100000"
                .into(),
        );
    }
    if !camera.min_pitch.is_finite() || !(-1.5..=1.5).contains(&camera.min_pitch) {
        return Err(
            "Follow camera settings exceed orbit bounds: `min_pitch` must be finite within -1.5..=1.5"
                .into(),
        );
    }
    if !camera.max_pitch.is_finite() || !(-1.5..=1.5).contains(&camera.max_pitch) {
        return Err(
            "Follow camera settings exceed orbit bounds: `max_pitch` must be finite within -1.5..=1.5"
                .into(),
        );
    }
    if camera.min_pitch > camera.max_pitch {
        return Err(
            "Follow camera settings exceed orbit bounds: `min_pitch` must be <= `max_pitch`".into(),
        );
    }
    if !camera.pitch.is_finite() || !(camera.min_pitch..=camera.max_pitch).contains(&camera.pitch) {
        return Err(
            "Follow camera settings exceed orbit bounds: `pitch` must be finite within `min_pitch`..=`max_pitch`"
                .into(),
        );
    }
    if !camera.follow_factor.is_finite() || !(0.001..=1.).contains(&camera.follow_factor) {
        return Err(
            "Follow camera settings exceed target bounds: `follow_factor` must be finite within 0.001..=1"
                .into(),
        );
    }
    if !camera.orbit_speed.is_finite() || !(0.001..=1.).contains(&camera.orbit_speed) {
        return Err(
            "Follow camera settings exceed orbit bounds: `orbit_speed` must be finite within 0.001..=1"
                .into(),
        );
    }
    if !camera.fov_y.is_finite() || !(0.1..=3.).contains(&camera.fov_y) {
        return Err(
            "Follow camera settings exceed projection bounds: `fov_y` must be finite within 0.1..=3"
                .into(),
        );
    }
    if !camera.ortho_height.is_finite() || !(0.1..=4000.).contains(&camera.ortho_height) {
        return Err(
            "Follow camera settings exceed projection bounds: `ortho_height` must be finite within 0.1..=4000"
                .into(),
        );
    }
    if !camera.near.is_finite() || !(0.001..=100.).contains(&camera.near) {
        return Err(
            "Follow camera settings exceed projection bounds: `near` must be finite within 0.001..=100"
                .into(),
        );
    }
    if !camera.far.is_finite() || camera.far <= camera.near || camera.far > 100000. {
        return Err(
            "Follow camera settings exceed projection bounds: `far` must be finite, greater than `near`, and <= 100000"
                .into(),
        );
    }
    for (field, action) in [
        ("yaw_action", &camera.yaw_action),
        ("pitch_action", &camera.pitch_action),
    ] {
        if let Some(action) = action
            && (action.is_empty() || action.len() > 96 || action.chars().any(char::is_control))
        {
            return Err(format!(
                "Follow camera actions require bounded names: `{field}` must be 1..=96 non-control bytes"
            ));
        }
    }
    Ok(())
}
pub fn validate_follow_camera_state(state: &FollowCameraState) -> Result<(), String> {
    if state
        .target_position
        .iter()
        .any(|v| !v.is_finite() || v.abs() > 100000000.)
        || !state.yaw.is_finite()
        || !(-std::f32::consts::PI..=std::f32::consts::PI).contains(&state.yaw)
        || !state.pitch.is_finite()
        || !(-1.5..=1.5).contains(&state.pitch)
    {
        return Err("Invalid follow camera state".into());
    }
    Ok(())
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    let mut follow_camera = engine_model::parse_static_json(
        r#"{
        "entity_references":["/target","/obstruction/exclude"],
        "description":"One enabled authored camera across 2D/follow cameras. World-space offset, fixed-tick smoothing and action-driven orbit. Yaw zero at +Z, positive toward +X; positive pitch upward. Optional obstruction requires PhysicsCameraPlugin. Missing target after initialization holds its last view.",
        "fields": {
            "target":{"type":"string","format":"uuid"},
            "offset":{"type":"number_array","length":3,"minimum":-10000,"maximum":10000,"default":[0,1,0]},
            "distance":{"type":"number","minimum":0.1,"maximum":500,"default":7},
            "yaw":{"type":"number","minimum":-100000,"maximum":100000,"default":0},
            "pitch":{"type":"number","minimum":-1.5,"maximum":1.5,"default":0.4},
            "min_pitch":{"type":"number","minimum":-1.5,"maximum":1.5,"default":-0.3},
            "max_pitch":{"type":"number","minimum":-1.5,"maximum":1.5,"default":1.3},
            "follow_factor":{"type":"number","minimum":0.001,"maximum":1,"default":0.2,"units":"fraction per fixed tick"},
            "orbit_speed":{"type":"number","minimum":0.001,"maximum":1,"default":0.04,"units":"radians per fixed tick"},
            "yaw_action":{"type":"string_or_null","default":null},
            "pitch_action":{"type":"string_or_null","default":null},
            "fov_y":{"type":"number","minimum":0.1,"maximum":3,"default":0},
            "projection":{"enum":["perspective","orthographic"],"default":"perspective"},
            "ortho_height":{"type":"number","minimum":0.1,"maximum":4000,"default":22,"units":"vertical world extent"},
            "near":{"type":"number","minimum":0.001,"maximum":100,"default":0.05},
            "far":{"type":"number","maximum":100000,"default":4000,"constraint":"greater than near"},
            "enabled":{"type":"boolean","default":true},
            "obstruction":{"type":"object_or_null","default":null,"fields":{"radius":"sphere radius 0.001..10","margin":"clearance0..10","min_distance":"0.001..distance","exclude":"up to64 collider UUIDs"}}
        }
    }"#,
    );
    follow_camera["fields"]["fov_y"]["default"] = std::f32::consts::FRAC_PI_4.into();
    builder.register_component::<FollowCamera>(
        FOLLOW_CAMERA,
        follow_camera,
        validate_follow_camera,
    )?;
    let mut follow_camera_state = engine_model::parse_static_json(
        r#"{
        "scope":"runtime","requires":["engine.follow_camera@1"],
        "description":"Saved smoothed look-at point and orbit angles. Missing state is initialized from the live target on startup, next update or view query; queries do not mutate the world. Disabled cameras retain their state.",
        "fields": {
            "target_position":{"type":"number_array","length":3,"minimum":-100000000,"maximum":100000000},
            "yaw":{"type":"number","minimum":0,"maximum":0},
            "pitch":{"type":"number","minimum":-1.5,"maximum":1.5}
        }
    }"#,
    );
    follow_camera_state["fields"]["yaw"]["minimum"] = (-std::f32::consts::PI).into();
    follow_camera_state["fields"]["yaw"]["maximum"] = std::f32::consts::PI.into();
    builder.register_component::<FollowCameraState>(
        FOLLOW_CAMERA_STATE,
        follow_camera_state,
        validate_follow_camera_state,
    )?;
    builder.register_component::<CameraObstructionState>(
        CAMERA_OBSTRUCTION_STATE,
        engine_model::parse_static_json(
            r#"{"scope":"runtime","requires":["engine.follow_camera@1"],"description":"Physics-resolved distance after a sphere sweep. minimum_limited reports a blocked target/minimum placement; this is not camera depenetration.","fields":{"distance":{"type":"number","minimum":0.001,"maximum":500},"hit":{"type":"string_or_null"},"minimum_limited":{"type":"boolean"}}}"#,
        ),
        |state| {
            if !state.distance.is_finite()
                || !(0.001..=500.).contains(&state.distance)
                || state
                    .hit
                    .as_ref()
                    .is_some_and(|id| uuid::Uuid::parse_str(id).is_err())
            {
                Err("Invalid resolved camera obstruction state".into())
            } else {
                Ok(())
            }
        },
    )?;
    builder
        .model_registry_mut()
        .register_scene_validator("engine.follow_camera.scene@1", validate_scene)?;
    Ok(())
}
fn validate_scene(scene: &Scene) -> Vec<Diagnostic> {
    let mut errors = Vec::new();
    let mut enabled = scene
        .entities
        .values()
        .filter(|e| e.components.contains_key("engine.camera2d@1"))
        .count();
    let mut total = 0;
    for (id, entity) in &scene.entities {
        let Some(camera) = entity
            .components
            .get(FOLLOW_CAMERA)
            .and_then(|v| <FollowCamera as serde::Deserialize>::deserialize(v).ok())
        else {
            continue;
        };
        total += 1;
        enabled += usize::from(camera.enabled);
        if camera.target == *id
            || (!scene.entities.contains_key(&camera.target)
                && !entity.components.contains_key(FOLLOW_CAMERA_STATE))
        {
            errors.push(Diagnostic::new(
                "follow_camera_target",
                format!("/entities/{id}/components/{FOLLOW_CAMERA}/target"),
                "An uninitialized camera requires an existing target other than itself",
            ));
        }
    }
    if enabled > 1 || total > 16 {
        errors.push(Diagnostic::new(
            "follow_camera_capacity",
            "/entities",
            "At most one enabled authored camera and 16 follow-camera definitions",
        ));
    }
    errors
}
fn wrap_yaw(yaw: f32) -> f32 {
    let pi = std::f32::consts::PI;
    let tau = std::f32::consts::TAU;
    let wrapped = (yaw + pi) % tau;
    (if wrapped < 0. { wrapped + tau } else { wrapped }) - pi
}
fn desired_target(world: &EngineWorld, camera: &FollowCamera) -> Result<Option<Vec3>, String> {
    if !world.contains(&camera.target) {
        return Ok(None);
    }
    let target = world
        .world_matrix(&camera.target)?
        .transform_point3(Vec3::ZERO)
        + Vec3::from_array(camera.offset);
    if !target.is_finite() || target.abs().max_element() > 100000000. {
        return Err("Follow camera target exceeds world bounds".into());
    }
    Ok(Some(target))
}
fn initial_state(world: &EngineWorld, camera: &FollowCamera) -> Result<FollowCameraState, String> {
    Ok(FollowCameraState {
        target_position: desired_target(world, camera)?
            .ok_or("Camera has no live target or saved follow state")?
            .to_array(),
        yaw: wrap_yaw(camera.yaw),
        pitch: camera.pitch,
    })
}
pub(crate) fn initialize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<FollowCamera>() {
        return Ok(());
    }
    for id in world.query::<FollowCamera>() {
        if world.get::<FollowCameraState>(&id).is_none() {
            let camera = world.get::<FollowCamera>(&id).unwrap();
            world.insert(&id, initial_state(world, camera)?)?;
        }
    }
    validate_world(world)
}
pub(crate) fn update(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<FollowCamera>() {
        return Ok(());
    }
    for id in world.query::<FollowCamera>() {
        let camera = world.get::<FollowCamera>(&id).unwrap().clone();
        if world.get::<FollowCameraState>(&id).is_none() {
            world.insert(&id, initial_state(world, &camera)?)?;
        }
        if !camera.enabled && !crate::camera_composition::selected_camera_provider(world, &id) {
            continue;
        }
        let desired = desired_target(world, &camera)?;
        let state = world.get_mut::<FollowCameraState>(&id).unwrap();
        // When the target is despawned, hold the complete last view, including orbit.
        if let Some(desired) = desired {
            state.target_position = Vec3::from_array(state.target_position)
                .lerp(desired, camera.follow_factor)
                .to_array();
            if let Some(action) = &camera.yaw_action {
                state.yaw = wrap_yaw(state.yaw + context.input.action(action) * camera.orbit_speed);
            }
            if let Some(action) = &camera.pitch_action {
                state.pitch = (state.pitch + context.input.action(action) * camera.orbit_speed)
                    .clamp(camera.min_pitch, camera.max_pitch);
            }
        }
    }
    Ok(())
}
fn desired_target_read(
    world: &engine_core::ReadWorld<'_>,
    camera: &FollowCamera,
) -> Result<Option<Vec3>, String> {
    if !world.contains(&camera.target)? {
        return Ok(None);
    }
    let target = world
        .world_matrix(&camera.target)?
        .transform_point3(Vec3::ZERO)
        + Vec3::from_array(camera.offset);
    if !target.is_finite() || target.abs().max_element() > 100000000. {
        return Err("Follow camera target exceeds world bounds".into());
    }
    Ok(Some(target))
}
fn initial_state_read(
    world: &engine_core::ReadWorld<'_>,
    camera: &FollowCamera,
) -> Result<FollowCameraState, String> {
    Ok(FollowCameraState {
        target_position: desired_target_read(world, camera)?
            .ok_or("Camera has no live target or saved follow state")?
            .to_array(),
        yaw: wrap_yaw(camera.yaw),
        pitch: camera.pitch,
    })
}
pub(crate) fn update_parallel(
    world: &engine_core::ReadWorld<'_>,
    context: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    if !world.has_component_type::<FollowCamera>() {
        return Ok(());
    }
    let mut updates: Vec<(engine_core::EntityHandle, FollowCameraState)> = Vec::new();
    for (handle, camera) in world.iter_handles::<FollowCamera>()? {
        let id = world.entity_id(handle)?.ok_or("Unknown camera entity")?;
        let (mut state, mut dirty) = match world.get_by_handle::<FollowCameraState>(handle)? {
            Some(existing) => (existing.clone(), false),
            None => (initial_state_read(world, camera)?, true),
        };
        if !camera.enabled && !crate::camera_composition::selected_camera_provider_read(world, id)?
        {
            if dirty {
                updates.push((handle, state));
            }
            continue;
        }
        let desired = desired_target_read(world, camera)?;
        // When the target is despawned, hold the complete last view, including orbit.
        if let Some(desired) = desired {
            state.target_position = Vec3::from_array(state.target_position)
                .lerp(desired, camera.follow_factor)
                .to_array();
            if let Some(action) = &camera.yaw_action {
                state.yaw = wrap_yaw(state.yaw + context.input.action(action) * camera.orbit_speed);
            }
            if let Some(action) = &camera.pitch_action {
                state.pitch = (state.pitch + context.input.action(action) * camera.orbit_speed)
                    .clamp(camera.min_pitch, camera.max_pitch);
            }
            dirty = true;
        }
        if dirty {
            updates.push((handle, state));
        }
    }
    if !updates.is_empty() {
        out.set_components_by_handle(updates)?;
    }
    Ok(())
}
/// Resolve the enabled camera for rendering or camera-relative game controls.
/// This reads the same checkpointed state on native and Wasm. It does not tick.
pub fn follow_camera_view(world: &EngineWorld) -> Result<Option<FollowCameraView>, String> {
    if let Some(view) = crate::camera_composition_obstruction::resolved_composed_camera_view(world)
    {
        return Ok(Some(view.clone()));
    }
    if let Some(view) = crate::camera_composition::composed_camera_view(world) {
        return Ok(Some(view.clone()));
    }
    base_follow_camera_view(world)
}
pub fn base_follow_camera_view(world: &EngineWorld) -> Result<Option<FollowCameraView>, String> {
    if !world.has_component_type::<FollowCamera>() {
        return Ok(None);
    }
    for (id, camera) in world.iter::<FollowCamera>() {
        if camera.enabled {
            return follow_camera_view_for_entity(world, id);
        }
    }
    Ok(None)
}
pub fn follow_camera_view_for_entity(
    world: &EngineWorld,
    id: &str,
) -> Result<Option<FollowCameraView>, String> {
    let Some(camera) = world.get::<FollowCamera>(id) else {
        return Ok(None);
    };
    let state = match world.get::<FollowCameraState>(id) {
        Some(state) => state.clone(),
        None => initial_state(world, camera)?,
    };
    let mut target = state.target_position;
    if world.has_component_type::<crate::CameraShake3d>()
        && let Some(shake) = world.get::<crate::CameraShake3d>(id)
        && shake.active
        && shake.last_offset != [0.0, 0.0, 0.0]
    {
        target[0] += shake.last_offset[0];
        target[1] += shake.last_offset[1];
        target[2] += shake.last_offset[2];
    }
    Ok(Some(FollowCameraView {
        target,
        yaw: state.yaw,
        pitch: state.pitch,
        distance: if camera.obstruction.is_some() {
            world
                .get::<CameraObstructionState>(id)
                .map_or(camera.distance, |state| state.distance)
        } else {
            camera.distance
        },
        fov_y: camera.fov_y,
        projection: camera.projection,
        ortho_height: camera.ortho_height,
        near: camera.near,
        far: camera.far,
    }))
}
pub fn base_follow_camera_view_read(
    world: &engine_core::ReadWorld<'_>,
) -> Result<Option<FollowCameraView>, String> {
    if !world.has_component_type::<FollowCamera>() {
        return Ok(None);
    }
    for (id, camera) in world.iter::<FollowCamera>()? {
        if camera.enabled {
            return follow_camera_view_for_entity_read(world, id);
        }
    }
    Ok(None)
}
pub fn follow_camera_view_for_entity_read(
    world: &engine_core::ReadWorld<'_>,
    id: &str,
) -> Result<Option<FollowCameraView>, String> {
    let Some(camera) = world.get::<FollowCamera>(id)? else {
        return Ok(None);
    };
    let state = match world.get::<FollowCameraState>(id)? {
        Some(state) => state.clone(),
        None => initial_state_read(world, camera)?,
    };
    let mut target = state.target_position;
    if world.has_component_type::<crate::CameraShake3d>()
        && let Some(shake) = world.get::<crate::CameraShake3d>(id)?
        && shake.active
        && shake.last_offset != [0.0, 0.0, 0.0]
    {
        target[0] += shake.last_offset[0];
        target[1] += shake.last_offset[1];
        target[2] += shake.last_offset[2];
    }
    Ok(Some(FollowCameraView {
        target,
        yaw: state.yaw,
        pitch: state.pitch,
        distance: if camera.obstruction.is_some() {
            world
                .get::<CameraObstructionState>(id)?
                .map_or(camera.distance, |state| state.distance)
        } else {
            camera.distance
        },
        fov_y: camera.fov_y,
        projection: camera.projection,
        ortho_height: camera.ortho_height,
        near: camera.near,
        far: camera.far,
    }))
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<FollowCamera>() {
        return Ok(());
    }
    for (view, camera) in world.iter_views_with::<FollowCamera>() {
        if camera.obstruction.is_some()
            && world
                .resource_json("engine.physics.camera_backend@1")
                .is_err()
        {
            return Err("Camera obstruction requires PhysicsCameraPlugin".into());
        }
        if camera.enabled {
            desired_target(world, camera)?;
        }
        for action in [&camera.yaw_action, &camera.pitch_action]
            .into_iter()
            .flatten()
        {
            if !world.has_action(action) {
                return Err(format!("Follow camera action {action} is not registered"));
            }
        }
        if let Some(state) = view.get::<FollowCameraState>()
            && !(camera.min_pitch..=camera.max_pitch).contains(&state.pitch)
        {
            return Err("Saved camera pitch is outside its authored limits".into());
        }
    }
    Ok(())
}
