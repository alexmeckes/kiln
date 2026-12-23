//! Optional bridge from sampled animation intent to swept character movement.
//! The rig follows its physical ancestor. Only physics writes the body pose.
use crate::{
    CHARACTER_CONTROLLER, CHARACTER_MOTION, CharacterController, CharacterMotion,
    CharacterMotionRequest, RIGID_BODY, RigidBody, submit_character_motion,
};
use engine_core::{
    Component, EngineBuilder, EngineWorld, MAX_TICK, Plugin, SystemDescriptor, TickContext,
    Transform,
};
use engine_features::{
    ANIMATION_BLEND_GRAPH, ANIMATION_CONTROLLER, ROOT_MOTION, ROOT_MOTION_STATE, RootMotion,
    RootMotionState, active_animation_graph,
};
use engine_model::{Diagnostic, Scene};
use glam::{Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeSet;

pub const CHARACTER_ROOT_MOTION: &str = "engine.character_root_motion@1";
pub const CHARACTER_ROOT_MOTION_STATE: &str = "engine.character_root_motion_state@1";

/// Put this binding on the capsule body. The rig must be a nonphysical descendant
/// with a positive, uniform, upright composed frame. Its local scale may compensate
/// for capsule dimensions; motion is converted through the composed rig matrix.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CharacterRootMotion {
    pub rig: String,
}

/// Historical basis and intent for the last submitted animation sample. The basis
/// is captured before physics turns the body; reusing the post-turn frame would
/// rotate curved travel twice. It is never used to drive a future tick.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CharacterRootMotionSample {
    pub tick: u64,
    pub rig_matrix_before: [[f32; 4]; 4],
    pub local_delta: [f32; 3],
    pub requested_displacement: [f32; 3],
    pub delta_yaw: f32,
}

#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CharacterRootMotionState {
    pub rig: String,
    /// Clock when this bridge was admitted. A composed or resumed world may
    /// begin at a nonzero tick without having produced a physical receipt yet.
    #[serde(default)]
    pub admitted_tick: u64,
    /// None only before the first fixed tick. Zero motion still submits a sample.
    pub sample: Option<CharacterRootMotionSample>,
}

pub struct PhysicsRootMotionPlugin;
impl Plugin for PhysicsRootMotionPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        let catalog = builder.catalog();
        for required in ["physics.step", "features.animation_blend"] {
            if !catalog["systems"]
                .as_array()
                .is_some_and(|systems| systems.iter().any(|system| system["name"] == required))
            {
                return Err(format!(
                    "Install PhysicsPlugin and FeaturesPlugin before PhysicsRootMotionPlugin (missing {required})"
                ));
            }
        }
        builder.register_component::<CharacterRootMotion>(CHARACTER_ROOT_MOTION, json!({
            "requires":[CHARACTER_CONTROLLER,CHARACTER_MOTION],
            "entity_references":["/rig"],
            "description":"Explicit animation-to-character authority. A graph-owned nonphysical descendant rig supplies planar root travel and optional yaw. Its composed frame must be positive uniform and world-Y-up. Jump/gravity remain in CharacterMotor; no velocity fallback or accumulated blocked motion.",
            "fields":{"rig":{"type":"entity_id","requires":[ROOT_MOTION],"graph_authority":[ANIMATION_BLEND_GRAPH,ANIMATION_CONTROLLER]}},
            "admission":{
                "root_motion_axes":[true,false,true],
                "rig_hierarchy":"Strict nonphysical descendant of this body; positive local scales; exactly aligned body-local X/Z pivot; vertical offset allowed",
                "frame":"Positive uniform world-Y-up composed frame without shear",
                "matrix_entry_absolute_maximum":100000,
                "relative_frame_tolerance":0.00001,
                "upright_squared_error_maximum":0.00000001,
                "conversion":"Pre-turn composed rig vector transform, explicitly projected to world X/Z"
            }
        }), validate_binding)?;
        builder.register_component::<CharacterRootMotionState>(CHARACTER_ROOT_MOTION_STATE, json!({
            "scope":"runtime", "requires":[CHARACTER_ROOT_MOTION],
            "description":"Read-only last submitted sample. Retains the historical pre-turn rig basis; restore recomputes the world request and compares it to the physics-owned receipt. This verifies consistency, not authenticity of history.",
            "fields":{"rig":{"type":"entity_id"},"admitted_tick":"absolute simulation tick at bridge admission", "sample":"null before the first tick, then {tick,rig_matrix_before:column-major float4x4,local_delta:float3,requested_displacement:world float3,delta_yaw:radians}"}
        }), validate_state)?;
        builder.register_component_clock_fields::<CharacterRootMotionState>(
            CHARACTER_ROOT_MOTION_STATE,
            engine_core::ClockFields::new(&["/admitted_tick", "/sample/tick"]),
        )?;
        builder
            .model_registry_mut()
            .register_scene_validator("engine.physics.character_root_motion@1", validate_scene)?;
        builder
            .model_registry_mut()
            .declare_builtin_scene_validator_reads(
                "engine.physics.character_root_motion@1",
                &[],
                &[(
                    &[CHARACTER_ROOT_MOTION],
                    &[CHARACTER_ROOT_MOTION, ROOT_MOTION, "engine.transform3d@1"],
                )],
                Some(&[CHARACTER_ROOT_MOTION]),
            )?;
        builder
            .model_registry_mut()
            .declare_builtin_scene_validator_watch(
                "engine.physics.character_root_motion@1",
                &[CHARACTER_ROOT_MOTION, ROOT_MOTION, "engine.transform3d@1"],
                &[],
                true,
                true,
            )?;
        builder.add_startup_system(
            SystemDescriptor::new("physics.root_motion.initialize")
                .after("features.initialize")
                .after("physics.initialize")
                .reads(CHARACTER_ROOT_MOTION)
                .writes(CHARACTER_ROOT_MOTION_STATE),
            initialize,
        )?;
        builder.add_system(
            SystemDescriptor::new("physics.root_motion")
                .after("features.animation_blend")
                .after("features.motion_warp")
                .before("physics.step")
                .reads(CHARACTER_ROOT_MOTION)
                .reads(ROOT_MOTION_STATE)
                .reads("engine.transform3d@1")
                .writes(CHARACTER_MOTION)
                .writes(CHARACTER_ROOT_MOTION_STATE),
            update,
        )?;
        builder.add_system(
            SystemDescriptor::new("physics.root_motion.complete")
                .after("physics.step")
                .before("features.follow_camera")
                .before("features.ui")
                .reads(CHARACTER_ROOT_MOTION_STATE)
                .reads(CHARACTER_MOTION)
                .reads(ROOT_MOTION_STATE),
            |world, context| validate_completed(world, Some(context.tick)),
        )?;
        builder.add_restore_validator(validate_restored);
        Ok(())
    }
}

fn validate_binding(binding: &CharacterRootMotion) -> Result<(), String> {
    if binding.rig.len() != 36
        || !binding.rig.bytes().enumerate().all(|(i, c)| {
            if [8, 13, 18, 23].contains(&i) {
                c == b'-'
            } else {
                c.is_ascii_digit() || (b'a'..=b'f').contains(&c)
            }
        })
    {
        return Err("Character root-motion rig must be a canonical entity UUID".into());
    }
    Ok(())
}

fn validate_frame(matrix: Mat4) -> Result<(), String> {
    let axes = [
        matrix.x_axis.truncate(),
        matrix.y_axis.truncate(),
        matrix.z_axis.truncate(),
    ];
    let lengths = axes.map(|axis| axis.length_squared());
    let maximum = lengths.into_iter().fold(0_f32, f32::max);
    if !matrix.is_finite()
        || matrix
            .to_cols_array()
            .iter()
            .any(|value| value.abs() > 100_000.)
        || matrix.determinant() <= 0.
        || maximum <= 0.
        || matrix.x_axis.w != 0.
        || matrix.y_axis.w != 0.
        || matrix.z_axis.w != 0.
        || matrix.w_axis.w != 1.
        || lengths
            .iter()
            .any(|length| (*length - maximum).abs() > maximum * 1e-5)
        || axes[0].dot(axes[1]).abs() > maximum * 1e-5
        || axes[0].dot(axes[2]).abs() > maximum * 1e-5
        || axes[1].dot(axes[2]).abs() > maximum * 1e-5
        || (axes[1].normalize() - Vec3::Y).length_squared() > 1e-8
    {
        return Err("Character root-motion rig needs a positive uniform world-Y-up composed frame without shear".into());
    }
    Ok(())
}

fn world_request(matrix: Mat4, delta: [f32; 3]) -> [f32; 3] {
    let moved = matrix.transform_vector3(Vec3::from_array(delta));
    // The upright admission tolerance permits tiny off-plane roundoff. This
    // planar bridge deliberately projects X/Z; controller gravity owns world Y.
    [moved.x, 0., moved.z]
}

fn validate_state(state: &CharacterRootMotionState) -> Result<(), String> {
    if state.admitted_tick > MAX_TICK {
        return Err("Character root-motion admission exceeds the clock bound".into());
    }
    validate_binding(&CharacterRootMotion {
        rig: state.rig.clone(),
    })?;
    if let Some(sample) = &state.sample {
        let matrix = Mat4::from_cols_array_2d(&sample.rig_matrix_before);
        validate_frame(matrix)?;
        if sample.tick > MAX_TICK
            || sample.tick < state.admitted_tick
            || sample.local_delta.iter().any(|v| !v.is_finite())
            || sample.local_delta[1] != 0.
            || !sample.delta_yaw.is_finite()
            || sample.delta_yaw.abs() > engine_features::MAX_ROOT_MOTION_YAW
            || sample.requested_displacement != world_request(matrix, sample.local_delta)
            || sample.requested_displacement.iter().any(|v| !v.is_finite())
        {
            return Err("Character root-motion sample has invalid tick, planar intent or pre-turn conversion".into());
        }
    }
    Ok(())
}

struct FrameNode {
    parent: Option<String>,
    transform: Option<Transform>,
    physical: bool,
}

/// Compose in the same ancestor-first order as EngineWorld::world_matrix. This
/// accessor keeps authored and live hierarchy admission on one implementation.
fn rig_frame(
    body: &str,
    rig: &str,
    get: impl Fn(&str) -> Result<FrameNode, String>,
) -> Result<Mat4, String> {
    let mut chain: Vec<Option<Transform>> = Vec::new();
    let mut cursor = Some(rig.to_owned());
    let mut seen = BTreeSet::new();
    let mut found_body = false;
    while let Some(id) = cursor {
        if !seen.insert(id.clone()) {
            return Err("Character rig hierarchy contains a cycle".into());
        }
        let node = get(&id)?;
        if id == body {
            if id == rig {
                return Err("Character rig must be separate from the capsule body".into());
            }
            let mut relative = Mat4::IDENTITY;
            for transform in chain.iter().rev().flatten() {
                relative *= Mat4::from_scale_rotation_translation(
                    Vec3::from_array(transform.scale),
                    Quat::from_array(transform.rotation),
                    Vec3::from_array(transform.translation),
                );
            }
            // An offset visual pivot would orbit when the capsule turns even
            // with zero requested travel. Keep both planar origins identical.
            if relative.w_axis.x != 0. || relative.w_axis.z != 0. {
                return Err("Character rig origin must align exactly with the body's X/Z pivot; a vertical feet offset is allowed".into());
            }
            found_body = true;
        } else if !found_body && node.physical {
            return Err("Character rig and intervening anchors must be nonphysical".into());
        }
        if node
            .transform
            .as_ref()
            .is_some_and(|t| t.scale.iter().any(|v| !v.is_finite() || *v <= 0.))
        {
            return Err("Character rig ancestry requires positive local scales".into());
        }
        cursor = node.parent;
        chain.push(node.transform);
    }
    if !found_body {
        return Err("Character root-motion rig must descend from its body".into());
    }
    let mut matrix = Mat4::IDENTITY;
    for transform in chain.into_iter().rev().flatten() {
        matrix *= Mat4::from_scale_rotation_translation(
            Vec3::from_array(transform.scale),
            Quat::from_array(transform.rotation),
            Vec3::from_array(transform.translation),
        );
    }
    validate_frame(matrix)?;
    Ok(matrix)
}

fn validate_definition(definition: &RootMotion) -> Result<(), String> {
    if definition.rotation || definition.axes != [true, false, true] {
        return Err("Character root-motion bridge requires axes [true,false,true]; controller jump/gravity own Y".into());
    }
    Ok(())
}

fn validate_scene(scene: &Scene) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let mut rigs = BTreeSet::new();
    for (id, entity) in &scene.entities {
        let Some(value) = entity.components.get(CHARACTER_ROOT_MOTION) else {
            continue;
        };
        let result = (|| -> Result<(), String> {
            let binding: CharacterRootMotion =
                serde::Deserialize::deserialize(value).map_err(|e| e.to_string())?;
            if !rigs.insert(binding.rig.clone()) {
                return Err("A root-motion rig can drive only one character".into());
            }
            let rig = scene
                .entities
                .get(&binding.rig)
                .ok_or("Character root-motion rig is missing")?;
            if !rig.components.contains_key(ANIMATION_BLEND_GRAPH)
                && !rig.components.contains_key(ANIMATION_CONTROLLER)
            {
                return Err(
                    "Character root-motion rig requires a blend graph or animation controller"
                        .into(),
                );
            }
            let definition: RootMotion = serde_json::from_value(
                rig.components
                    .get(ROOT_MOTION)
                    .ok_or("Character rig requires RootMotion")?
                    .clone(),
            )
            .map_err(|e| e.to_string())?;
            validate_definition(&definition)?;
            rig_frame(id, &binding.rig, |id| {
                let node = scene
                    .entities
                    .get(id)
                    .ok_or("Character rig ancestor is missing")?;
                Ok(FrameNode {
                    parent: node.parent.clone(),
                    physical: node.components.contains_key(RIGID_BODY),
                    transform: node
                        .components
                        .get("engine.transform3d@1")
                        .map(|v| serde::Deserialize::deserialize(v).map_err(|e| e.to_string()))
                        .transpose()?,
                })
            })?;
            Ok(())
        })();
        if let Err(message) = result {
            diagnostics.push(Diagnostic::new(
                "physics_character_root_motion",
                format!("/entities/{id}/components/{CHARACTER_ROOT_MOTION}"),
                message,
            ));
        }
    }
    diagnostics
}

fn current_frame(
    world: &EngineWorld,
    body: &str,
    binding: &CharacterRootMotion,
) -> Result<Mat4, String> {
    validate_binding(binding)?;
    if world.get::<crate::CharacterBalance>(body).is_some()
        || world.get::<CharacterController>(body).is_none()
        || world.get::<CharacterMotion>(body).is_none()
    {
        return Err(
            "Character root-motion binding requires a controller and displacement motor".into(),
        );
    }
    active_animation_graph(world, &binding.rig)?;
    validate_definition(
        world
            .get::<RootMotion>(&binding.rig)
            .ok_or("Character rig requires RootMotion")?,
    )?;
    rig_frame(body, &binding.rig, |id| {
        Ok(FrameNode {
            parent: world.parent(id).map(str::to_owned),
            transform: world.get::<Transform>(id).cloned(),
            physical: world.get::<RigidBody>(id).is_some(),
        })
    })
}

fn initialize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<CharacterRootMotion>() {
        return Ok(());
    }
    for id in world.query::<CharacterRootMotion>() {
        let binding = world.get::<CharacterRootMotion>(&id).unwrap().clone();
        current_frame(world, &id, &binding)?;
        world.insert(
            &id,
            CharacterRootMotionState {
                rig: binding.rig,
                admitted_tick: world.tick(),
                sample: None,
            },
        )?;
    }
    Ok(())
}

fn update(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<CharacterRootMotion>() {
        return Ok(());
    }
    let mut prepared = Vec::new();
    let mut rigs = BTreeSet::new();
    for id in world.query::<CharacterRootMotion>() {
        let binding = world.get::<CharacterRootMotion>(&id).unwrap();
        if !rigs.insert(binding.rig.clone()) {
            return Err("Root-motion rig has multiple character consumers".into());
        }
        let matrix = current_frame(world, &id, binding)?;
        let output = world
            .get::<RootMotionState>(&binding.rig)
            .ok_or("Character rig has no sampled root motion")?;
        if output.sampled_tick != context.tick
            || world
                .get::<CharacterRootMotionState>(&id)
                .and_then(|s| s.sample.as_ref())
                .is_some_and(|s| s.tick >= context.tick)
        {
            return Err(
                "Character bridge requires fresh root motion and cannot consume it twice".into(),
            );
        }
        let (local_delta, delta_yaw) =
            engine_features::resolved_root_motion_intent(world, &binding.rig)?;
        let sample = CharacterRootMotionSample {
            tick: context.tick,
            rig_matrix_before: matrix.to_cols_array_2d(),
            local_delta,
            requested_displacement: world_request(matrix, local_delta),
            delta_yaw,
        };
        let state = CharacterRootMotionState {
            rig: binding.rig.clone(),
            admitted_tick: world
                .get::<CharacterRootMotionState>(&id)
                .map_or(context.tick, |state| state.admitted_tick),
            sample: Some(sample),
        };
        validate_state(&state)?;
        prepared.push((id, state));
    }
    for (id, state) in prepared {
        let sample = state.sample.as_ref().unwrap();
        submit_character_motion(
            world,
            &id,
            CharacterMotionRequest {
                tick: sample.tick,
                displacement: sample.requested_displacement,
                delta_yaw: sample.delta_yaw,
            },
        )?;
        world.insert(&id, state)?;
    }
    Ok(())
}

fn validate_restored(world: &EngineWorld) -> Result<(), String> {
    validate_completed(world, world.tick().checked_sub(1))
}

fn validate_completed(world: &EngineWorld, sampled_tick: Option<u64>) -> Result<(), String> {
    let has_root = world.has_component_type::<CharacterRootMotion>();
    let has_state = world.has_component_type::<CharacterRootMotionState>();
    if !has_root && !has_state {
        return Ok(());
    }
    let mut rigs = BTreeSet::new();
    if has_root {
        for (view, binding) in world.iter_views_with::<CharacterRootMotion>() {
            let id = view.id();
            current_frame(world, id, binding)?;
            if !rigs.insert(&binding.rig) {
                return Err("Root-motion rig has multiple character consumers".into());
            }
            let state = view
                .get::<CharacterRootMotionState>()
                .ok_or("Missing character root-motion state; bind before the bridge update")?;
            validate_state(state)?;
            if state.rig != binding.rig || state.admitted_tick > world.tick() {
                return Err("Character root-motion state binding changed".into());
            }
            let receipt = view.get::<CharacterMotion>().unwrap().receipt.as_ref();
            match (&state.sample, receipt) {
                (None, None)
                    if world.tick() == state.admitted_tick
                        && sampled_tick.is_none_or(|tick| tick < state.admitted_tick) => {}
                (Some(sample), Some(receipt)) => {
                    let output = world
                        .get::<RootMotionState>(&binding.rig)
                        .ok_or("Missing sampled root motion")?;
                    let (local_delta, delta_yaw) =
                        engine_features::resolved_root_motion_intent(world, &binding.rig)?;
                    if Some(sample.tick) != sampled_tick
                        || sample.tick != receipt.tick
                        || output.sampled_tick != sample.tick
                        || local_delta != sample.local_delta
                        || delta_yaw != sample.delta_yaw
                        || receipt.requested_displacement != sample.requested_displacement
                        || receipt.delta_yaw != sample.delta_yaw
                    {
                        return Err("Character animation sample disagrees with current root motion or physics receipt".into());
                    }
                }
                _ => {
                    return Err(
                        "Character root-motion sample and physics receipt are incomplete".into(),
                    );
                }
            }
        }
    }
    if has_state {
        for (view, _) in world.iter_views_with::<CharacterRootMotionState>() {
            if view.get::<CharacterRootMotion>().is_none() {
                return Err("Orphaned character root-motion state".into());
            }
        }
    }
    Ok(())
}
