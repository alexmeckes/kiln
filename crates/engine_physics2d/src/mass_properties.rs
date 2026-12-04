//! In-place reconciliation preserves solver allocation and no-op history.
use engine_core::{
    EngineBuilder, EngineWorld,
    body_mass_properties::{BodyInertia, BodyMassPropertiesSample},
    deferred_commands::EntityLifetime,
};
use rapier2d::prelude::*;
use std::collections::BTreeMap;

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
    for (id, settings) in world.iter::<BodyMassProperties2d>() {
        settings.validate()?;
        if !world.get::<crate::RigidBody2d>(id).is_some_and(|body| {
            body.kind == crate::BodyKind2d::Dynamic
                && world.get::<crate::CharacterController2d>(id).is_none()
                && world.get::<crate::TopDownController2d>(id).is_none()
                && world.get::<crate::CharacterPlatform2d>(id).is_none()
        }) {
            return Err("Mass properties require an ordinary dynamic body".into());
        }
    }
    Ok(())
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
    let mut desired: BTreeMap<String, Option<BodyMassProperties2d>> = world
        .iter::<BodyMassProperties2d>()
        .map(|(id, settings)| (id.to_owned(), Some(settings.clone())))
        .collect();
    let state = world.resource_mut::<crate::state::PhysicsState>().unwrap();
    // Removed components must also reconcile back to automatic properties.
    for (id, link) in &state.links {
        if link.mass_properties.is_some() {
            desired.entry(id.clone()).or_insert(None);
        }
    }
    // Preflight every selected body before publishing changes. No-op settings
    // must not touch backend allocations or reset sleep/contact history.
    let mut updates = vec![];
    for (id, settings) in desired {
        let link = &state.links[&id];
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
        updates.push((id, settings, properties));
    }
    // Publish only after every selected distribution has resolved successfully.
    for (id, settings, properties) in updates {
        let link = state.links.get_mut(&id).unwrap();
        if let Some(properties) = properties {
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
        link.mass_properties = settings;
        link.shape_proof.update_mass(
            link.mass_properties.clone(),
            state.world.colliders[link.collider].mass_properties(),
        );
    }
    Ok(())
}
