//! Presentation follows checkpointed rules. Mesh proportions never affect collision.
use crate::{Drone, OUTCOME, PLAYER, Phase, RIG, Relay, SignalState};
use engine_core::{EngineBuilder, EngineWorld, Material, SystemDescriptor, TickContext, Transform};
use engine_features::UiElement;
use engine_physics::CharacterMotor;
use glam::{Mat4, Quat, Vec3};
use std::collections::BTreeSet;

pub fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    crate::animation::register(builder)?;
    builder
        .model_registry_mut()
        .register_scene_validator("signal.rig_parent@1", validate_scene)?;
    builder
        .model_registry_mut()
        .declare_builtin_scene_validator_reads(
            "signal.rig_parent@1",
            &[engine_model::TRANSFORM],
            &[],
            None,
        )?;
    builder.add_named_restore_validator("signal.view", validate_world)?;
    builder.add_system(
        SystemDescriptor::new("signal.view")
            .after("signal.mission")
            .before("features.animation_machine")
            .before("features.animation_blend")
            .before("features.rig")
            .before("features.ui")
            .reads(engine_physics::CHARACTER_MOTOR)
            .writes(crate::animation::ANIMATION_STATE)
            .writes("engine.transform3d@1")
            .writes("engine.animation_parameters@1")
            .writes("engine.ui@1"),
        update,
    )?;
    Ok(())
}

fn validate_parent_matrix(matrix: Mat4) -> Result<(), String> {
    let (scale, rotation, translation) = matrix.to_scale_rotation_translation();
    let rebuilt = Mat4::from_scale_rotation_translation(scale, rotation, translation);
    let error = matrix
        .to_cols_array()
        .iter()
        .zip(rebuilt.to_cols_array())
        .map(|(a, b)| (a - b).abs())
        .fold(0_f32, f32::max);
    if !scale.is_finite()
        || scale.min_element() <= 0.
        || scale.max_element() - scale.min_element() > 1e-5 * scale.max_element()
        || error > 1e-4 * scale.max_element().max(1.)
    {
        return Err("Signal Run's follow rig parent must have positive uniform world scale without shear, so world-space facing is representable by a local rotation".into());
    }
    Ok(())
}

fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if let Some(parent) = world.parent(RIG) {
        validate_parent_matrix(world.world_matrix(parent)?)?;
    }
    Ok(())
}

fn validate_scene(scene: &engine_model::Scene) -> Vec<engine_model::Diagnostic> {
    let mut ancestors = Vec::new();
    let mut visited = BTreeSet::new();
    let mut parent = scene
        .entities
        .get(RIG)
        .and_then(|entity| entity.parent.as_deref());
    while let Some(id) = parent {
        if !visited.insert(id) {
            return Vec::new();
        }
        let Some(entity) = scene.entities.get(id) else {
            return Vec::new();
        };
        if let Some(transform) = entity
            .components
            .get("engine.transform3d@1")
            .and_then(|value| serde_json::from_value::<Transform>(value.clone()).ok())
        {
            ancestors.push(transform);
        }
        parent = entity.parent.as_deref();
    }
    let mut matrix = Mat4::IDENTITY;
    for transform in ancestors.iter().rev() {
        matrix *= Mat4::from_scale_rotation_translation(
            Vec3::from_array(transform.scale),
            Quat::from_array(transform.rotation),
            Vec3::from_array(transform.translation),
        );
    }
    match validate_parent_matrix(matrix) {
        Ok(()) => Vec::new(),
        Err(message) => vec![engine_model::Diagnostic::new(
            "signal_rig_parent",
            format!("/entities/{RIG}/parent"),
            message,
        )],
    }
}

fn update(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    if world.get::<Transform>(PLAYER).is_none() || world.get::<CharacterMotor>(PLAYER).is_none() {
        return Ok(());
    }
    let state = world.resource::<SignalState>().unwrap().clone();
    if world.get::<Transform>(RIG).is_some() {
        let capsule = world.world_matrix(PLAYER)?;
        let center = capsule.transform_point3(Vec3::ZERO);
        // Collider Y is total capsule height, including caps. Its physical ancestors
        // are already validated as positive uniform scale and the capsule is upright.
        let half_height = capsule.transform_vector3(Vec3::Y).length() * 0.5;
        crate::rules::set_world_position(world, RIG, center - Vec3::Y * half_height)?;
        let mut rotation = Quat::from_rotation_y(state.facing);
        if let Some(parent) = world.parent(RIG) {
            let (_, parent_rotation, _) =
                world.world_matrix(parent)?.to_scale_rotation_translation();
            rotation = (parent_rotation.inverse() * rotation).normalize();
        }
        world.get_mut::<Transform>(RIG).unwrap().rotation = rotation.to_array();
    }
    let ended = state.phase != Phase::Playing;
    if world
        .get::<UiElement>(OUTCOME)
        .is_some_and(|banner| banner.visible != ended)
    {
        world.get_mut::<UiElement>(OUTCOME).unwrap().visible = ended;
    }
    let motor = world.get::<CharacterMotor>(PLAYER).unwrap().clone();
    let clip = crate::animation::update_inputs(world, &state, &motor)?;
    if world
        .get::<engine_features::AnimationParameters>(RIG)
        .is_none()
        && world.get::<engine_features::Rig>(RIG).is_some()
    {
        // Older authored scenes remain playable while adopting a machine. Imported
        // characters use an explicit, inspectable mapping rather than code aliases.
        engine_features::play_rig(world, RIG, clip, 6)?;
    }
    for id in world.query::<Relay>() {
        let color = if world.get::<Relay>(&id).unwrap().activated {
            [0.15, 1., 0.65]
        } else {
            [1., 0.52, 0.12]
        };
        if let Some(material) = world.get_mut::<Material>(&id) {
            material.color = color;
        }
    }
    for id in world.query::<Drone>() {
        let health = world.get::<Drone>(&id).unwrap().health;
        if let Some(material) = world.get_mut::<Material>(&id) {
            material.color = match health {
                0 => [0.12, 0.16, 0.2],
                1 => [1., 0.55, 0.1],
                _ => [1., 0.18, 0.25],
            };
        }
    }
    Ok(())
}
