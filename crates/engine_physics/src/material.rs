//! Reconcile material edits without reallocating physical bodies or colliders.
use engine_core::{
    EngineBuilder, EngineWorld,
    deferred_commands::EntityLifetime,
    physics_material::{MaterialCombineRule, PhysicsMaterialSample},
};
use rapier3d::prelude::*;
use std::collections::BTreeMap;

pub type PhysicsMaterial3d = engine_core::physics_material::PhysicsMaterial<3>;
pub const PHYSICS_MATERIAL: &str = "engine.physics_material3d@1";
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    engine_core::physics_material::register::<3>(
        builder,
        PHYSICS_MATERIAL,
        crate::RIGID_BODY,
        crate::COLLIDER,
    )
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    for (view, material) in world.iter_views_with::<PhysicsMaterial3d>() {
        material.validate()?;
        if view.get::<crate::RigidBody>().is_none() || view.get::<crate::Collider>().is_none() {
            return Err(
                "Physics material requires a body and collider in the selected dimension".into(),
            );
        }
    }
    Ok(())
}
fn backend_rule(rule: MaterialCombineRule) -> CoefficientCombineRule {
    match rule {
        MaterialCombineRule::Average => CoefficientCombineRule::Average,
        MaterialCombineRule::Min => CoefficientCombineRule::Min,
        MaterialCombineRule::Multiply => CoefficientCombineRule::Multiply,
        MaterialCombineRule::Max => CoefficientCombineRule::Max,
    }
}
fn public_rule(rule: CoefficientCombineRule) -> Result<MaterialCombineRule, String> {
    match rule {
        CoefficientCombineRule::Average => Ok(MaterialCombineRule::Average),
        CoefficientCombineRule::Min => Ok(MaterialCombineRule::Min),
        CoefficientCombineRule::Multiply => Ok(MaterialCombineRule::Multiply),
        CoefficientCombineRule::Max => Ok(MaterialCombineRule::Max),
        _ => Err("Unsupported physics material combine rule in solver".into()),
    }
}
fn resolved(
    friction: f32,
    restitution: f32,
    material: Option<&PhysicsMaterial3d>,
) -> (f32, f32, CoefficientCombineRule, CoefficientCombineRule) {
    let material = material.cloned().unwrap_or_default();
    (
        material.friction.unwrap_or(friction),
        material.restitution.unwrap_or(restitution),
        backend_rule(material.friction_combine),
        backend_rule(material.restitution_combine),
    )
}
fn matches(
    collider: &Collider,
    values: (f32, f32, CoefficientCombineRule, CoefficientCombineRule),
) -> bool {
    collider.friction() == values.0
        && collider.restitution() == values.1
        && collider.friction_combine_rule() == values.2
        && collider.restitution_combine_rule() == values.3
}
#[inline]
pub(crate) fn validate_backend(
    collider: &Collider,
    friction: f32,
    restitution: f32,
    material: Option<&PhysicsMaterial3d>,
) -> Result<(), String> {
    let Some(material) = material else {
        if collider.friction() != friction
            || collider.restitution() != restitution
            || collider.friction_combine_rule() != CoefficientCombineRule::Average
            || collider.restitution_combine_rule() != CoefficientCombineRule::Average
        {
            return Err("Physics material disagrees with solver checkpoint".into());
        }
        return Ok(());
    };
    material.validate()?;
    if !matches(collider, resolved(friction, restitution, Some(material))) {
        return Err("Physics material disagrees with solver checkpoint".into());
    }
    Ok(())
}
/// Inspect resolved values before contact-pair combination; never samples pending edits.
pub fn physics_material(world: &EngineWorld, id: &str) -> Result<PhysicsMaterialSample, String> {
    let state = world
        .resource::<crate::PhysicsState>()
        .ok_or("Missing dimensional physics solver")?;
    let link = state.links.get(id).ok_or("Unknown physical body")?;
    let collider = &state.world.colliders[link.collider];
    Ok(PhysicsMaterialSample {
        target: EntityLifetime {
            entity_id: id.into(),
            generation: link.generation,
        },
        enabled: link.enabled,
        friction: collider.friction(),
        restitution: collider.restitution(),
        friction_combine: public_rule(collider.friction_combine_rule())?,
        restitution_combine: public_rule(collider.restitution_combine_rule())?,
    })
}
pub(crate) fn reconcile(
    world: &mut EngineWorld,
    legacy_material_dirty: bool,
) -> Result<(), String> {
    if !legacy_material_dirty
        && !world.has_component_type::<PhysicsMaterial3d>()
        && world
            .resource::<crate::PhysicsState>()
            .unwrap()
            .clean_no_physics_material
    {
        return Ok(());
    }
    let desired: BTreeMap<_, _> = world
        .iter::<PhysicsMaterial3d>()
        .map(|(id, material)| (id.to_owned(), material.clone()))
        .collect();
    let state = world.resource_mut::<crate::PhysicsState>().unwrap();
    let mut mutated = false;
    for (id, link) in &mut state.links {
        let material = desired.get(id);
        let values = resolved(link.config.friction, link.config.restitution, material);
        // Avoid even mutable backend access on no-op or fully masked legacy edits.
        if !matches(&state.world.colliders[link.collider], values) {
            mutated = true;
            let collider = &mut state.world.colliders[link.collider];
            collider.set_friction(values.0);
            collider.set_restitution(values.1);
            collider.set_friction_combine_rule(values.2);
            collider.set_restitution_combine_rule(values.3);
            // Material setters do not dirty narrow phase. Mark groups dirty without
            // changing final filtering: refresh cached/recycled contacts and wake
            // resting contact partners on the next physics step, even for fixed floors.
            let groups = collider.collision_groups();
            collider.set_collision_groups(InteractionGroups::new(
                !groups.memberships,
                groups.filter,
                InteractionTestMode::And,
            ));
            collider.set_collision_groups(groups);
            state.world.bodies[link.body].wake_up(true);
        }
        link.physics_material = material.cloned().map(Box::new);
    }
    if mutated {
        state.invalidate_character_cache();
    }
    state.clean_no_physics_material = desired.is_empty();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn supported_rule_pairs_have_declared_symmetric_precedence() {
        let rules = [
            MaterialCombineRule::Average,
            MaterialCombineRule::Min,
            MaterialCombineRule::Multiply,
            MaterialCombineRule::Max,
        ];
        for (a, ra) in rules.iter().enumerate() {
            for (b, rb) in rules.iter().enumerate() {
                let expected = match a.max(b) {
                    0 => 0.5,
                    1 => 0.2,
                    2 => 0.2 * 0.8,
                    _ => 0.8,
                };
                assert_eq!(
                    CoefficientCombineRule::combine(0.2, 0.8, backend_rule(*ra), backend_rule(*rb)),
                    expected
                );
                assert_eq!(
                    CoefficientCombineRule::combine(0.8, 0.2, backend_rule(*rb), backend_rule(*ra)),
                    expected
                );
            }
        }
    }
}
