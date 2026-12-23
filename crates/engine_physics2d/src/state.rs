//! Complete Rapier state plus stable authored-to-backend correspondence.
use crate::link_map::LinkMap;
use crate::{
    BodyKind2d, Collider2d, ColliderShape2d, Physics2dSettings, RigidBody2d, geometry, types::*,
};
use engine_core::{EngineWorld, Transform};
use rapier2d::parry::shape::Segment;
use rapier2d::prelude::*;
use serde::{Deserialize, Serialize};
#[cfg(test)]
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::sync::Arc;

pub(crate) const BACKEND: &str = "rapier2d-0.36.0-parry2d-0.31.1-f32-enhanced-determinism-postcard1-geometry-joints-tile-surfaces-breakable-rope-lifecycle-activation-v9";
type Pair = (String, String);

fn default_enabled() -> bool {
    true
}
fn is_enabled(value: &bool) -> bool {
    *value
}

struct ShapeProof {
    shape: SharedShape,
    expected_mass_properties: MassProperties,
    collider_shape: ColliderShape2d,
    scale_bits: [u32; 2],
    has_tiles: bool,
    vertices_len: usize,
    parts_len: usize,
    mass_bits: u32,
    mass_properties: Option<crate::BodyMassProperties2d>,
}

/// Transient in-memory shape proof. Never serialized and cleared on Clone so
/// deserialized or cloned checkpoints always execute full shape verification.
#[derive(Default)]
pub(crate) struct TransientShapeProof(Option<ShapeProof>);

impl Clone for TransientShapeProof {
    fn clone(&self) -> Self {
        Self(None)
    }
}

impl TransientShapeProof {
    pub(crate) fn new(
        shape: SharedShape,
        expected_mass_properties: MassProperties,
        config: &RigidBody2d,
        collider_config: &Collider2d,
        world_template: &Transform,
        has_tiles: bool,
        mass_properties: Option<crate::BodyMassProperties2d>,
    ) -> Self {
        Self(Some(ShapeProof {
            shape,
            expected_mass_properties,
            collider_shape: collider_config.shape,
            scale_bits: [
                world_template.scale[0].to_bits(),
                world_template.scale[1].to_bits(),
            ],
            has_tiles,
            vertices_len: collider_config.vertices.len(),
            parts_len: collider_config.parts.len(),
            mass_bits: config.mass.to_bits(),
            mass_properties,
        }))
    }

    #[inline]
    pub(crate) fn is_valid(&self) -> bool {
        self.0.is_some()
    }

    pub(crate) fn update_mass(
        &mut self,
        mass_properties: Option<crate::BodyMassProperties2d>,
        expected_mass_properties: MassProperties,
    ) {
        if let Some(proof) = &mut self.0 {
            proof.mass_properties = mass_properties;
            proof.expected_mass_properties = expected_mass_properties;
        }
    }

    fn verify(&self, collider: &Collider, link: &BodyLink) -> Option<MassProperties> {
        let proof = self.0.as_ref()?;
        if Arc::ptr_eq(&proof.shape.0, &collider.shared_shape().0)
            && proof.collider_shape == link.collider_config.shape
            && proof.scale_bits
                == [
                    link.world_template.scale[0].to_bits(),
                    link.world_template.scale[1].to_bits(),
                ]
            && proof.has_tiles == link.tiles.is_some()
            && proof.vertices_len == link.collider_config.vertices.len()
            && proof.parts_len == link.collider_config.parts.len()
            && proof.mass_bits == link.config.mass.to_bits()
            && proof.mass_properties == link.mass_properties
        {
            Some(proof.expected_mass_properties)
        } else {
            None
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BodyLink {
    #[serde(default = "default_enabled", skip_serializing_if = "is_enabled")]
    pub enabled: bool,
    pub generation: u64,
    pub body: RigidBodyHandle,
    pub collider: ColliderHandle,
    pub config: RigidBody2d,
    pub motion_settings: Option<crate::BodyMotionSettings2d>,
    pub mass_properties: Option<crate::BodyMassProperties2d>,
    pub physics_material: Option<crate::PhysicsMaterial2d>,
    pub collider_config: Collider2d,
    /// World scale/depth used by the collider and presentation conversion.
    pub world_template: Transform,
    pub last_local: Transform,
    pub parent_matrix: Option<[[f32; 4]; 4]>,
    pub tiles: Option<crate::TileCollider2d>,
    pub character: Option<crate::CharacterController2d>,
    pub motor: Option<crate::CharacterMotor2d>,
    pub platform: Option<crate::CharacterPlatform2d>,
    pub top_down: Option<crate::TopDownController2d>,
    pub top_down_motor: Option<crate::TopDownMotor2d>,
    #[serde(skip)]
    pub shape_proof: TransientShapeProof,
    #[serde(skip)]
    pub last_body_pose_bits: Option<[u32; 4]>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PhysicsState {
    pub collision_exceptions: Vec<engine_core::collision_exceptions::CollisionException>,
    backend: String,
    #[serde(with = "world_bytes")]
    pub world: PhysicsWorld,
    pub links: LinkMap<BodyLink>,
    pub joints: LinkMap<crate::joints_backend::JointLink>,
    pub contacts: BTreeSet<Pair>,
    pub sensors: BTreeSet<Pair>,
    #[serde(skip)]
    pub clean_no_motion_settings: bool,
    #[serde(skip)]
    pub clean_no_mass_properties: bool,
    #[serde(skip)]
    pub clean_no_physics_material: bool,
    #[serde(skip)]
    collider_to_entity: Vec<Option<(u32, String)>>,
    #[serde(skip)]
    collider_index_valid: bool,
    #[serde(skip)]
    body_to_link: Vec<Option<(u32, u32)>>,
    #[serde(skip)]
    body_index_valid: bool,
    #[serde(skip)]
    pub dirty_writeback_bodies: Vec<RigidBodyHandle>,
    #[serde(skip)]
    pub writeback_synced: bool,
    #[serde(skip)]
    pub reconcile_presentation_epoch: u64,
    #[serde(skip)]
    pub reconcile_reset_epoch: u64,
    #[serde(skip)]
    pub reconcile_epoch_valid: bool,
    #[serde(skip)]
    pub full_validated_once: std::sync::atomic::AtomicBool,
    #[serde(skip)]
    pub live_validate_armed: std::sync::atomic::AtomicBool,
    #[serde(skip)]
    pub live_dirty_links: Vec<u32>,
    #[serde(skip)]
    pub contacts_synced_live: bool,
    #[serde(skip)]
    pub contacts_dirty: bool,
    #[serde(skip)]
    pub all_links_enabled: bool,
    #[serde(skip)]
    pub no_motor_links: bool,
    #[serde(skip)]
    query_cache: std::sync::OnceLock<crate::queries::QueryIndex>,
}
impl Default for PhysicsState {
    fn default() -> Self {
        Self {
            collision_exceptions: Vec::new(),
            backend: BACKEND.into(),
            world: PhysicsWorld::default(),
            links: LinkMap::new(),
            joints: LinkMap::new(),
            contacts: BTreeSet::new(),
            sensors: BTreeSet::new(),
            clean_no_motion_settings: true,
            clean_no_mass_properties: true,
            clean_no_physics_material: true,
            collider_to_entity: Vec::new(),
            collider_index_valid: true,
            body_to_link: Vec::new(),
            body_index_valid: true,
            dirty_writeback_bodies: Vec::new(),
            writeback_synced: false,
            reconcile_presentation_epoch: 0,
            reconcile_reset_epoch: 0,
            reconcile_epoch_valid: false,
            full_validated_once: std::sync::atomic::AtomicBool::new(false),
            live_validate_armed: std::sync::atomic::AtomicBool::new(false),
            live_dirty_links: Vec::new(),
            contacts_synced_live: false,
            contacts_dirty: false,
            all_links_enabled: true,
            no_motor_links: true,
            query_cache: std::sync::OnceLock::new(),
        }
    }
}
impl Clone for PhysicsState {
    fn clone(&self) -> Self {
        let bytes = postcard::to_allocvec(&self.world).expect("serializable Rapier2d state");
        let empty = self.links.is_empty();
        Self {
            collision_exceptions: self.collision_exceptions.clone(),
            backend: self.backend.clone(),
            world: postcard::from_bytes(&bytes).expect("valid internal Rapier2d state"),
            links: self.links.clone(),
            joints: self.joints.clone(),
            contacts: self.contacts.clone(),
            sensors: self.sensors.clone(),
            clean_no_motion_settings: false,
            clean_no_mass_properties: false,
            clean_no_physics_material: false,
            collider_to_entity: Vec::new(),
            collider_index_valid: empty,
            body_to_link: Vec::new(),
            body_index_valid: empty,
            dirty_writeback_bodies: Vec::new(),
            writeback_synced: false,
            reconcile_presentation_epoch: 0,
            reconcile_reset_epoch: 0,
            reconcile_epoch_valid: false,
            full_validated_once: std::sync::atomic::AtomicBool::new(false),
            live_validate_armed: std::sync::atomic::AtomicBool::new(false),
            live_dirty_links: Vec::new(),
            contacts_synced_live: false,
            contacts_dirty: false,
            all_links_enabled: empty,
            no_motor_links: empty,
            query_cache: std::sync::OnceLock::new(),
        }
    }
}
impl PhysicsState {
    pub(crate) fn query_index(&self) -> &crate::queries::QueryIndex {
        self.query_cache
            .get_or_init(|| crate::queries::QueryIndex::build(self))
    }

    pub(crate) fn invalidate_query_cache(&mut self) {
        if self.query_cache.get().is_some() {
            let _ = self.query_cache.take();
        }
    }

    #[inline]
    pub(crate) fn mark_body_dirty(&mut self, handle: RigidBodyHandle) {
        self.dirty_writeback_bodies.push(handle);
        self.contacts_synced_live = false;
    }

    #[inline]
    pub(crate) fn invalidate_live_validation(&mut self) {
        self.full_validated_once
            .store(false, std::sync::atomic::Ordering::Relaxed);
        self.live_validate_armed
            .store(false, std::sync::atomic::Ordering::Relaxed);
    }

    #[inline]
    pub(crate) fn invalidate_body_index(&mut self) {
        self.body_index_valid = false;
        self.writeback_synced = false;
        self.contacts_synced_live = false;
        self.invalidate_live_validation();
    }

    pub(crate) fn ensure_body_index(&mut self) {
        if self.body_index_valid {
            return;
        }
        self.body_to_link.clear();
        for (link_idx, entry) in self.links.entries().iter().enumerate() {
            let (idx, generation) = entry.value.body.into_raw_parts();
            let idx = idx as usize;
            if self.body_to_link.len() <= idx {
                self.body_to_link.resize(idx + 1, None);
            }
            self.body_to_link[idx] = Some((generation, link_idx as u32));
        }
        self.body_index_valid = true;
    }

    #[inline]
    pub(crate) fn link_index_of_body(&self, handle: RigidBodyHandle) -> Option<u32> {
        let (idx, generation) = handle.into_raw_parts();
        self.body_to_link
            .get(idx as usize)
            .and_then(|slot| *slot)
            .and_then(|(g, link_idx)| (g == generation).then_some(link_idx))
    }

    pub(crate) fn ensure_collider_index(&mut self) {
        if self.collider_index_valid {
            return;
        }
        self.collider_to_entity.clear();
        for (id, link) in &self.links {
            let (idx, generation) = link.collider.into_raw_parts();
            let idx = idx as usize;
            if self.collider_to_entity.len() <= idx {
                self.collider_to_entity.resize(idx + 1, None);
            }
            self.collider_to_entity[idx] = Some((generation, id.clone()));
        }
        self.collider_index_valid = true;
    }

    pub(crate) fn index_collider(&mut self, handle: ColliderHandle, id: &str) {
        if !self.collider_index_valid {
            return;
        }
        let (idx, generation) = handle.into_raw_parts();
        let idx = idx as usize;
        if self.collider_to_entity.len() <= idx {
            self.collider_to_entity.resize(idx + 1, None);
        }
        self.collider_to_entity[idx] = Some((generation, id.to_owned()));
    }

    pub(crate) fn unindex_collider(&mut self, handle: ColliderHandle) {
        if !self.collider_index_valid {
            return;
        }
        let (idx, generation) = handle.into_raw_parts();
        if let Some(slot) = self.collider_to_entity.get_mut(idx as usize)
            && slot.as_ref().is_some_and(|(g, _)| *g == generation)
        {
            *slot = None;
        }
    }

    pub(crate) fn collider_entity(&self, handle: ColliderHandle) -> Option<&str> {
        if self.collider_index_valid {
            collider_entity_from_index(&self.collider_to_entity, handle)
        } else {
            self.links
                .iter()
                .find(|(_, link)| link.collider == handle)
                .map(|(id, _)| id.as_str())
        }
    }
}
#[inline]
fn collider_entity_from_index(
    index: &[Option<(u32, String)>],
    handle: ColliderHandle,
) -> Option<&str> {
    let (idx, generation) = handle.into_raw_parts();
    index
        .get(idx as usize)
        .and_then(|slot| slot.as_ref())
        .and_then(|(g, id)| (*g == generation).then_some(id.as_str()))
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
pub(crate) fn body_kind(config: &RigidBody2d, swept_motor: bool) -> RigidBodyType {
    if swept_motor {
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
fn same_bits(a: f32, b: f32) -> bool {
    a.to_bits() == b.to_bits()
}

fn segment_matches(a: &Segment, b: &Segment) -> bool {
    same_bits(a.a.x, b.a.x)
        && same_bits(a.a.y, b.a.y)
        && same_bits(a.b.x, b.b.x)
        && same_bits(a.b.y, b.b.y)
}

fn primitive_shape_matches(
    actual: &dyn Shape,
    config: &Collider2d,
    transform: &Transform,
) -> Option<bool> {
    let [width, height, _] = transform.scale;
    match config.shape {
        ColliderShape2d::Box => {
            let hx = width * 0.5;
            let hy = height * 0.5;
            Some(actual.as_cuboid().is_some_and(|cuboid| {
                same_bits(cuboid.half_extents.x, hx) && same_bits(cuboid.half_extents.y, hy)
            }))
        }
        ColliderShape2d::Circle => {
            let radius = width * 0.5;
            Some(
                actual
                    .as_ball()
                    .is_some_and(|ball| same_bits(ball.radius, radius)),
            )
        }
        ColliderShape2d::Capsule => {
            let expected =
                rapier2d::parry::shape::Capsule::new_y((height - width) * 0.5, width * 0.5);
            Some(actual.as_capsule().is_some_and(|capsule| {
                segment_matches(&capsule.segment, &expected.segment)
                    && same_bits(capsule.radius, expected.radius)
            }))
        }
        ColliderShape2d::Polygon | ColliderShape2d::Compound => None,
    }
}

fn shape_matches(expected: &dyn Shape, actual: &dyn Shape) -> Option<bool> {
    if let Some(exp) = expected.as_cuboid() {
        return Some(actual.as_cuboid().is_some_and(|act| {
            same_bits(exp.half_extents.x, act.half_extents.x)
                && same_bits(exp.half_extents.y, act.half_extents.y)
        }));
    }
    if let Some(exp) = expected.as_ball() {
        return Some(
            actual
                .as_ball()
                .is_some_and(|act| same_bits(exp.radius, act.radius)),
        );
    }
    if let Some(exp) = expected.as_capsule() {
        return Some(actual.as_capsule().is_some_and(|act| {
            segment_matches(&exp.segment, &act.segment) && same_bits(exp.radius, act.radius)
        }));
    }
    if let Some(exp) = expected.as_segment() {
        return Some(
            actual
                .as_segment()
                .is_some_and(|act| segment_matches(exp, act)),
        );
    }
    None
}

fn same_integration_parameters(actual: &IntegrationParameters) -> Result<bool, String> {
    static DEFAULT_BYTES: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    let expected = DEFAULT_BYTES.get_or_init(|| {
        postcard::to_allocvec(&IntegrationParameters::default())
            .expect("serializable default IntegrationParameters")
    });
    let mut actual_buf = [0u8; 256];
    match postcard::to_slice(actual, &mut actual_buf) {
        Ok(a) => Ok(a == expected.as_slice()),
        Err(_) => Ok(postcard::to_allocvec(actual).map_err(|e| e.to_string())? == *expected),
    }
}

#[derive(Default)]
struct ValidateScratch2d {
    epoch: u64,
    seen_bodies: Vec<u64>,
    seen_colliders: Vec<u64>,
}

impl ValidateScratch2d {
    fn begin(&mut self) -> u64 {
        self.epoch = self.epoch.wrapping_add(1);
        if self.epoch == 0 {
            self.seen_bodies.fill(0);
            self.seen_colliders.fill(0);
            self.epoch = 1;
        }
        self.epoch
    }

    #[inline]
    fn mark(slots: &mut Vec<u64>, idx: usize, epoch: u64) -> bool {
        if idx >= slots.len() {
            slots.resize(idx + 1, 0);
        }
        if slots[idx] == epoch {
            false
        } else {
            slots[idx] = epoch;
            true
        }
    }
}

const MAX_PAIR_SCRATCH_CAP_2D: usize = MAX_BODIES2D * 2;

#[inline]
fn cap_pair_vec_2d<T>(vec: &mut Vec<T>, cap: usize) {
    vec.clear();
    if vec.capacity() > cap {
        vec.shrink_to(cap);
    }
}

#[derive(Default)]
struct PairDiffScratch2d {
    current_indices: Vec<(usize, usize)>,
    to_add: Vec<Pair>,
    to_remove: Vec<Pair>,
}

std::thread_local! {
    static VALIDATE_SCRATCH_2D: std::cell::RefCell<ValidateScratch2d> =
        std::cell::RefCell::new(ValidateScratch2d::default());
    static PAIR_DIFF_SCRATCH_2D: std::cell::RefCell<PairDiffScratch2d> =
        std::cell::RefCell::new(PairDiffScratch2d::default());
}

fn validate_single_link(
    state: &PhysicsState,
    id: &String,
    link: &BodyLink,
    has_collision_exceptions: bool,
) -> Result<(), String> {
    let body = &state.world.bodies[link.body];
    let collider = &state.world.colliders[link.collider];
    crate::motion_settings::validate_backend(body, link.motion_settings.as_ref(), &link.config)?;
    validate_body(&link.config)?;
    validate_collider(&link.collider_config)?;
    let proof_mass = link.shape_proof.verify(collider, link);
    if proof_mass.is_some() {
        geometry::validate_shape_header(&link.collider_config, &link.world_template)?;
    } else {
        geometry::validate_shape(&link.collider_config, &link.world_template)?;
    }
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
    crate::top_down::validate_membership(
        &link.top_down,
        &link.top_down_motor,
        link.character.is_some()
            || link.motor.is_some()
            || link.platform.is_some()
            || link.tiles.is_some(),
    )?;
    if let Some(config) = &link.top_down {
        crate::top_down::validate_geometry(
            config,
            &link.config,
            &link.collider_config,
            &link.world_template,
        )?;
        crate::top_down::validate_motor(link.top_down_motor.as_ref().unwrap())?;
    }
    if let Some(policy) = &link.platform {
        if link.tiles.is_some() || link.character.is_some() || link.motor.is_some() {
            return Err("2D character platform state cannot contain tiles or characters".into());
        }
        crate::platform::validate_motion(
            policy,
            &link.config,
            &link.collider_config,
            &link.world_template,
        )?;
        let up = *body.rotation() * Vector::Y;
        if !policy.rotating && (up - Vector::Y).length_squared() > 1e-8 {
            return Err("2D platform checkpoint backend rotation must remain world-upright".into());
        }
    }
    if let Some(character) = &link.character {
        crate::character::validate_geometry(
            character,
            &link.config,
            &link.collider_config,
            &link.world_template,
        )?;
        crate::character::validate_motor(link.motor.as_ref().unwrap())?;
        let motor = link.motor.as_ref().unwrap();
        if let Some(pusher) = &motor.pushed_by
            && (pusher == id
                || state
                    .links
                    .get(pusher)
                    .is_none_or(|link| link.platform.is_none()))
        {
            return Err("Character push receipt requires a distinct live platform".into());
        }
        if let Some(support) = &motor.support
            && (support == id
                || !state.links.contains_key(support)
                || motor.ignored_platform.as_ref() == Some(support)
                || motor.blocked_platform.as_ref() == Some(support))
        {
            return Err(
                "2D character support must name a distinct existing physics body that is neither ignored nor blocked".into(),
            );
        }
        if let Some(cell) = motor.support_tile {
            let support = motor
                .support
                .as_ref()
                .ok_or("2D tile support requires a map UUID")?;
            if !one_way_tile_exists(state, support, cell) {
                return Err(
                    "2D tile support must name the first cell of an existing one-way run".into(),
                );
            }
        }
        if let Some(ignored) = &motor.ignored_tile
            && (ignored.entity == *id
                || !one_way_tile_exists(state, &ignored.entity, ignored.cell)
                // Ignoring one run must still allow support on a different
                // run or a solid cell of the same map.
                || (motor.support.as_ref() == Some(&ignored.entity)
                    && motor.support_tile == Some(ignored.cell)))
        {
            return Err("2D ignored tile must name a distinct map and the first cell of an existing one-way run that is not also the current support".into());
        }
        if let Some(ignored) = &motor.ignored_platform
            && (ignored == id
                || !state.links.get(ignored).is_some_and(|link| {
                    link.platform
                        .as_ref()
                        .is_some_and(|platform| platform.one_way)
                }))
        {
            return Err(
                "2D ignored platform must name a distinct existing one-way platform".into(),
            );
        }
        if let Some(blocked) = &motor.blocked_platform
            && (blocked == id
                || !state
                    .links
                    .get(blocked)
                    .is_some_and(|link| link.platform.is_some()))
        {
            return Err("2D blocked platform must name a distinct existing marked platform".into());
        }
    }
    crate::material::validate_backend(
        collider,
        link.collider_config.friction,
        link.collider_config.restitution,
        link.physics_material.as_ref(),
    )?;
    let (same_shape, expected_mass) = if let Some(expected_mass) = proof_mass {
        if let Some(settings) = &link.mass_properties {
            settings.validate()?;
        }
        (true, expected_mass)
    } else if link.tiles.is_none()
        && let Some(matches) = primitive_shape_matches(
            collider.shape(),
            &link.collider_config,
            &link.world_template,
        )
    {
        if matches {
            let expected_mass = crate::mass_properties::resolve(
                collider.shared_shape(),
                link.config.mass,
                link.mass_properties.as_ref(),
            )?;
            (true, expected_mass)
        } else {
            if let Some(settings) = &link.mass_properties {
                settings.validate()?;
            }
            (false, MassProperties::default())
        }
    } else {
        let expected = geometry::collision_shape(
            &link.collider_config,
            &link.world_template,
            link.tiles.as_ref(),
        )?
        .mass(link.config.mass)
        .build();
        let expected_mass = crate::mass_properties::resolve(
            expected.shared_shape(),
            link.config.mass,
            link.mass_properties.as_ref(),
        )?;
        let same_shape = match shape_matches(expected.shared_shape().as_ref(), collider.shape()) {
            Some(matched) => matched,
            None => {
                postcard::to_allocvec(expected.shared_shape()).map_err(|e| e.to_string())?
                    == postcard::to_allocvec(collider.shared_shape()).map_err(|e| e.to_string())?
            }
        };
        (same_shape, expected_mass)
    };
    let expected_hooks = if has_collision_exceptions {
        crate::collision_exceptions::active_hooks_for(state, id)
    } else {
        ActiveHooks::empty()
    };
    if !body.translation().is_finite()
        || body.translation().abs().max_element() > 100000.
        || !body.rotation().re.is_finite()
        || !body.rotation().im.is_finite()
        || (body.rotation().length_squared() - 1.).abs() > 0.001
        || body.linvel().to_array() != link.config.velocity
        || body.angvel() != link.config.angular_velocity
        || body.body_type()
            != body_kind(
                &link.config,
                link.character.is_some() || link.top_down.is_some(),
            )
        || body.gravity_scale() != link.config.gravity_scale
        || body.dominance_group() != 0
        || body.additional_solver_iterations() != 0
        || body.soft_ccd_prediction() != 0.
        || body.user_force() != Vector::ZERO
        || body.user_torque() != 0.
        || body.mass_properties().additional_local_mprops.is_some()
        || body.mass_properties().local_mprops
            != if link.enabled {
                expected_mass
            } else {
                MassProperties::default()
            }
        || body.is_enabled() != link.enabled
        || body.colliders() != [link.collider]
        || collider.parent() != Some(link.body)
        || collider.position_wrt_parent() != Some(&Pose::IDENTITY)
        || collider.position() != body.position()
        || !same_shape
        || collider.mass_properties() != expected_mass
        || collider.contact_skin() != 0.
        || collider.active_hooks() != expected_hooks
        || collider.active_events() != ActiveEvents::empty()
        || collider.contact_force_event_threshold() != 0.
        || collider.is_sensor() != link.collider_config.sensor
        || collider.is_enabled() != link.enabled
        || collider.collision_groups() != geometry::groups(&link.collider_config)
        || collider.solver_groups() != InteractionGroups::all()
        || collider.active_collision_types() != ActiveCollisionTypes::all()
        || link.last_local
            != geometry::local_from_pose(body.position(), &link.world_template, link.parent_matrix)
    {
        return Err(format!(
            "2D physics checkpoint backend disagrees with authored state: entity={id}, enabled={}, body_enabled={}, collider_enabled={}, mass_matches={}, pose_matches={}, local_pose_matches={}, collider_mass_matches={}, additional_mass={}",
            link.enabled,
            body.is_enabled(),
            collider.is_enabled(),
            body.mass_properties().local_mprops
                == if link.enabled {
                    expected_mass
                } else {
                    MassProperties::default()
                },
            collider.position() == body.position(),
            link.last_local
                == geometry::local_from_pose(
                    body.position(),
                    &link.world_template,
                    link.parent_matrix
                ),
            collider.mass_properties() == expected_mass,
            body.mass_properties().additional_local_mprops.is_some()
        ));
    }
    Ok(())
}

pub(crate) fn validate(state: &PhysicsState) -> Result<(), String> {
    crate::collision_exceptions::validate_applied(state)?;
    if state.backend != BACKEND
        || state.links.len() > MAX_BODIES2D
        || state.world.bodies.len() != state.links.len()
        || state.world.colliders.len() != state.links.len()
        || state.world.multibody_joints.iter().next().is_some()
        || !state.world.soft_bodies.is_empty()
    {
        return Err("2D physics checkpoint backend/membership mismatch".into());
    }
    crate::joints_backend::validate_backend(state)?;
    let has_collision_exceptions = !state.collision_exceptions.is_empty();
    if state
        .live_validate_armed
        .swap(false, std::sync::atomic::Ordering::Relaxed)
        && state
            .full_validated_once
            .load(std::sync::atomic::Ordering::Relaxed)
    {
        let entries = state.links.entries();
        for &link_idx in &state.live_dirty_links {
            let entry = entries
                .get(link_idx as usize)
                .ok_or("2D physics missing body link index")?;
            validate_single_link(state, &entry.id, &entry.value, has_collision_exceptions)?;
        }
        if state.contacts_dirty {
            for (a, b) in state.contacts.iter().chain(&state.sensors) {
                if a >= b || !state.links.contains_key(a) || !state.links.contains_key(b) {
                    return Err("2D physics checkpoint has invalid contact IDs".into());
                }
            }
            if !pairs_match(state) {
                return Err("2D physics checkpoint contact cache disagrees with backend".into());
            }
        }
        return Ok(());
    }
    VALIDATE_SCRATCH_2D.with(|cell| -> Result<(), String> {
        let mut fallback = None;
        let mut borrow = cell.try_borrow_mut().ok();
        let scratch = match &mut borrow {
            Some(guard) => &mut **guard,
            None => fallback.insert(ValidateScratch2d::default()),
        };
        let epoch = scratch.begin();
        for link in state.links.values() {
            if state.world.bodies.get(link.body).is_none() {
                return Err("2D physics missing body handle".into());
            }
            if state.world.colliders.get(link.collider).is_none() {
                return Err("2D physics missing collider handle".into());
            }
            if !ValidateScratch2d::mark(
                &mut scratch.seen_bodies,
                link.body.into_raw_parts().0 as usize,
                epoch,
            ) || !ValidateScratch2d::mark(
                &mut scratch.seen_colliders,
                link.collider.into_raw_parts().0 as usize,
                epoch,
            ) {
                return Err("2D physics checkpoint has duplicate handles".into());
            }
        }
        Ok(())
    })?;
    for (id, link) in &state.links {
        validate_single_link(state, id, link, has_collision_exceptions)?;
    }
    for (a, b) in state.contacts.iter().chain(&state.sensors) {
        if a >= b || !state.links.contains_key(a) || !state.links.contains_key(b) {
            return Err("2D physics checkpoint has invalid contact IDs".into());
        }
    }
    if !pairs_match(state) {
        return Err("2D physics checkpoint contact cache disagrees with backend".into());
    }
    state
        .full_validated_once
        .store(true, std::sync::atomic::Ordering::Relaxed);
    Ok(())
}
fn pairs_match(state: &PhysicsState) -> bool {
    let mut reverse: Option<std::collections::HashMap<(u32, u32), &str>> = None;
    let mut ordered = |a: ColliderHandle, b: ColliderHandle| {
        let (a, b) = if state.collider_index_valid {
            (
                collider_entity_from_index(&state.collider_to_entity, a)?,
                collider_entity_from_index(&state.collider_to_entity, b)?,
            )
        } else {
            let map = reverse.get_or_insert_with(|| {
                let mut m = std::collections::HashMap::with_capacity(state.links.len());
                for (id, l) in &state.links {
                    m.insert(l.collider.into_raw_parts(), id.as_str());
                }
                m
            });
            (
                *map.get(&a.into_raw_parts())?,
                *map.get(&b.into_raw_parts())?,
            )
        };
        Some(if a < b { (a, b) } else { (b, a) })
    };
    if state.contacts.is_empty() {
        for p in state
            .world
            .contact_pairs()
            .filter(|p| p.has_any_active_contact())
        {
            if ordered(p.collider1, p.collider2).is_some() {
                return false;
            }
        }
    } else {
        let mut pairs: Vec<(&str, &str)> = Vec::with_capacity(state.contacts.len());
        for p in state
            .world
            .contact_pairs()
            .filter(|p| p.has_any_active_contact())
        {
            if let Some(pair) = ordered(p.collider1, p.collider2) {
                pairs.push(pair);
            }
        }
        pairs.sort_unstable();
        pairs.dedup();
        if pairs.len() != state.contacts.len()
            || !state
                .contacts
                .iter()
                .zip(&pairs)
                .all(|((a, b), &(pa, pb))| a.as_str() == pa && b.as_str() == pb)
        {
            return false;
        }
    }
    if state.sensors.is_empty() {
        for (a, _, b, _, _) in state
            .world
            .intersection_pairs()
            .filter(|(_, _, _, _, hit)| *hit)
        {
            if ordered(a, b).is_some() {
                return false;
            }
        }
        return true;
    }
    let mut pairs: Vec<(&str, &str)> = Vec::with_capacity(state.sensors.len());
    for (a, _, b, _, _) in state
        .world
        .intersection_pairs()
        .filter(|(_, _, _, _, hit)| *hit)
    {
        if let Some(pair) = ordered(a, b) {
            pairs.push(pair);
        }
    }
    pairs.sort_unstable();
    pairs.dedup();
    pairs.len() == state.sensors.len()
        && state
            .sensors
            .iter()
            .zip(&pairs)
            .all(|((a, b), &(pa, pb))| a.as_str() == pa && b.as_str() == pb)
}
fn one_way_tile_exists(state: &PhysicsState, entity: &str, cell: [u32; 2]) -> bool {
    state
        .links
        .get(entity)
        .and_then(|link| link.tiles.as_ref())
        .and_then(|tiles| tiles.one_way_run(cell))
        .is_some()
}

pub(crate) fn sync_physics_handles(world: &mut EngineWorld) {
    let needs_sync = world
        .resource::<PhysicsState>()
        .is_some_and(|s| !s.links.is_handle_index_valid() || !s.joints.is_handle_index_valid());
    if !needs_sync {
        return;
    }
    let (link_handles, joint_handles) = {
        let state = world.resource::<PhysicsState>().unwrap();
        let lh = if !state.links.is_handle_index_valid() {
            Some(
                state
                    .links
                    .entries()
                    .iter()
                    .map(|e| world.entity_handle(&e.id))
                    .collect::<Vec<_>>(),
            )
        } else {
            None
        };
        let jh = if !state.joints.is_handle_index_valid() {
            Some(
                state
                    .joints
                    .entries()
                    .iter()
                    .map(|e| world.entity_handle(&e.id))
                    .collect::<Vec<_>>(),
            )
        } else {
            None
        };
        (lh, jh)
    };
    let state = world.resource_mut::<PhysicsState>().unwrap();
    if let Some(handles) = link_handles {
        state.links.apply_synced_handles(&handles);
    }
    if let Some(handles) = joint_handles {
        state.joints.apply_synced_handles(&handles);
    }
}

pub(crate) fn validate_restored(world: &EngineWorld) -> Result<(), String> {
    crate::motion_settings::validate_world(world)?;
    crate::mass_properties::validate_world(world)?;
    crate::material::validate_world(world)?;
    crate::joints_backend::validate_restored(world)?;
    let state = world
        .resource::<PhysicsState>()
        .ok_or("Missing 2D physics state")?;
    let settings = world
        .resource::<Physics2dSettings>()
        .ok_or("Missing 2D physics settings")?;
    if state.world.gravity != Vector::from_array(settings.gravity)
        || !same_integration_parameters(&state.world.integration_parameters)?
    {
        return Err("2D physics checkpoint simulation settings mismatch".into());
    }
    let has_motion = world.has_component_type::<crate::BodyMotionSettings2d>();
    let has_mass = world.has_component_type::<crate::BodyMassProperties2d>();
    let has_material = world.has_component_type::<crate::PhysicsMaterial2d>();
    let has_tiles = world.has_component_type::<crate::TileCollider2d>();
    let has_character = world.has_component_type::<crate::CharacterController2d>();
    let has_motor = world.has_component_type::<crate::CharacterMotor2d>();
    let has_platform = world.has_component_type::<crate::CharacterPlatform2d>();
    let has_top_down = world.has_component_type::<crate::TopDownController2d>();
    let has_top_down_motor = world.has_component_type::<crate::TopDownMotor2d>();
    let epoch_matches = state.reconcile_epoch_valid
        && world.presentation_epoch() == state.reconcile_presentation_epoch
        && world.presentation_reset_epoch() == state.reconcile_reset_epoch
        && state.links.is_handle_index_valid();
    let mut count = 0usize;
    for (view, body) in world.iter_views_with::<RigidBody2d>() {
        count += 1;
        let id = view.id();
        let link = if epoch_matches {
            state
                .links
                .index_by_handle_trusted(view.handle())
                .map(|i| &state.links.entries()[i].value)
                .or_else(|| state.links.get_by_handle_checked(view.handle(), id))
        } else {
            state.links.get_by_handle_checked(view.handle(), id)
        }
        .ok_or("2D physics checkpoint entity mismatch")?;
        if let Some(receipt) = link
            .top_down_motor
            .as_ref()
            .and_then(|motor| motor.receipt.as_ref())
            && (receipt.tick >= world.tick() || receipt.hits.iter().any(|hit| hit == id))
        {
            return Err("Top-down receipt clock or collision identity is inconsistent with the restored world".into());
        }
        let parent = if view.parent().is_some() {
            geometry::parent(world, id)?
        } else {
            None
        };
        if view.is_active() != link.enabled
            || view.generation() != link.generation
            || (if has_motion {
                view.get::<crate::BodyMotionSettings2d>()
            } else {
                None
            }) != link.motion_settings.as_ref()
            || (if has_mass {
                view.get::<crate::BodyMassProperties2d>()
            } else {
                None
            }) != link.mass_properties.as_ref()
            || (if has_material {
                view.get::<crate::PhysicsMaterial2d>()
            } else {
                None
            }) != link.physics_material.as_ref()
            || body != &link.config
            || view.get::<Collider2d>() != Some(&link.collider_config)
            || view.get::<Transform>() != Some(&link.last_local)
            || (if has_tiles {
                view.get::<crate::TileCollider2d>()
            } else {
                None
            }) != link.tiles.as_ref()
            || (if has_character {
                view.get::<crate::CharacterController2d>()
            } else {
                None
            }) != link.character.as_ref()
            || (if has_motor {
                view.get::<crate::CharacterMotor2d>()
            } else {
                None
            }) != link.motor.as_ref()
            || (if has_platform {
                view.get::<crate::CharacterPlatform2d>()
            } else {
                None
            }) != link.platform.as_ref()
            || (if has_top_down {
                view.get::<crate::TopDownController2d>()
            } else {
                None
            }) != link.top_down.as_ref()
            || (if has_top_down_motor {
                view.get::<crate::TopDownMotor2d>()
            } else {
                None
            }) != link.top_down_motor.as_ref()
            || parent != link.parent_matrix
        {
            return Err("2D physics checkpoint components disagree; schedule pose/config edits before physics2d.step".into());
        }
    }
    if count != state.links.len() {
        return Err("2D physics checkpoint scene membership mismatch; schedule body edits before physics2d.step".into());
    }
    Ok(())
}
#[inline]
fn collider_slot_from_index(
    index: &[Option<(u32, String)>],
    handle: ColliderHandle,
) -> Option<(usize, &str)> {
    let (idx, generation) = handle.into_raw_parts();
    let idx = idx as usize;
    index
        .get(idx)
        .and_then(|slot| slot.as_ref())
        .and_then(|(g, id)| (*g == generation).then_some((idx, id.as_str())))
}
fn diff_pair_set(
    existing: &mut BTreeSet<Pair>,
    current: &mut Vec<(usize, usize)>,
    collider_index: &[Option<(u32, String)>],
    started_kind: &'static str,
    ended_kind: &'static str,
    events: &mut Vec<(&'static str, Pair)>,
) {
    if current.is_empty() && existing.is_empty() {
        return;
    }
    let id_of = |idx: usize| collider_index[idx].as_ref().unwrap().1.as_str();
    current.sort_unstable_by(|&(a1, b1), &(a2, b2)| {
        (id_of(a1), id_of(b1)).cmp(&(id_of(a2), id_of(b2)))
    });
    current.dedup_by(|(a1, b1), (a2, b2)| id_of(*a1) == id_of(*a2) && id_of(*b1) == id_of(*b2));
    let (mut to_add, mut to_remove) = PAIR_DIFF_SCRATCH_2D.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| {
                (
                    std::mem::take(&mut s.to_add),
                    std::mem::take(&mut s.to_remove),
                )
            })
            .unwrap_or_default()
    });
    to_add.clear();
    to_remove.clear();
    {
        let mut old_iter = existing.iter().peekable();
        let mut new_iter = current.iter().peekable();
        while let (Some(&old), Some(&&(ia, ib))) = (old_iter.peek(), new_iter.peek()) {
            let new_pair = (id_of(ia), id_of(ib));
            match (old.0.as_str(), old.1.as_str()).cmp(&new_pair) {
                std::cmp::Ordering::Equal => {
                    old_iter.next();
                    new_iter.next();
                }
                std::cmp::Ordering::Less => {
                    to_remove.push(old.clone());
                    old_iter.next();
                }
                std::cmp::Ordering::Greater => {
                    to_add.push((new_pair.0.to_owned(), new_pair.1.to_owned()));
                    new_iter.next();
                }
            }
        }
        for old in old_iter {
            to_remove.push(old.clone());
        }
        for &(ia, ib) in new_iter {
            to_add.push((id_of(ia).to_owned(), id_of(ib).to_owned()));
        }
    }
    for pair in to_add.drain(..) {
        events.push((started_kind, pair.clone()));
        existing.insert(pair);
    }
    for pair in to_remove.drain(..) {
        existing.remove(&pair);
        events.push((ended_kind, pair));
    }
    cap_pair_vec_2d(&mut to_add, MAX_PAIR_SCRATCH_CAP_2D);
    cap_pair_vec_2d(&mut to_remove, MAX_PAIR_SCRATCH_CAP_2D);
    PAIR_DIFF_SCRATCH_2D.with(|cell| {
        if let Ok(mut s) = cell.try_borrow_mut() {
            s.to_add = to_add;
            s.to_remove = to_remove;
        }
    });
}
pub(crate) fn cap_pair_scratch() {
    PAIR_DIFF_SCRATCH_2D.with(|cell| {
        if let Ok(mut s) = cell.try_borrow_mut() {
            if s.current_indices.capacity() > MAX_PAIR_SCRATCH_CAP_2D {
                cap_pair_vec_2d(&mut s.current_indices, MAX_PAIR_SCRATCH_CAP_2D);
            }
            if s.to_add.capacity() > MAX_PAIR_SCRATCH_CAP_2D {
                cap_pair_vec_2d(&mut s.to_add, MAX_PAIR_SCRATCH_CAP_2D);
            }
            if s.to_remove.capacity() > MAX_PAIR_SCRATCH_CAP_2D {
                cap_pair_vec_2d(&mut s.to_remove, MAX_PAIR_SCRATCH_CAP_2D);
            }
        }
    });
}
pub(crate) fn diff_pairs(state: &mut PhysicsState, events: &mut Vec<(&'static str, Pair)>) {
    state.ensure_collider_index();
    let collider_index = &state.collider_to_entity;
    let mut current = PAIR_DIFF_SCRATCH_2D.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| std::mem::take(&mut s.current_indices))
            .unwrap_or_default()
    });
    current.clear();
    for p in state
        .world
        .contact_pairs()
        .filter(|p| p.has_any_active_contact())
    {
        if let (Some((ia, a)), Some((ib, b))) = (
            collider_slot_from_index(collider_index, p.collider1),
            collider_slot_from_index(collider_index, p.collider2),
        ) {
            current.push(if a < b { (ia, ib) } else { (ib, ia) });
        }
    }
    diff_pair_set(
        &mut state.contacts,
        &mut current,
        collider_index,
        "physics2d.collision.started",
        "physics2d.collision.ended",
        events,
    );
    current.clear();
    for (a, _, b, _, _) in state
        .world
        .intersection_pairs()
        .filter(|(_, _, _, _, hit)| *hit)
    {
        if let (Some((ia, sa)), Some((ib, sb))) = (
            collider_slot_from_index(collider_index, a),
            collider_slot_from_index(collider_index, b),
        ) {
            current.push(if sa < sb { (ia, ib) } else { (ib, ia) });
        }
    }
    diff_pair_set(
        &mut state.sensors,
        &mut current,
        collider_index,
        "physics2d.sensor.entered",
        "physics2d.sensor.exited",
        events,
    );
    cap_pair_vec_2d(&mut current, MAX_PAIR_SCRATCH_CAP_2D);
    PAIR_DIFF_SCRATCH_2D.with(|cell| {
        if let Ok(mut s) = cell.try_borrow_mut() {
            s.current_indices = current;
        }
    });
}

#[cfg(test)]
#[path = "../examples/support/fixture.rs"]
mod fixture;

#[cfg(test)]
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

    #[test]
    fn platform_and_support_tampering_rejects_before_replacing_live_world() {
        let platform_id = fixture::PLATFORM;
        let mut source = movement::scene();
        let mut platform = fixture::entity(
            [0., 3., 0.],
            [4., 0.5, 1.],
            BodyKind2d::Kinematic,
            crate::ColliderShape2d::Box,
        );
        platform.components.get_mut(RIGID_BODY2D).unwrap()["lock_rotation"] =
            serde_json::json!(true);
        platform.components.insert(
            crate::CHARACTER_PLATFORM2D.into(),
            serde_json::json!({"one_way":true}),
        );
        source.entities.insert(platform_id.into(), platform);
        let mut run = movement::builder().unwrap().build(source, 17).unwrap();
        let before = run.checkpoint().unwrap();
        let mutations: [fn(&mut PhysicsState); 12] = [
            |state| {
                state
                    .links
                    .get_mut(movement::PLAYER)
                    .unwrap()
                    .motor
                    .as_mut()
                    .unwrap()
                    .blocked_platform = Some(movement::PLAYER.into())
            },
            |state| {
                state
                    .links
                    .get_mut(movement::PLAYER)
                    .unwrap()
                    .motor
                    .as_mut()
                    .unwrap()
                    .blocked_platform = Some(movement::TILES.into())
            },
            |state| {
                state
                    .links
                    .get_mut(movement::PLAYER)
                    .unwrap()
                    .motor
                    .as_mut()
                    .unwrap()
                    .blocked_platform = Some("a2d00000-0000-4000-8000-000000000099".into())
            },
            |state| {
                let motor = state
                    .links
                    .get_mut(movement::PLAYER)
                    .unwrap()
                    .motor
                    .as_mut()
                    .unwrap();
                motor.support = Some(fixture::PLATFORM.into());
                motor.blocked_platform = Some(fixture::PLATFORM.into());
                motor.grounded = true;
                motor.ground_normal = [0., 1.];
            },
            |state| {
                let motor = state
                    .links
                    .get_mut(movement::PLAYER)
                    .unwrap()
                    .motor
                    .as_mut()
                    .unwrap();
                motor.support = Some(fixture::PLATFORM.into());
                motor.ignored_platform = Some(fixture::PLATFORM.into());
                motor.grounded = true;
                motor.ground_normal = [0., 1.];
            },
            |state| state.links.get_mut(fixture::PLATFORM).unwrap().platform = None,
            |state| {
                state
                    .links
                    .get_mut(fixture::PLATFORM)
                    .unwrap()
                    .platform
                    .as_mut()
                    .unwrap()
                    .one_way = false
            },
            |state| {
                state
                    .links
                    .get_mut(movement::PLAYER)
                    .unwrap()
                    .motor
                    .as_mut()
                    .unwrap()
                    .support = Some(movement::PLAYER.into())
            },
            |state| {
                state
                    .links
                    .get_mut(movement::PLAYER)
                    .unwrap()
                    .motor
                    .as_mut()
                    .unwrap()
                    .support = Some("a2d00000-0000-4000-8000-000000000099".into())
            },
            |state| {
                state
                    .links
                    .get_mut(movement::PLAYER)
                    .unwrap()
                    .motor
                    .as_mut()
                    .unwrap()
                    .ignored_platform = Some(movement::TILES.into())
            },
            |state| {
                state
                    .links
                    .get_mut(movement::PLAYER)
                    .unwrap()
                    .motor
                    .as_mut()
                    .unwrap()
                    .ignored_platform = Some(movement::PLAYER.into())
            },
            |state| {
                let link = &state.links[fixture::PLATFORM];
                state.world.bodies[link.body].set_rotation(Rotation::from_angle(0.2), true);
            },
        ];
        for mutate in mutations {
            let mut checkpoint = before.clone();
            let mut state: PhysicsState =
                serde_json::from_value(checkpoint.resources[PHYSICS2D_STATE].clone()).unwrap();
            mutate(&mut state);
            // Match component and cached motor values so reference failures do
            // not pass merely because the two checkpoint representations differ.
            checkpoint
                .scene
                .entities
                .get_mut(movement::PLAYER)
                .unwrap()
                .components
                .insert(
                    crate::CHARACTER_MOTOR2D.into(),
                    serde_json::to_value(state.links[movement::PLAYER].motor.as_ref().unwrap())
                        .unwrap(),
                );
            checkpoint
                .resources
                .insert(PHYSICS2D_STATE.into(), serde_json::to_value(state).unwrap());
            resign(&mut checkpoint);
            assert!(run.restore(checkpoint).is_err());
            assert_eq!(run.checkpoint().unwrap(), before);
        }
    }

    #[test]
    fn shape_proof_clears_on_clone_and_deserialize_and_primitive_matches_cover_all_types() {
        let cuboid = SharedShape::cuboid(1.5, 2.5);
        let ball = SharedShape::ball(0.75);
        let capsule = SharedShape::capsule_y(0.5, 0.25);
        let zero_capsule = SharedShape::capsule_y(0., 0.5);
        let segment = SharedShape::segment(Vector::new(0., -1.), Vector::new(2., 3.));

        assert_eq!(shape_matches(cuboid.as_ref(), cuboid.as_ref()), Some(true));
        assert_eq!(shape_matches(cuboid.as_ref(), ball.as_ref()), Some(false));
        assert_eq!(shape_matches(ball.as_ref(), ball.as_ref()), Some(true));
        assert_eq!(
            shape_matches(capsule.as_ref(), capsule.as_ref()),
            Some(true)
        );
        assert_eq!(
            shape_matches(zero_capsule.as_ref(), zero_capsule.as_ref()),
            Some(true)
        );
        assert_eq!(
            shape_matches(segment.as_ref(), segment.as_ref()),
            Some(true)
        );
        assert_eq!(
            shape_matches(
                segment.as_ref(),
                SharedShape::segment(Vector::new(0., -1.), Vector::new(2., 4.)).as_ref(),
            ),
            Some(false)
        );

        let mut run = movement::builder()
            .unwrap()
            .build(movement::scene(), 17)
            .unwrap();
        run.advance(5, InputState::default()).unwrap();
        let live = run.world().resource::<PhysicsState>().unwrap();
        let tiles_link = &live.links[movement::TILES];
        let tiles_collider = &live.world.colliders[tiles_link.collider];
        assert!(
            tiles_link
                .shape_proof
                .verify(tiles_collider, tiles_link)
                .is_some()
        );

        // Cloning clears transient proof so cloned states always run full verification.
        let cloned = live.clone();
        assert!(
            cloned.links[movement::TILES]
                .shape_proof
                .verify(
                    &cloned.world.colliders[cloned.links[movement::TILES].collider],
                    &cloned.links[movement::TILES],
                )
                .is_none()
        );
        validate(&cloned).unwrap();

        // Deserializing clears transient proof and rejects tampered shapes.
        let serialized = serde_json::to_value(live).unwrap();
        let mut deserialized: PhysicsState = serde_json::from_value(serialized).unwrap();
        assert!(
            deserialized.links[movement::TILES]
                .shape_proof
                .verify(
                    &deserialized.world.colliders[deserialized.links[movement::TILES].collider],
                    &deserialized.links[movement::TILES],
                )
                .is_none()
        );
        validate(&deserialized).unwrap();
        let handle = deserialized.links[movement::TILES].collider;
        deserialized.world.colliders[handle].set_shape(SharedShape::cuboid(1., 1.));
        assert!(validate(&deserialized).is_err());
    }

    #[test]
    fn wave44_physics2d_sync_determinism_checkpoint_sleeping_removed_and_scratch_caps() {
        use crate::{BodyKind2d, Collider2d, ColliderShape2d, Physics2dPlugin, RigidBody2d};
        use engine_core::{EngineBuilder, Transform};
        use engine_model::{EntityDef, Scene};
        use serde_json::json;

        const FLOOR: &str = "20440000-0000-4000-8000-000000000001";
        const SENSOR: &str = "20440000-0000-4000-8000-000000000002";
        const KINEMATIC: &str = "20440000-0000-4000-8000-000000000003";
        const REMOVABLE: &str = "20440000-0000-4000-8000-000000000004";
        const TOGGLEABLE: &str = "20440000-0000-4000-8000-000000000005";

        let make_body = |label: &str,
                         pos: [f32; 2],
                         scale: [f32; 2],
                         kind: BodyKind2d,
                         shape: ColliderShape2d,
                         sensor: bool| EntityDef {
            label: label.into(),
            parent: None,
            components: BTreeMap::from([
                (
                    engine_model::TRANSFORM.into(),
                    json!(Transform {
                        translation: [pos[0], pos[1], 0.0],
                        scale: [scale[0], scale[1], 1.0],
                        ..Default::default()
                    }),
                ),
                (
                    crate::RIGID_BODY2D.into(),
                    json!(RigidBody2d {
                        kind,
                        ..Default::default()
                    }),
                ),
                (
                    crate::COLLIDER2D.into(),
                    json!(Collider2d {
                        shape,
                        sensor,
                        ..Default::default()
                    }),
                ),
            ]),
        };

        let mut entities = BTreeMap::from([
            (
                FLOOR.into(),
                make_body(
                    "Floor2D",
                    [0.0, -0.5],
                    [20.0, 1.0],
                    BodyKind2d::Fixed,
                    ColliderShape2d::Box,
                    false,
                ),
            ),
            (
                SENSOR.into(),
                make_body(
                    "Sensor2D",
                    [0.0, 1.0],
                    [3.0, 2.0],
                    BodyKind2d::Fixed,
                    ColliderShape2d::Box,
                    true,
                ),
            ),
            (
                KINEMATIC.into(),
                make_body(
                    "Kinematic2D",
                    [-4.0, 1.0],
                    [1.0, 1.0],
                    BodyKind2d::Kinematic,
                    ColliderShape2d::Box,
                    false,
                ),
            ),
            (
                REMOVABLE.into(),
                make_body(
                    "Removable2D",
                    [-2.0, 3.0],
                    [1.0, 1.0],
                    BodyKind2d::Dynamic,
                    ColliderShape2d::Circle,
                    false,
                ),
            ),
            (
                TOGGLEABLE.into(),
                make_body(
                    "Toggleable2D",
                    [2.0, 3.0],
                    [1.0, 1.0],
                    BodyKind2d::Dynamic,
                    ColliderShape2d::Circle,
                    false,
                ),
            ),
        ]);
        for i in 0..4_u32 {
            let id = format!("20440000-0000-4000-8000-00000000001{i}");
            entities.insert(
                id,
                make_body(
                    &format!("Stack2D_{i}"),
                    [0.0, 1.0 + i as f32 * 1.15],
                    [1.0, 1.0],
                    BodyKind2d::Dynamic,
                    ColliderShape2d::Box,
                    false,
                ),
            );
        }

        let scene = Scene {
            schema_version: 1,
            id: "20440000-0000-4000-8000-000000000000".into(),
            label: "Wave 44 Physics 2D Sync Determinism".into(),
            entities,
        };
        let make = || {
            let mut builder = EngineBuilder::new();
            builder
                .add_plugin(engine_core::activation::ActivationPlugin)
                .unwrap();
            builder.add_plugin(Physics2dPlugin).unwrap();
            builder.build(scene.clone(), 44).unwrap()
        };

        let mut run_a = make();
        let mut run_b = make();
        for tick in 0..45_u32 {
            if tick == 10 {
                let edit_kin = |w: &mut EngineWorld| {
                    let mut t = w.get::<Transform>(KINEMATIC).unwrap().clone();
                    t.translation[0] += 0.25;
                    w.insert(KINEMATIC, t)
                };
                run_a = run_a.edited_candidate(edit_kin).unwrap();
                run_b = run_b.edited_candidate(edit_kin).unwrap();
            }
            if tick == 20 {
                let deactivate = |w: &mut EngineWorld| w.set_entity_active(TOGGLEABLE, false);
                run_a = run_a.edited_candidate(deactivate).unwrap();
                run_b = run_b.edited_candidate(deactivate).unwrap();
            }
            if tick == 30 {
                let despawn_and_wake = |w: &mut EngineWorld| {
                    w.despawn(REMOVABLE)?;
                    w.set_entity_active(TOGGLEABLE, true)
                };
                run_a = run_a.edited_candidate(despawn_and_wake).unwrap();
                run_b = run_b.edited_candidate(despawn_and_wake).unwrap();
            }
            run_a.step(InputState::default()).unwrap();
            run_b.step(InputState::default()).unwrap();
        }
        assert_eq!(
            run_a.snapshot().unwrap().state_hash,
            run_b.snapshot().unwrap().state_hash
        );

        let cp = run_a.checkpoint().unwrap();
        let mut restored = make();
        restored
            .restore(serde_json::from_str(&serde_json::to_string(&cp).unwrap()).unwrap())
            .unwrap();
        run_a.advance(60, InputState::default()).unwrap();
        restored.advance(60, InputState::default()).unwrap();
        assert_eq!(
            run_a.checkpoint().unwrap().checksum,
            restored.checkpoint().unwrap().checksum
        );
        assert!(
            !restored
                .world()
                .resource::<PhysicsState>()
                .unwrap()
                .links
                .contains_key(REMOVABLE)
        );

        // Verify bounded capacity caps on PairDiffScratch2d and SimulationScratch2d.
        PAIR_DIFF_SCRATCH_2D.with(|cell| {
            let mut s = cell.borrow_mut();
            s.current_indices.reserve(MAX_PAIR_SCRATCH_CAP_2D * 2);
            s.to_add.reserve(MAX_PAIR_SCRATCH_CAP_2D * 2);
        });
        restored.step(InputState::default()).unwrap();
        PAIR_DIFF_SCRATCH_2D.with(|cell| {
            let s = cell.borrow();
            assert!(s.current_indices.capacity() <= MAX_PAIR_SCRATCH_CAP_2D);
            assert!(s.to_add.capacity() <= MAX_PAIR_SCRATCH_CAP_2D);
        });
        for cap in crate::simulation::simulation_scratch_2d_capacities() {
            assert!(cap <= MAX_BODIES2D * 2);
        }
    }

    #[test]
    fn awake_physics2d_wake_on_impulse_teleport_collision_and_restore_parity() {
        use crate::{COLLIDER2D, Physics2dPlugin, RIGID_BODY2D};
        use engine_core::{
            EngineBuilder, InputState, Transform, body_controls::BodyCommand,
            deferred_commands::EntityLifetime,
        };
        use engine_model::{EntityDef, Scene};
        use serde_json::json;

        const SLEEP_IMPULSE: &str = "55510000-0000-4000-8000-000000000001";
        const SLEEP_TELEPORT: &str = "55510000-0000-4000-8000-000000000002";
        const SLEEP_COLLIDE: &str = "55510000-0000-4000-8000-000000000003";
        const PROJECTILE: &str = "55510000-0000-4000-8000-000000000004";

        let mut entities = BTreeMap::new();
        for i in 0..128usize {
            let id = format!("55520000-0000-4000-8000-{i:012}");
            entities.insert(
                id,
                EntityDef {
                    label: format!("Fixed2d {i}"),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(Transform {
                                translation: [
                                    (i % 16) as f32 * 4.0,
                                    -10.0 - (i / 16) as f32 * 4.0,
                                    0.0,
                                ],
                                ..Default::default()
                            }),
                        ),
                        (
                            RIGID_BODY2D.into(),
                            json!(RigidBody2d {
                                kind: BodyKind2d::Fixed,
                                ..Default::default()
                            }),
                        ),
                        (COLLIDER2D.into(), json!(Collider2d::default())),
                    ]),
                },
            );
        }
        for i in 0..64usize {
            let id = format!("55530000-0000-4000-8000-{i:012}");
            entities.insert(
                id,
                EntityDef {
                    label: format!("Sleeper2d {i}"),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(Transform {
                                translation: [
                                    (i % 8) as f32 * 4.0 + 40.0,
                                    (i / 8) as f32 * 4.0 + 40.0,
                                    0.0,
                                ],
                                ..Default::default()
                            }),
                        ),
                        (
                            RIGID_BODY2D.into(),
                            json!(RigidBody2d {
                                kind: BodyKind2d::Dynamic,
                                gravity_scale: 0.0,
                                ..Default::default()
                            }),
                        ),
                        (COLLIDER2D.into(), json!(Collider2d::default())),
                    ]),
                },
            );
        }
        for (id, pos) in [
            (SLEEP_IMPULSE, [0.0, 20.0, 0.0]),
            (SLEEP_TELEPORT, [10.0, 20.0, 0.0]),
            (SLEEP_COLLIDE, [20.0, 20.0, 0.0]),
            (PROJECTILE, [20.0, 0.0, 0.0]),
        ] {
            entities.insert(
                id.into(),
                EntityDef {
                    label: id.into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(Transform {
                                translation: pos,
                                ..Default::default()
                            }),
                        ),
                        (
                            RIGID_BODY2D.into(),
                            json!(RigidBody2d {
                                kind: BodyKind2d::Dynamic,
                                gravity_scale: 0.0,
                                ..Default::default()
                            }),
                        ),
                        (COLLIDER2D.into(), json!(Collider2d::default())),
                    ]),
                },
            );
        }
        for i in 0..4usize {
            let id = format!("55540000-0000-4000-8000-{i:012}");
            entities.insert(
                id,
                EntityDef {
                    label: format!("Awake2d {i}"),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(Transform {
                                translation: [-25.0 - i as f32 * 5.0, 25.0, 0.0],
                                ..Default::default()
                            }),
                        ),
                        (
                            RIGID_BODY2D.into(),
                            json!(RigidBody2d {
                                kind: BodyKind2d::Dynamic,
                                gravity_scale: 0.0,
                                velocity: [0.0, 3.0],
                                ..Default::default()
                            }),
                        ),
                        (COLLIDER2D.into(), json!(Collider2d::default())),
                    ]),
                },
            );
        }

        let scene = Scene {
            schema_version: 1,
            id: "55500000-0000-4000-8000-000000000000".into(),
            label: "Awake 2D physics wake and restore parity".into(),
            entities,
        };
        let make = || {
            let mut b = EngineBuilder::new();
            b.add_plugin(Physics2dPlugin).unwrap();
            b.build(scene.clone(), 55).unwrap()
        };

        let mut engine = make();
        engine.advance(160, InputState::default()).unwrap();
        for id in [SLEEP_IMPULSE, SLEEP_TELEPORT, SLEEP_COLLIDE] {
            assert!(
                crate::body_motion(engine.world(), id).unwrap().sleeping,
                "expected 2D {id} to be sleeping before wake stimulus"
            );
        }

        // 1. Wake-on-impulse
        let imp_gen = crate::body_motion(engine.world(), SLEEP_IMPULSE)
            .unwrap()
            .target
            .generation;
        engine = engine
            .edited_candidate(|w| {
                crate::queue_body_command(
                    w,
                    &EntityLifetime {
                        entity_id: SLEEP_IMPULSE.into(),
                        generation: imp_gen,
                    },
                    BodyCommand::Impulse {
                        impulse: [6.0, 0.0, 0.0],
                        point: None,
                    },
                )?;
                Ok(())
            })
            .unwrap();
        engine.step(InputState::default()).unwrap();
        assert!(
            !crate::body_motion(engine.world(), SLEEP_IMPULSE)
                .unwrap()
                .sleeping
        );
        assert!(
            engine
                .world()
                .get::<Transform>(SLEEP_IMPULSE)
                .unwrap()
                .translation[0]
                > 0.01
        );
        assert!(
            engine
                .world()
                .get::<RigidBody2d>(SLEEP_IMPULSE)
                .unwrap()
                .velocity[0]
                > 1.0
        );

        // 2. Wake-on-teleport
        engine = engine
            .edited_candidate(|w| {
                let mut t = w.get::<Transform>(SLEEP_TELEPORT).unwrap().clone();
                t.translation = [14.5, 22.0, 0.0];
                w.insert(SLEEP_TELEPORT, t)
            })
            .unwrap();
        engine.step(InputState::default()).unwrap();
        assert_eq!(
            engine
                .world()
                .get::<Transform>(SLEEP_TELEPORT)
                .unwrap()
                .translation,
            [14.5, 22.0, 0.0]
        );
        let state = engine.world().resource::<PhysicsState>().unwrap();
        let link = state.links.get(SLEEP_TELEPORT).unwrap();
        let pos = state.world.bodies[link.body].translation();
        assert!((pos.x - 14.5).abs() < 1e-4);
        assert!((pos.y - 22.0).abs() < 1e-4);

        // 3. Wake-on-collision
        let proj_gen = crate::body_motion(engine.world(), PROJECTILE)
            .unwrap()
            .target
            .generation;
        engine = engine
            .edited_candidate(|w| {
                let mut t = w.get::<Transform>(PROJECTILE).unwrap().clone();
                t.translation = [20.0, 17.0, 0.0];
                w.insert(PROJECTILE, t)?;
                crate::queue_body_command(
                    w,
                    &EntityLifetime {
                        entity_id: PROJECTILE.into(),
                        generation: proj_gen,
                    },
                    BodyCommand::SetVelocity {
                        linear: [0.0, 15.0, 0.0],
                        angular: [0.0; 3],
                    },
                )?;
                Ok(())
            })
            .unwrap();
        engine.advance(20, InputState::default()).unwrap();
        assert!(
            !crate::body_motion(engine.world(), SLEEP_COLLIDE)
                .unwrap()
                .sleeping
        );
        assert!(
            engine
                .world()
                .get::<Transform>(SLEEP_COLLIDE)
                .unwrap()
                .translation[1]
                > 20.1
        );

        // 4. fast_restore + JSON restore parity
        let fast_snap = engine.fast_snapshot().unwrap();
        let json_cp: engine_core::Checkpoint =
            serde_json::from_str(&serde_json::to_string(&engine.checkpoint().unwrap()).unwrap())
                .unwrap();
        let mut json_engine = make();
        json_engine.restore(json_cp).unwrap();
        let mut live_hashes = Vec::with_capacity(30);
        for _ in 0..30 {
            engine.step(InputState::default()).unwrap();
            json_engine.step(InputState::default()).unwrap();
            let h_live = engine.state_hash().unwrap();
            assert_eq!(h_live, json_engine.state_hash().unwrap());
            live_hashes.push(h_live);
        }
        let cp_live = engine.checkpoint().unwrap();
        assert_eq!(cp_live.checksum, json_engine.checkpoint().unwrap().checksum);

        engine.fast_restore(&fast_snap).unwrap();
        for expected_hash in &live_hashes {
            engine.step(InputState::default()).unwrap();
            assert_eq!(&engine.state_hash().unwrap(), expected_hash);
        }
        assert_eq!(cp_live.checksum, engine.checkpoint().unwrap().checksum);
    }

    #[test]
    fn parallel_2d_character_and_top_down_exact_1t_mt_determinism() {
        use crate::{COLLIDER2D, Physics2dPlugin, RIGID_BODY2D};
        use engine_core::{EngineBuilder, InputState, Transform};
        use engine_model::{EntityDef, Scene};
        use serde_json::json;

        // Part A: 16 2D platformer characters (>= PARALLEL_CHARACTER_THRESHOLD2D = 8)
        let mut char_entities = BTreeMap::new();
        char_entities.insert(
            "55600000-0000-4000-8000-000000000000".into(),
            EntityDef {
                label: "Floor2d".into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [0.0, -1.0, 0.0],
                            scale: [200.0, 2.0, 1.0],
                            ..Default::default()
                        }),
                    ),
                    (
                        RIGID_BODY2D.into(),
                        json!(RigidBody2d {
                            kind: BodyKind2d::Fixed,
                            ..Default::default()
                        }),
                    ),
                    (COLLIDER2D.into(), json!(Collider2d::default())),
                ]),
            },
        );
        for i in 0..16usize {
            let id = format!("55610000-0000-4000-8000-{i:012}");
            let (x, vx, jump) = if i < 8 {
                let pair = i / 2;
                let side = if i % 2 == 0 { -0.65 } else { 0.65 };
                let v = if i % 2 == 0 { 4.0 } else { -4.0 };
                (side + pair as f32 * 6.0 - 15.0, v, false)
            } else {
                let k = i - 8;
                (
                    15.0 + k as f32 * 4.0,
                    if k % 2 == 0 { 3.0 } else { -2.5 },
                    k % 3 == 0,
                )
            };
            char_entities.insert(
                id,
                EntityDef {
                    label: format!("Char2d {i}"),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(Transform {
                                translation: [x, 1.0, 0.0],
                                scale: [0.8, 1.8, 1.0],
                                ..Default::default()
                            }),
                        ),
                        (
                            RIGID_BODY2D.into(),
                            json!(RigidBody2d {
                                kind: BodyKind2d::Kinematic,
                                lock_rotation: true,
                                ..Default::default()
                            }),
                        ),
                        (
                            COLLIDER2D.into(),
                            json!(Collider2d {
                                shape: ColliderShape2d::Capsule,
                                ..Default::default()
                            }),
                        ),
                        (
                            crate::CHARACTER_CONTROLLER2D.into(),
                            json!(crate::CharacterController2d::default()),
                        ),
                        (
                            crate::CHARACTER_MOTOR2D.into(),
                            json!(crate::CharacterMotor2d {
                                desired_velocity: vx,
                                jump,
                                ..Default::default()
                            }),
                        ),
                    ]),
                },
            );
        }
        let char_scene = Scene {
            schema_version: 1,
            id: "55600000-0000-4000-8000-0000000000ff".into(),
            label: "Parallel 2D characters 1T vs MT".into(),
            entities: char_entities,
        };
        let make_char = || {
            let mut b = EngineBuilder::new();
            b.add_plugin(Physics2dPlugin).unwrap();
            b.build(char_scene.clone(), 201).unwrap()
        };
        let mut seq_char = make_char();
        let mut par_char = make_char();
        for _ in 0..25 {
            crate::character::set_force_sequential_character_sweeps(true);
            seq_char.step(InputState::default()).unwrap();
            crate::character::set_force_sequential_character_sweeps(false);
            par_char.step(InputState::default()).unwrap();
            assert_eq!(
                seq_char.state_hash().unwrap(),
                par_char.state_hash().unwrap()
            );
        }
        assert_eq!(
            seq_char.checkpoint().unwrap().checksum,
            par_char.checkpoint().unwrap().checksum
        );

        // Part B: 16 2D top-down actors (>= PARALLEL_TOP_DOWN_THRESHOLD2D = 8)
        let mut td_entities = BTreeMap::new();
        td_entities.insert(
            "55700000-0000-4000-8000-000000000000".into(),
            EntityDef {
                label: "Wall2d".into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [0.0, 4.0, 0.0],
                            scale: [40.0, 1.0, 1.0],
                            ..Default::default()
                        }),
                    ),
                    (
                        RIGID_BODY2D.into(),
                        json!(RigidBody2d {
                            kind: BodyKind2d::Fixed,
                            ..Default::default()
                        }),
                    ),
                    (COLLIDER2D.into(), json!(Collider2d::default())),
                ]),
            },
        );
        for i in 0..16usize {
            let id = format!("55710000-0000-4000-8000-{i:012}");
            let (pos, vel) = if i < 8 {
                let pair = i / 2;
                let side = if i % 2 == 0 { -0.7 } else { 0.7 };
                let vx = if i % 2 == 0 { 4.0 } else { -4.0 };
                ([side + pair as f32 * 5.0 - 7.5, 0.0, 0.0], [vx, 1.0])
            } else {
                let k = i - 8;
                (
                    [(k % 4) as f32 * 5.0 - 7.5, -5.0 - (k / 4) as f32 * 4.0, 0.0],
                    [2.0, 3.0],
                )
            };
            td_entities.insert(
                id,
                EntityDef {
                    label: format!("TopDown {i}"),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(Transform {
                                translation: pos,
                                scale: [0.8, 0.8, 1.0],
                                ..Default::default()
                            }),
                        ),
                        (
                            RIGID_BODY2D.into(),
                            json!(RigidBody2d {
                                kind: BodyKind2d::Kinematic,
                                lock_rotation: true,
                                ..Default::default()
                            }),
                        ),
                        (
                            COLLIDER2D.into(),
                            json!(Collider2d {
                                shape: ColliderShape2d::Circle,
                                ..Default::default()
                            }),
                        ),
                        (
                            crate::TOP_DOWN_CONTROLLER2D.into(),
                            json!(crate::TopDownController2d::default()),
                        ),
                        (
                            crate::TOP_DOWN_MOTOR2D.into(),
                            json!(crate::TopDownMotor2d {
                                desired_velocity: vel,
                                ..Default::default()
                            }),
                        ),
                    ]),
                },
            );
        }
        let td_scene = Scene {
            schema_version: 1,
            id: "55700000-0000-4000-8000-0000000000ff".into(),
            label: "Parallel 2D top-down 1T vs MT".into(),
            entities: td_entities,
        };
        let make_td = || {
            let mut b = EngineBuilder::new();
            b.add_plugin(Physics2dPlugin).unwrap();
            b.build(td_scene.clone(), 202).unwrap()
        };
        let mut seq_td = make_td();
        let mut par_td = make_td();
        for _ in 0..25 {
            crate::top_down::set_force_sequential_top_down_sweeps(true);
            seq_td.step(InputState::default()).unwrap();
            crate::top_down::set_force_sequential_top_down_sweeps(false);
            par_td.step(InputState::default()).unwrap();
            assert_eq!(seq_td.state_hash().unwrap(), par_td.state_hash().unwrap());
        }
        assert_eq!(
            seq_td.checkpoint().unwrap().checksum,
            par_td.checkpoint().unwrap().checksum
        );
    }
}
