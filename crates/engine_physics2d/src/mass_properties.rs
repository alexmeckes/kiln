//! In-place reconciliation preserves solver allocation and no-op history.
use engine_core::{
    EngineBuilder, EngineWorld,
    body_mass_properties::{BodyInertia, BodyMassPropertiesSample},
    deferred_commands::EntityLifetime,
};
use rapier2d::prelude::*;

/// Optional body-local center and inertia for ordinary XY dynamic bodies.
pub type BodyMassProperties2d = engine_core::body_mass_properties::BodyMassProperties<2>;
/// Registered authored component name.
pub const BODY_MASS_PROPERTIES: &str = "engine.body_mass2d@1";

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    engine_core::body_mass_properties::register::<2>(
        builder,
        BODY_MASS_PROPERTIES,
        crate::RIGID_BODY2D,
        &[
            "engine.character_controller2d@1",
            "engine.top_down_controller2d@1",
            "engine.character_platform2d@1",
        ],
    )
}

pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    engine_core::body_mass_properties::validate_world::<2>(world, |view| {
        view.get::<crate::RigidBody2d>().is_some_and(|body| {
            body.kind == crate::BodyKind2d::Dynamic
                && view.get::<crate::CharacterController2d>().is_none()
                && view.get::<crate::TopDownController2d>().is_none()
                && view.get::<crate::CharacterPlatform2d>().is_none()
        })
    })
}

/// Derive automatic properties from the actual scaled collider, then replace only
/// explicitly selected values. The collider remains geometrically centered.
pub(crate) fn resolve(
    shape: &SharedShape,
    mass: f32,
    settings: Option<&BodyMassProperties2d>,
) -> Result<MassProperties, String> {
    let mut result = ColliderBuilder::new(shape.clone())
        .mass(mass)
        .build()
        .mass_properties();
    if let Some(settings) = settings {
        settings.validate()?;
        if let Some(center) = settings.center_of_mass {
            result.local_com = Vector::new(center[0], center[1]);
        }
        if let Some(inertia) = &settings.inertia {
            result = MassProperties::new(result.local_com, mass, inertia.principal[2]);
        }
    }
    Ok(result)
}

/// Inspect the last reconciled collider distribution, before axis locks.
/// Pending component edits are not sampled; disabled bodies retain their settings.
pub fn body_mass_properties(
    world: &EngineWorld,
    id: &str,
) -> Result<BodyMassPropertiesSample, String> {
    let state = world
        .resource::<crate::state::PhysicsState>()
        .ok_or("Missing dimensional physics solver")?;
    let link = state.links.get(id).ok_or("Unknown physical body")?;
    let properties = state.world.colliders[link.collider].mass_properties();
    let world_center = state.world.bodies[link.body].position() * properties.local_com;
    Ok(BodyMassPropertiesSample {
        target: EntityLifetime {
            entity_id: id.into(),
            generation: link.generation,
        },
        enabled: link.enabled,
        mass: properties.mass(),
        center_of_mass: [properties.local_com.x, properties.local_com.y, 0.],
        world_center_of_mass: [world_center.x, world_center.y, 0.],
        inertia: BodyInertia {
            principal: [0., 0., properties.principal_inertia()],
            rotation: [0., 0., 0., 1.],
        },
    })
}

pub(crate) fn reconcile(world: &mut EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<BodyMassProperties2d>()
        && world
            .resource::<crate::state::PhysicsState>()
            .unwrap()
            .clean_no_mass_properties
    {
        return Ok(());
    }
    let mut desired: Vec<(usize, Option<BodyMassProperties2d>)> = {
        let state = world.resource::<crate::state::PhysicsState>().unwrap();
        world
            .iter_handles::<BodyMassProperties2d>()
            .map(|(handle, settings)| {
                let id = world.entity_id(handle).unwrap();
                let idx = state
                    .links
                    .index_by_handle_checked(handle, id)
                    .expect("2D physics link for BodyMassProperties2d");
                (idx, Some(settings.clone()))
            })
            .collect()
    };
    let state = world.resource_mut::<crate::state::PhysicsState>().unwrap();
    // Removed components must also reconcile back to automatic properties.
    if !state.clean_no_mass_properties {
        let before_len = desired.len();
        for (idx, entry) in state.links.entries().iter().enumerate() {
            if entry.value.mass_properties.is_some()
                && desired[..before_len]
                    .binary_search_by_key(&idx, |&(i, _)| i)
                    .is_err()
            {
                desired.push((idx, None));
            }
        }
        if desired.len() > before_len {
            desired.sort_unstable_by_key(|&(idx, _)| idx);
        }
    }
    if desired.is_empty() {
        state.clean_no_mass_properties = true;
        return Ok(());
    }
    // Preflight every selected body before publishing changes. No-op settings
    // must not touch backend allocations or reset sleep/contact history.
    let mut updates = vec![];
    for (idx, settings) in desired {
        let link = &state.links.entries()[idx].value;
        let changed = settings.clone().unwrap_or_default()
            != link.mass_properties.clone().unwrap_or_default();
        let properties = if changed {
            Some(resolve(
                state.world.colliders[link.collider].shared_shape(),
                link.config.mass,
                settings.as_ref(),
            )?)
        } else {
            None
        };
        updates.push((idx, settings, properties));
    }
    let mut mutated = false;
    // Publish only after every selected distribution has resolved successfully.
    for (idx, settings, properties) in updates {
        let link = &mut state.links.get_index_mut(idx).value;
        if let Some(properties) = properties {
            mutated = true;
            let collider = &mut state.world.colliders[link.collider];
            if settings
                .as_ref()
                .is_none_or(|settings| *settings == BodyMassProperties2d::default())
            {
                collider.set_mass(link.config.mass);
            } else {
                collider.set_mass_properties(properties);
            }
            let body = &mut state.world.bodies[link.body];
            body.recompute_mass_properties_from_colliders(&state.world.colliders);
            body.wake_up(true);
        }
        if link.mass_properties != settings {
            mutated = true;
        }
        link.mass_properties = settings;
        link.shape_proof.update_mass(
            link.mass_properties.clone(),
            state.world.colliders[link.collider].mass_properties(),
        );
    }
    if mutated {
        state.invalidate_character_cache();
        state.invalidate_live_validation();
    }
    state.clean_no_mass_properties = !state.links.values().any(|l| l.mass_properties.is_some());
    Ok(())
}
