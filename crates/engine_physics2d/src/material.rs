//! Reconcile material edits without reallocating physical bodies or colliders.
use engine_core::{
    EngineBuilder, EngineWorld,
    deferred_commands::EntityLifetime,
    physics_material::{MaterialCombineRule, PhysicsMaterialSample},
};
use rapier2d::prelude::*;

pub type PhysicsMaterial2d = engine_core::physics_material::PhysicsMaterial<2>;
pub const PHYSICS_MATERIAL: &str = "engine.physics_material2d@1";
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    engine_core::physics_material::register::<2>(
        builder,
        PHYSICS_MATERIAL,
        crate::RIGID_BODY2D,
        crate::COLLIDER2D,
    )
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    engine_core::physics_material::validate_world::<2, crate::RigidBody2d, crate::Collider2d>(world)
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
    material: Option<&PhysicsMaterial2d>,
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
pub(crate) fn validate_backend(
    collider: &Collider,
    friction: f32,
    restitution: f32,
    material: Option<&PhysicsMaterial2d>,
) -> Result<(), String> {
    if let Some(material) = material {
        material.validate()?;
    }
    if !matches(collider, resolved(friction, restitution, material)) {
        return Err("Physics material disagrees with solver checkpoint".into());
    }
    Ok(())
}
/// Inspect resolved values before contact-pair combination; never samples pending edits.
pub fn physics_material(world: &EngineWorld, id: &str) -> Result<PhysicsMaterialSample, String> {
    let state = world
        .resource::<crate::state::PhysicsState>()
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
    let has_material = world.has_component_type::<PhysicsMaterial2d>();
    if !legacy_material_dirty && !has_material {
        let state = world.resource::<crate::state::PhysicsState>().unwrap();
        if state.clean_no_physics_material && state.material_links_valid {
            return Ok(());
        }
    }
    if !legacy_material_dirty {
        let state = world.resource::<crate::state::PhysicsState>().unwrap();
        if state.material_links_valid {
            let mut seen = 0usize;
            let mut seen_existing = 0usize;
            let mut any_diff = false;
            if has_material {
                for (handle, material) in world.iter_handles::<PhysicsMaterial2d>() {
                    seen += 1;
                    let Some(idx) = state.links.index_by_handle_trusted(handle).or_else(|| {
                        let id = world.entity_id(handle)?;
                        state.links.index_by_handle_checked(handle, id)
                    }) else {
                        any_diff = true;
                        break;
                    };
                    let link = &state.links.entries()[idx].value;
                    if link.physics_material.is_some() {
                        seen_existing += 1;
                    }
                    if link.physics_material.as_ref() != Some(material)
                        || !matches(
                            &state.world.colliders[link.collider],
                            resolved(
                                link.collider_config.friction,
                                link.collider_config.restitution,
                                Some(material),
                            ),
                        )
                    {
                        any_diff = true;
                        break;
                    }
                }
            }
            if !any_diff
                && seen == state.physics_material_link_count
                && seen_existing == state.physics_material_link_count
            {
                return Ok(());
            }
        }
    }
    let (mut desired, need_full_scan) = {
        let state = world.resource::<crate::state::PhysicsState>().unwrap();
        let mut desired: Vec<(usize, PhysicsMaterial2d)> = Vec::new();
        let mut seen_existing = 0usize;
        if has_material {
            for (handle, material) in world.iter_handles::<PhysicsMaterial2d>() {
                let id = world.entity_id(handle).unwrap();
                let idx = state
                    .links
                    .index_by_handle_trusted(handle)
                    .or_else(|| state.links.index_by_handle_checked(handle, id))
                    .expect("2D physics link for PhysicsMaterial2d");
                if state.links.entries()[idx].value.physics_material.is_some() {
                    seen_existing += 1;
                }
                desired.push((idx, material.clone()));
            }
        }
        let need_full_scan = legacy_material_dirty
            || !state.material_links_valid
            || seen_existing != state.physics_material_link_count;
        (desired, need_full_scan)
    };
    if desired.windows(2).any(|w| w[0].0 >= w[1].0) {
        desired.sort_unstable_by_key(|(idx, _)| *idx);
    }
    let desired_count = desired.len();
    let state = world.resource_mut::<crate::state::PhysicsState>().unwrap();
    let mut mutated = false;
    if need_full_scan {
        for (idx, entry) in state.links.entries_mut().iter_mut().enumerate() {
            let link = &mut entry.value;
            let material = desired
                .binary_search_by_key(&idx, |(i, _)| *i)
                .ok()
                .map(|pos| &desired[pos].1);
            let values = resolved(
                link.collider_config.friction,
                link.collider_config.restitution,
                material,
            );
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
            if link.physics_material.as_ref() != material {
                mutated = true;
            }
            link.physics_material = material.cloned();
        }
    } else {
        for (idx, mat) in desired {
            let link = &mut state.links.get_index_mut(idx).value;
            let values = resolved(
                link.collider_config.friction,
                link.collider_config.restitution,
                Some(&mat),
            );
            if !matches(&state.world.colliders[link.collider], values) {
                mutated = true;
                let collider = &mut state.world.colliders[link.collider];
                collider.set_friction(values.0);
                collider.set_restitution(values.1);
                collider.set_friction_combine_rule(values.2);
                collider.set_restitution_combine_rule(values.3);
                let groups = collider.collision_groups();
                collider.set_collision_groups(InteractionGroups::new(
                    !groups.memberships,
                    groups.filter,
                    InteractionTestMode::And,
                ));
                collider.set_collision_groups(groups);
                state.world.bodies[link.body].wake_up(true);
            }
            if link.physics_material.as_ref() != Some(&mat) {
                mutated = true;
            }
            link.physics_material = Some(mat);
        }
    }
    if mutated {
        state.invalidate_character_cache();
        state.invalidate_live_validation();
        state.contacts_synced_live = false;
    }
    state.clean_no_physics_material = desired_count == 0;
    state.physics_material_link_count = desired_count;
    state.material_links_valid = true;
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
