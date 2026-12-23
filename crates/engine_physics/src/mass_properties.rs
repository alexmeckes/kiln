//! In-place reconciliation preserves solver allocation and no-op history.
use engine_core::{
    EngineBuilder, EngineWorld,
    body_mass_properties::{BodyInertia, BodyMassPropertiesSample},
    deferred_commands::EntityLifetime,
};
use rapier3d::prelude::*;

/// Optional body-local center and inertia for ordinary 3D dynamic bodies.
pub type BodyMassProperties3d = engine_core::body_mass_properties::BodyMassProperties<3>;
/// Registered authored component name.
pub const BODY_MASS_PROPERTIES: &str = "engine.body_mass3d@1";

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    engine_core::body_mass_properties::register::<3>(
        builder,
        BODY_MASS_PROPERTIES,
        crate::RIGID_BODY,
        &[
            "engine.character_controller@1",
            "engine.character_platform@1",
        ],
    )
}

pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    engine_core::body_mass_properties::validate_world::<3>(world, |view| {
        view.get::<crate::RigidBody>().is_some_and(|body| {
            body.kind == "dynamic"
                && view.get::<crate::CharacterController>().is_none()
                && view.get::<crate::CharacterPlatform>().is_none()
        })
    })
}

/// Derive automatic properties from the actual scaled collider, then replace only
/// explicitly selected values. The collider remains geometrically centered.
pub(crate) fn resolve(
    shape: &SharedShape,
    mass: f32,
    settings: Option<&BodyMassProperties3d>,
) -> Result<MassProperties, String> {
    let mut result = ColliderBuilder::new(shape.clone())
        .mass(mass)
        .build()
        .mass_properties();
    if let Some(settings) = settings {
        settings.validate()?;
        if let Some(center) = settings.center_of_mass {
            result.local_com = Vector::from_array(center);
        }
        if let Some(inertia) = &settings.inertia {
            result = MassProperties::with_principal_inertia_frame(
                result.local_com,
                mass,
                Vector::from_array(inertia.principal),
                Rotation::from_array(inertia.rotation).normalize(),
            );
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
        .resource::<crate::PhysicsState>()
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
        center_of_mass: properties.local_com.to_array(),
        world_center_of_mass: world_center.to_array(),
        inertia: BodyInertia {
            principal: properties.principal_inertia().to_array(),
            rotation: properties.principal_inertia_local_frame.to_array(),
        },
    })
}

pub(crate) fn reconcile(world: &mut EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<BodyMassProperties3d>()
        && world
            .resource::<crate::PhysicsState>()
            .unwrap()
            .clean_no_mass_properties
    {
        return Ok(());
    }
    let mut desired: Vec<(usize, Option<BodyMassProperties3d>)> = {
        let state = world.resource::<crate::PhysicsState>().unwrap();
        world
            .iter_handles::<BodyMassProperties3d>()
            .map(|(handle, settings)| {
                let id = world.entity_id(handle).unwrap();
                let idx = state
                    .links
                    .index_by_handle_checked(handle, id)
                    .expect("physics link for BodyMassProperties3d");
                (idx, Some(settings.clone()))
            })
            .collect()
    };
    let state = world.resource_mut::<crate::PhysicsState>().unwrap();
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
            != link.mass_properties.as_deref().cloned().unwrap_or_default();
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
        let boxed = settings.map(Box::new);
        if let Some(properties) = properties {
            mutated = true;
            let collider = &mut state.world.colliders[link.collider];
            if boxed
                .as_deref()
                .is_none_or(|settings| *settings == BodyMassProperties3d::default())
            {
                collider.set_mass(link.config.mass);
            } else {
                collider.set_mass_properties(properties);
            }
            let resolved_props = collider.mass_properties();
            let body = &mut state.world.bodies[link.body];
            body.recompute_mass_properties_from_colliders(&state.world.colliders);
            body.wake_up(true);
            link.validated_shape
                .update_mass(boxed.clone(), resolved_props);
        } else {
            link.validated_shape.set_mass_settings(boxed.clone());
        }
        link.mass_properties = boxed;
    }
    if mutated {
        state.invalidate_character_cache();
        state.invalidate_live_validation();
    }
    state.clean_no_mass_properties = !state.links.values().any(|l| l.mass_properties.is_some());
    Ok(())
}
