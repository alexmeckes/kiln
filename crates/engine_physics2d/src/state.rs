//! Complete Rapier state plus stable authored-to-backend correspondence.
use crate::{BodyKind2d, Collider2d, Physics2dSettings, RigidBody2d, geometry, types::*};
use engine_core::{EngineWorld, Transform};
use rapier2d::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const BACKEND: &str =
    "rapier2d-0.36.0-parry2d-0.31.1-f32-enhanced-determinism-postcard1-character-tiles-v2";
type Pair = (String, String);

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BodyLink {
    pub body: RigidBodyHandle,
    pub collider: ColliderHandle,
    pub config: RigidBody2d,
    pub collider_config: Collider2d,
    /// World scale/depth used by the collider and presentation conversion.
    pub world_template: Transform,
    pub last_local: Transform,
    pub parent_matrix: Option<[[f32; 4]; 4]>,
    pub tiles: Option<crate::TileCollider2d>,
    pub character: Option<crate::CharacterController2d>,
    pub motor: Option<crate::CharacterMotor2d>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PhysicsState {
    backend: String,
    #[serde(with = "world_bytes")]
    pub world: PhysicsWorld,
    pub links: BTreeMap<String, BodyLink>,
    pub contacts: BTreeSet<Pair>,
    pub sensors: BTreeSet<Pair>,
}
impl Default for PhysicsState {
    fn default() -> Self {
        Self {
            backend: BACKEND.into(),
            world: PhysicsWorld::default(),
            links: BTreeMap::new(),
            contacts: BTreeSet::new(),
            sensors: BTreeSet::new(),
        }
    }
}
impl Clone for PhysicsState {
    fn clone(&self) -> Self {
        let bytes = postcard::to_allocvec(&self.world).expect("serializable Rapier2d state");
        Self {
            backend: self.backend.clone(),
            world: postcard::from_bytes(&bytes).expect("valid internal Rapier2d state"),
            links: self.links.clone(),
            contacts: self.contacts.clone(),
            sensors: self.sensors.clone(),
        }
    }
}
mod world_bytes {
    use super::*;
    use base64::{Engine, engine::general_purpose::STANDARD};
    const MAX_ENCODED: usize = 16 * 1024 * 1024;
    pub fn serialize<S: serde::Serializer>(
        world: &PhysicsWorld,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let bytes = postcard::to_allocvec(world).map_err(serde::ser::Error::custom)?;
        let encoded = STANDARD.encode(bytes);
        if encoded.len() > MAX_ENCODED {
            return Err(serde::ser::Error::custom(
                "2D solver checkpoint exceeds16MiB",
            ));
        }
        serializer.serialize_str(&encoded)
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<PhysicsWorld, D::Error> {
        let encoded = String::deserialize(deserializer)?;
        if encoded.len() > MAX_ENCODED {
            return Err(serde::de::Error::custom(
                "2D solver checkpoint exceeds16MiB",
            ));
        }
        let bytes = STANDARD.decode(encoded).map_err(serde::de::Error::custom)?;
        postcard::from_bytes(&bytes).map_err(serde::de::Error::custom)
    }
}
pub(crate) fn body_kind(config: &RigidBody2d, character: bool) -> RigidBodyType {
    if character {
        return RigidBodyType::KinematicPositionBased;
    }
    match config.kind {
        BodyKind2d::Dynamic => RigidBodyType::Dynamic,
        BodyKind2d::Fixed => RigidBodyType::Fixed,
        BodyKind2d::Kinematic => RigidBodyType::KinematicVelocityBased,
    }
}
pub(crate) fn locked_axes(config: &RigidBody2d) -> LockedAxes {
    if config.lock_rotation {
        LockedAxes::ROTATION_LOCKED
    } else {
        LockedAxes::empty()
    }
}
pub(crate) fn validate(state: &PhysicsState) -> Result<(), String> {
    if state.backend != BACKEND
        || state.links.len() > MAX_BODIES2D
        || state.world.bodies.len() != state.links.len()
        || state.world.colliders.len() != state.links.len()
        || !state.world.impulse_joints.is_empty()
        || state.world.multibody_joints.iter().next().is_some()
        || !state.world.soft_bodies.is_empty()
    {
        return Err("2D physics checkpoint backend/membership mismatch".into());
    }
    let mut bodies = BTreeSet::new();
    let mut colliders = BTreeSet::new();
    for link in state.links.values() {
        if !bodies.insert(link.body.into_raw_parts())
            || !colliders.insert(link.collider.into_raw_parts())
        {
            return Err("2D physics checkpoint has duplicate handles".into());
        }
        let body = state
            .world
            .bodies
            .get(link.body)
            .ok_or("2D physics missing body handle")?;
        let collider = state
            .world
            .colliders
            .get(link.collider)
            .ok_or("2D physics missing collider handle")?;
        validate_body(&link.config)?;
        validate_collider(&link.collider_config)?;
        geometry::validate_shape(&link.collider_config, &link.world_template)?;
        if let Some(matrix) = link.parent_matrix {
            geometry::validate_parent(glam::Mat4::from_cols_array_2d(&matrix))?;
        }
        if let Some(tile) = &link.tiles {
            crate::tiles::validate_geometry(
                tile,
                &link.config,
                &link.collider_config,
                &link.world_template,
            )?;
        }
        if link.character.is_some() != link.motor.is_some() {
            return Err("2D character state membership mismatch".into());
        }
        if let Some(character) = &link.character {
            crate::character::validate_geometry(
                character,
                &link.config,
                &link.collider_config,
                &link.world_template,
            )?;
            crate::character::validate_motor(link.motor.as_ref().unwrap())?;
        }
        let expected = geometry::collision_shape(
            &link.collider_config,
            &link.world_template,
            link.tiles.as_ref(),
        )
        .mass(link.config.mass)
        .build();
        let same_shape = postcard::to_allocvec(expected.shared_shape())
            .map_err(|e| e.to_string())?
            == postcard::to_allocvec(collider.shared_shape()).map_err(|e| e.to_string())?;
        if !body.translation().is_finite()
            || body.translation().abs().max_element() > 100000.
            || !body.rotation().re.is_finite()
            || !body.rotation().im.is_finite()
            || (body.rotation().length_squared() - 1.).abs() > 0.001
            || body.linvel().to_array() != link.config.velocity
            || body.angvel() != link.config.angular_velocity
            || body.body_type() != body_kind(&link.config, link.character.is_some())
            || body.locked_axes() != locked_axes(&link.config)
            || body.gravity_scale() != link.config.gravity_scale
            || body.linear_damping() != 0.
            || body.angular_damping() != 0.
            || body.dominance_group() != 0
            || body.additional_solver_iterations() != 0
            || body.soft_ccd_prediction() != 0.
            || body.user_force() != Vector::ZERO
            || body.user_torque() != 0.
            || body.mass_properties().additional_local_mprops.is_some()
            || body.mass_properties().local_mprops != expected.mass_properties()
            || !body.is_enabled()
            || !body.is_ccd_enabled()
            || body.colliders() != [link.collider]
            || collider.parent() != Some(link.body)
            || collider.position_wrt_parent() != Some(&Pose::IDENTITY)
            || collider.position() != body.position()
            || !same_shape
            || collider.mass_properties() != expected.mass_properties()
            || collider.friction() != link.collider_config.friction
            || collider.restitution() != link.collider_config.restitution
            || collider.contact_skin() != expected.contact_skin()
            || collider.friction_combine_rule() != expected.friction_combine_rule()
            || collider.restitution_combine_rule() != expected.restitution_combine_rule()
            || collider.active_hooks() != expected.active_hooks()
            || collider.active_events() != expected.active_events()
            || collider.contact_force_event_threshold() != expected.contact_force_event_threshold()
            || collider.is_sensor() != link.collider_config.sensor
            || !collider.is_enabled()
            || collider.collision_groups() != geometry::groups(&link.collider_config)
            || collider.solver_groups() != InteractionGroups::all()
            || collider.active_collision_types() != ActiveCollisionTypes::all()
            || link.last_local
                != geometry::local_from_pose(
                    body.position(),
                    &link.world_template,
                    link.parent_matrix,
                )
        {
            return Err("2D physics checkpoint backend disagrees with authored state".into());
        }
    }
    for (a, b) in state.contacts.iter().chain(&state.sensors) {
        if a >= b || !state.links.contains_key(a) || !state.links.contains_key(b) {
            return Err("2D physics checkpoint has invalid contact IDs".into());
        }
    }
    let (contacts, sensors) = pairs(state);
    if contacts != state.contacts || sensors != state.sensors {
        return Err("2D physics checkpoint contact cache disagrees with backend".into());
    }
    Ok(())
}
pub(crate) fn validate_restored(world: &EngineWorld) -> Result<(), String> {
    let state = world
        .resource::<PhysicsState>()
        .ok_or("Missing 2D physics state")?;
    let settings = world
        .resource::<Physics2dSettings>()
        .ok_or("Missing 2D physics settings")?;
    if state.world.gravity != Vector::from_array(settings.gravity)
        || postcard::to_allocvec(&state.world.integration_parameters).map_err(|e| e.to_string())?
            != postcard::to_allocvec(&IntegrationParameters::default())
                .map_err(|e| e.to_string())?
    {
        return Err("2D physics checkpoint simulation settings mismatch".into());
    }
    let ids = world.query::<RigidBody2d>();
    if ids.len() != state.links.len() {
        return Err("2D physics checkpoint scene membership mismatch; schedule body edits before physics2d.step".into());
    }
    for id in ids {
        let link = state
            .links
            .get(&id)
            .ok_or("2D physics checkpoint entity mismatch")?;
        if world.get::<RigidBody2d>(&id) != Some(&link.config)
            || world.get::<Collider2d>(&id) != Some(&link.collider_config)
            || world.get::<Transform>(&id) != Some(&link.last_local)
            || world.get::<crate::TileCollider2d>(&id) != link.tiles.as_ref()
            || world.get::<crate::CharacterController2d>(&id) != link.character.as_ref()
            || world.get::<crate::CharacterMotor2d>(&id) != link.motor.as_ref()
            || geometry::parent(world, &id)? != link.parent_matrix
        {
            return Err("2D physics checkpoint components disagree; schedule pose/config edits before physics2d.step".into());
        }
    }
    Ok(())
}
pub(crate) fn pairs(state: &PhysicsState) -> (BTreeSet<Pair>, BTreeSet<Pair>) {
    let reverse: BTreeMap<_, _> = state
        .links
        .iter()
        .map(|(id, l)| (l.collider.into_raw_parts(), id))
        .collect();
    let pair = |a: ColliderHandle, b: ColliderHandle| {
        let a = reverse.get(&a.into_raw_parts())?;
        let b = reverse.get(&b.into_raw_parts())?;
        Some(if a < b {
            ((*a).clone(), (*b).clone())
        } else {
            ((*b).clone(), (*a).clone())
        })
    };
    let contacts = state
        .world
        .contact_pairs()
        .filter(|p| p.has_any_active_contact())
        .filter_map(|p| pair(p.collider1, p.collider2))
        .collect();
    let sensors = state
        .world
        .intersection_pairs()
        .filter(|(_, _, _, _, hit)| *hit)
        .filter_map(|(a, _, b, _, _)| pair(a, b))
        .collect();
    (contacts, sensors)
}

#[cfg(test)]
#[path = "../examples/support/fixture.rs"]
mod fixture;

#[cfg(test)]
#[allow(dead_code)]
#[path = "../examples/support/movement.rs"]
mod movement;

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::{Checkpoint, InputState};

    fn resign(cp: &mut Checkpoint) {
        cp.checksum = engine_core::canonical_hash(&(
            cp.format,
            &cp.engine,
            &cp.catalog_hash,
            &cp.scene_revision,
            cp.tick,
            cp.seed,
            &cp.scene,
            &cp.resources,
            &cp.events,
        ))
        .unwrap();
    }
    #[test]
    fn backend_tampering_is_rejected_before_replacing_live_state() {
        let mutations: [fn(&mut PhysicsState); 14] = [
            |s| {
                let link = s.links[fixture::BALL].clone();
                s.links.insert(fixture::FLOOR.into(), link);
            },
            |s| {
                let handle = s.links[fixture::BALL].body;
                s.world.bodies[handle].set_translation(Vector::new(99., 0.), true);
            },
            |s| {
                let handle = s.links[fixture::BALL].collider;
                s.world.colliders[handle].set_translation_wrt_parent(Vector::new(2., 0.));
            },
            |s| {
                let handle = s.links[fixture::BALL].collider;
                s.world.colliders[handle].set_friction(9.);
            },
            |s| {
                let handle = s.links[fixture::BALL].body;
                s.world.bodies[handle].set_angvel(f32::NAN, true);
            },
            |s| {
                s.world.insert_body(RigidBodyBuilder::fixed());
            },
            |s| {
                s.contacts.clear();
            },
            |s| {
                let handle = s.links[fixture::BALL].body;
                s.world.bodies[handle].set_additional_mass(40., true);
            },
            |s| {
                s.world.insert_impulse_joint(
                    s.links[fixture::FLOOR].body,
                    s.links[fixture::BALL].body,
                    FixedJointBuilder::new(),
                );
            },
            |s| {
                s.world.integration_parameters.dt = 0.02;
            },
            |s| {
                let handle = s.links[fixture::BALL].collider;
                s.world.colliders[handle].set_contact_skin(2.);
            },
            |s| {
                let handle = s.links[fixture::BALL].collider;
                s.world.colliders[handle].set_friction_combine_rule(CoefficientCombineRule::Max);
            },
            |s| {
                let handle = s.links[fixture::BALL].collider;
                s.world.colliders[handle].set_restitution_combine_rule(CoefficientCombineRule::Min);
            },
            |s| {
                let handle = s.links[fixture::BALL].body;
                s.world.bodies[handle].set_dominance_group(10);
            },
        ];
        for mutate in mutations {
            let mut run = fixture::builder()
                .unwrap()
                .build(fixture::scene(), 17)
                .unwrap();
            run.advance(180, InputState::default()).unwrap();
            let before = run.snapshot().unwrap();
            let mut cp = run.checkpoint().unwrap();
            let mut state: PhysicsState =
                serde_json::from_value(cp.resources[PHYSICS2D_STATE].clone()).unwrap();
            mutate(&mut state);
            cp.resources
                .insert(PHYSICS2D_STATE.into(), serde_json::to_value(state).unwrap());
            resign(&mut cp);
            assert!(run.restore(cp).is_err());
            assert_eq!(run.snapshot().unwrap(), before);
        }
    }
    #[test]
    fn character_and_tile_tampering_rejects_without_replacing_live_world() {
        let mutations: [fn(&mut PhysicsState); 6] = [
            |s| {
                s.links
                    .get_mut(movement::PLAYER)
                    .unwrap()
                    .motor
                    .as_mut()
                    .unwrap()
                    .vertical_velocity = 5.;
            },
            |s| {
                s.links
                    .get_mut(movement::PLAYER)
                    .unwrap()
                    .character
                    .as_mut()
                    .unwrap()
                    .skin_width = 0.03;
            },
            |s| {
                s.links
                    .get_mut(movement::TILES)
                    .unwrap()
                    .tiles
                    .as_mut()
                    .unwrap()
                    .cells[0] = false;
            },
            |s| {
                let h = s.links[movement::TILES].collider;
                s.world.colliders[h].set_shape(SharedShape::cuboid(50., 50.));
            },
            |s| {
                let h = s.links[movement::PLAYER].body;
                s.world.bodies[h].set_body_type(RigidBodyType::KinematicVelocityBased, false);
            },
            |s| {
                s.links.get_mut(movement::PLAYER).unwrap().motor = None;
            },
        ];
        for mutate in mutations {
            let mut run = movement::builder()
                .unwrap()
                .build(movement::scene(), 17)
                .unwrap();
            run.advance(60, InputState::default()).unwrap();
            let before = run.checkpoint().unwrap();
            let mut cp = before.clone();
            let mut backend: PhysicsState =
                serde_json::from_value(cp.resources[PHYSICS2D_STATE].clone()).unwrap();
            mutate(&mut backend);
            cp.resources.insert(
                PHYSICS2D_STATE.into(),
                serde_json::to_value(backend).unwrap(),
            );
            resign(&mut cp);
            assert!(run.restore(cp).is_err());
            assert_eq!(run.checkpoint().unwrap(), before);
        }
        let mut run = movement::builder()
            .unwrap()
            .build(movement::scene(), 17)
            .unwrap();
        run.advance(20, InputState::default()).unwrap();
        let before = run.checkpoint().unwrap();
        let mut cp = before.clone();
        cp.scene
            .entities
            .get_mut(movement::PLAYER)
            .unwrap()
            .components
            .get_mut(crate::CHARACTER_MOTOR2D)
            .unwrap()["desired_velocity"] = serde_json::json!(19.);
        resign(&mut cp);
        assert!(run.restore(cp).is_err());
        assert_eq!(run.checkpoint().unwrap(), before);
    }
}
