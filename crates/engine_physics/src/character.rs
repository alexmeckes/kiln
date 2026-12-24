//! Fixed-tick, world-Y-up capsule locomotion using Rapier's swept kinematic controller.
use super::*;
use engine_core::deferred_commands::EntityLifetime;
use rapier3d::control::{CharacterAutostep, CharacterLength, KinematicCharacterController};
use rapier3d::parry::partitioning::{Bvh, BvhBuildStrategy};
use rapier3d::parry::query::ShapeCastOptions;

pub const CHARACTER_CONTROLLER: &str = "engine.character_controller@1";
pub const CHARACTER_MOTOR: &str = "engine.character_motor@1";
/// Minimum active character count before independent 3D character sweeps fan out
/// across the persistent worker pool with deterministic conflict resolution.
pub const PARALLEL_CHARACTER_THRESHOLD3D: usize = 8;
const MAX_CHARACTERS: usize = 128;

#[cfg(test)]
thread_local! {
    static FORCE_SEQUENTIAL_CHARACTER_SWEEPS: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

#[cfg(test)]
pub(crate) fn set_force_sequential_character_sweeps(force: bool) {
    FORCE_SEQUENTIAL_CHARACTER_SWEEPS.with(|cell| cell.set(force));
}

#[cfg(test)]
fn force_sequential_character_sweeps() -> bool {
    FORCE_SEQUENTIAL_CHARACTER_SWEEPS.with(std::cell::Cell::get)
}

#[cfg(not(test))]
fn force_sequential_character_sweeps() -> bool {
    false
}

/// Controller distances are world meters, angles radians, and speeds meters/second.
/// The collider's transform defines capsule diameter (X=Z) and total height (Y).
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct CharacterController {
    pub max_speed: f32,
    pub jump_speed: f32,
    pub gravity: f32,
    pub max_fall_speed: f32,
    pub max_slope_angle: f32,
    pub step_height: f32,
    pub ground_snap: f32,
    pub skin_width: f32,
}
impl Default for CharacterController {
    fn default() -> Self {
        Self {
            max_speed: 12.,
            jump_speed: 7.,
            gravity: 20.,
            max_fall_speed: 50.,
            max_slope_angle: std::f32::consts::FRAC_PI_4,
            step_height: 0.3,
            ground_snap: 0.15,
            skin_width: 0.02,
        }
    }
}

/// Games write `desired_velocity` and a one-tick `jump` request before `physics.step`.
/// The plugin consumes jump regardless of whether it succeeds. Games implement button
/// edges/buffering themselves; setting jump every tick deliberately requests auto-jump.
/// With CharacterMotion present, desired_velocity must be zero and its per-tick
/// world displacement selects planar intent. All other fields are physics output,
/// retained exactly in snapshots/checkpoints.
#[derive(Component, Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct CharacterMotor {
    pub desired_velocity: [f32; 2],
    pub jump: bool,
    pub vertical_velocity: f32,
    pub grounded: bool,
    /// World-space walkable support normal, or [0,0,0] when airborne.
    pub ground_normal: [f32; 3],
    /// Actual world-space displacement/dt, including stepping and collision sliding.
    pub applied_velocity: [f32; 3],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub support: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_platform: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pushed_by: Option<String>,
    pub requested_carry: [f32; 3],
    pub applied_carry: [f32; 3],
    pub carry_blocked: bool,
}

fn validate_controller(config: &CharacterController) -> Result<(), String> {
    if !finite_range(config.max_speed, 0., 100.)
        || !finite_range(config.jump_speed, 0., 100.)
        || !finite_range(config.gravity, 0.01, 100.)
        || !finite_range(config.max_fall_speed, 0.01, 100.)
        || !finite_range(config.max_slope_angle, 0., 1.5)
        || !finite_range(config.step_height, 0., 2.)
        || !finite_range(config.ground_snap, 0., 2.)
        || !finite_range(config.skin_width, 0.001, 0.2)
    {
        return Err("Character controller requires finite bounded speeds, positive gravity/skin, slope 0..1.5 radians and step/snap 0..2 meters".into());
    }
    Ok(())
}
fn validate_motor(motor: &CharacterMotor) -> Result<(), String> {
    if motor
        .support
        .as_ref()
        .is_some_and(|id| !crate::navigation::canonical_id(id))
        || motor
            .blocked_platform
            .as_ref()
            .is_some_and(|id| !crate::navigation::canonical_id(id))
        || motor
            .pushed_by
            .as_ref()
            .is_some_and(|id| !crate::navigation::canonical_id(id))
        || (!motor.grounded && motor.support.is_some())
        || motor
            .requested_carry
            .iter()
            .chain(&motor.applied_carry)
            .any(|v| !v.is_finite() || v.abs() > 1.)
        || motor.carry_blocked
            != ((glam::Vec3::from_array(motor.requested_carry)
                - glam::Vec3::from_array(motor.applied_carry))
            .length()
                > 0.001)
        || !motor
            .desired_velocity
            .iter()
            .all(|v| finite_range(*v, -1000., 1000.))
        || !finite_range(motor.vertical_velocity, -1000., 1000.)
        || !motor
            .applied_velocity
            .iter()
            .all(|v| finite_range(*v, -1000., 1000.))
        || !motor
            .ground_normal
            .iter()
            .all(|v| finite_range(*v, -1., 1.))
        || (motor.grounded
            && (glam::Vec3::from_array(motor.ground_normal).length_squared() - 1.).abs() > 0.001)
        || (!motor.grounded && motor.ground_normal != [0.; 3])
    {
        return Err("Character motor requires finite bounded velocities and a unit support normal when grounded (zero when airborne)".into());
    }
    Ok(())
}
pub(super) fn validate_character(
    config: &CharacterController,
    body: &RigidBody,
    collider: &Collider,
    transform: &Transform,
    frame: Option<&CharacterFrame>,
) -> Result<(), String> {
    validate_controller(config)?;
    if body.kind != "kinematic" || collider.shape != "capsule" || collider.sensor {
        return Err(
            "Characters require a kinematic rigid body and a nonsensor capsule collider".into(),
        );
    }
    let up = glam::Quat::from_array(transform.rotation) * glam::Vec3::Y;
    if (up - frame.map_or(glam::Vec3::Y, CharacterFrame::up)).length_squared() > 1e-8 {
        return Err("Characters must align capsule up with their declared gravity frame (world Y by default)".into());
    }
    if config.skin_width > transform.scale[0] * 0.25
        || config.step_height > transform.scale[1] * 0.5
    {
        return Err("Character skin must be at most one quarter capsule diameter, and step height at most half total capsule height".into());
    }
    Ok(())
}

pub(super) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    character_motion::validate_live(world)?;
    character_frame::validate_world(world)?;
    character_push::validate_world(world)?;
    character_ride::validate_world(world)?;
    let has_controller = world.has_component_type::<CharacterController>();
    let has_motor = world.has_component_type::<CharacterMotor>();
    if !has_controller && !has_motor {
        return Ok(());
    }
    if has_controller {
        let mut count = 0usize;
        for (view, controller) in world.iter_views_with::<CharacterController>() {
            count += 1;
            if count > MAX_CHARACTERS {
                return Err(format!("At most {MAX_CHARACTERS} characters are supported"));
            }
            let id = view.id();
            let local = view
                .get::<Transform>()
                .ok_or("Character missing transform")?;
            let transform = physical_world_transform(local, physical_parent(world, id)?)?;
            validate_character(
                controller,
                view.get::<RigidBody>()
                    .ok_or("Character missing rigid body")?,
                view.get::<Collider>().ok_or("Character missing collider")?,
                &transform,
                view.get::<CharacterFrame>(),
            )?;
            let motor = view
                .get::<CharacterMotor>()
                .ok_or("Character missing motor")?;
            validate_motor(motor)?;
            if let Some(support) = &motor.support
                && (support == id
                    || world.entity_view(support).is_none_or(|v| {
                        v.get::<RigidBody>().is_none()
                            || v.get::<Collider>().is_none_or(|c| c.sensor)
                    }))
            {
                return Err(
                    "Character support must name a distinct nonsensor physical collider".into(),
                );
            }
            for blocked in motor.blocked_platform.iter().chain(motor.pushed_by.iter()) {
                if blocked == id || world.get::<CharacterPlatform>(blocked).is_none() {
                    return Err("Character platform reference is invalid".into());
                }
            }
        }
    }
    if has_motor
        && world
            .iter_views_with::<CharacterMotor>()
            .any(|(view, _)| !has_controller || view.get::<CharacterController>().is_none())
    {
        return Err("Character motor requires a character controller".into());
    }
    Ok(())
}

fn controller(
    config: &CharacterController,
    diameter: f32,
    up: Vector,
) -> KinematicCharacterController {
    KinematicCharacterController {
        up,
        offset: CharacterLength::Absolute(config.skin_width),
        max_slope_climb_angle: config.max_slope_angle,
        min_slope_slide_angle: config.max_slope_angle,
        autostep: (config.step_height > 0.).then_some(CharacterAutostep {
            max_height: CharacterLength::Absolute(config.step_height),
            min_width: CharacterLength::Absolute(diameter * 0.25),
            include_dynamic_bodies: false,
        }),
        snap_to_ground: (config.ground_snap > 0.)
            .then_some(CharacterLength::Absolute(config.ground_snap)),
        ..Default::default()
    }
}

/// Rapier's grounded flag includes unwalkable slopes. Our public grounded contract means
/// a walkable supporting surface, so jumping cannot be refreshed against a steep wall.
fn support_normal(
    queries: &QueryPipeline<'_>,
    shape: &dyn Shape,
    position: &Pose,
    config: &CharacterController,
    up: Vector,
    min_slope_cos: f32,
) -> Option<(ColliderHandle, Vector)> {
    queries
        .cast_shape(
            position,
            -up,
            shape,
            ShapeCastOptions {
                max_time_of_impact: config.skin_width + 0.05,
                target_distance: 0.,
                stop_at_penetration: false,
                compute_impact_geometry_on_penetration: true,
            },
        )
        .and_then(|(handle, hit)| {
            // Shape-cast normal1 is the obstacle's normal in world coordinates.
            (hit.normal1.dot(up) >= min_slope_cos).then_some((handle, hit.normal1))
        })
}

fn angle_cos(angle: f32) -> f32 {
    // glam's pinned scalar/libm path also controls the slope threshold on native/Wasm.
    (glam::Quat::from_rotation_z(angle) * glam::Vec3::Y).y
}

fn same_character_motor_bits(a: &CharacterMotor, b: &CharacterMotor) -> bool {
    a == b
        && same_float_bits(a.desired_velocity, b.desired_velocity)
        && a.vertical_velocity.to_bits() == b.vertical_velocity.to_bits()
        && same_float_bits(a.ground_normal, b.ground_normal)
        && same_float_bits(a.applied_velocity, b.applied_velocity)
        && same_float_bits(a.requested_carry, b.requested_carry)
        && same_float_bits(a.applied_carry, b.applied_carry)
}

/// Non-serialized per-world cache for swept character queries.
///
/// Retains the cloned `ColliderSet`, `RigidBodySet` (with character and platform
/// bodies switched to `Fixed`), precomputed enabled-collider AABBs in ascending
/// UUID order, and the compact list of non-fixed links that may move between ticks.
/// Invalidated on any structural, config, activation, material, or exception edit
/// and dropped on `Clone`/`Deserialize` so checkpoints remain 100% pure.
pub(crate) struct CharacterQueryCache {
    colliders: ColliderSet,
    bodies: RigidBodySet,
    enabled_aabbs: Vec<(usize, Aabb)>,
    slot_to_aabb_pos: Vec<u32>,
    mutable_links: Vec<(RigidBodyHandle, ColliderHandle, bool)>,
    platform_count: usize,
}

impl CharacterQueryCache {
    fn build(physics: &PhysicsState, platforms: &[String]) -> Self {
        let colliders = physics.world.colliders.clone();
        let mut bodies = physics.world.bodies.clone();
        let mut enabled_aabbs = Vec::with_capacity(physics.links.len());
        let mut slot_to_aabb_pos = Vec::new();
        let mut mutable_links = Vec::new();
        for (id, link) in &physics.links {
            let is_char_or_plat = link.character
                || platforms
                    .binary_search_by(|p| p.as_str().cmp(id.as_str()))
                    .is_ok();
            if is_char_or_plat {
                bodies[link.body].set_body_type(RigidBodyType::Fixed, false);
            }
            if link.enabled {
                let slot = link.collider.into_raw_parts().0 as usize;
                if slot_to_aabb_pos.len() <= slot {
                    slot_to_aabb_pos.resize(slot + 1, u32::MAX);
                }
                let pos = enabled_aabbs.len() as u32;
                let aabb = colliders[link.collider].compute_aabb();
                enabled_aabbs.push((slot, aabb));
                slot_to_aabb_pos[slot] = pos;
            }
            if is_char_or_plat || link.config.kind != "fixed" {
                mutable_links.push((link.body, link.collider, is_char_or_plat));
            }
        }
        Self {
            colliders,
            bodies,
            enabled_aabbs,
            slot_to_aabb_pos,
            mutable_links,
            platform_count: platforms.len(),
        }
    }

    fn sync_from(&mut self, physics: &PhysicsState) {
        for &(body_h, coll_h, is_char_or_plat) in &self.mutable_links {
            let live_pos = *physics.world.colliders[coll_h].position();
            if *self.colliders[coll_h].position() != live_pos {
                self.colliders[coll_h].set_position(live_pos);
                let slot = coll_h.into_raw_parts().0 as usize;
                if let Some(&pos) = self.slot_to_aabb_pos.get(slot)
                    && pos != u32::MAX
                {
                    self.enabled_aabbs[pos as usize].1 = self.colliders[coll_h].compute_aabb();
                }
            }
            if !is_char_or_plat {
                let live_body = &physics.world.bodies[body_h];
                let cached_body = &self.bodies[body_h];
                if !live_body.is_sleeping()
                    || live_body.body_type() != cached_body.body_type()
                    || live_body.position() != cached_body.position()
                    || live_body.linvel() != cached_body.linvel()
                    || live_body.angvel() != cached_body.angvel()
                {
                    self.bodies[body_h] = live_body.clone();
                }
            }
        }
    }

    #[inline]
    fn update_collider_pose(&mut self, handle: ColliderHandle, pose: Pose) -> (Aabb, u32) {
        self.colliders[handle].set_position(pose);
        let aabb = self.colliders[handle].compute_aabb();
        let slot = handle.into_raw_parts().0;
        if let Some(&pos) = self.slot_to_aabb_pos.get(slot as usize)
            && pos != u32::MAX
        {
            self.enabled_aabbs[pos as usize].1 = aabb;
        }
        (aabb, slot)
    }
}

struct CharacterStepInput {
    handle: EntityHandle,
    id: String,
    config: CharacterController,
    motor: CharacterMotor,
    motion: Option<character_motion::CharacterMotionRequest>,
    frame: Option<CharacterFrame>,
    push: Option<CharacterPush>,
    ride: Option<CharacterRide>,
}

impl CharacterStepInput {
    fn inherits(&self) -> bool {
        self.ride.as_ref().is_some_and(|ride| ride.inherit_velocity)
    }

    /// Platform whose motion this character keeps on this tick.
    fn carrier(&self) -> Option<&str> {
        if self.motor.grounded {
            // Without inherited velocity a jump leaves the platform's frame at once.
            self.motor
                .support
                .as_deref()
                .filter(|_| !self.motor.jump || self.inherits())
        } else {
            self.ride
                .as_ref()
                .filter(|ride| ride.inherit_velocity)
                .and_then(|ride| ride.attachment.as_ref())
                .map(|attachment| attachment.platform.entity_id.as_str())
        }
    }
}

struct CharacterUpdate {
    handle: EntityHandle,
    id: String,
    motor: CharacterMotor,
    ride: Option<CharacterRide>,
    jumped: bool,
    landed: bool,
}

#[derive(Default)]
struct CharacterScratch3d {
    inputs: Vec<CharacterStepInput>,
    platforms: Vec<String>,
    /// Entity generations parallel to `platforms`, filled only for ride components.
    platform_generations: Vec<u64>,
    tilting_riders: Vec<TiltingRider>,
    updates: Vec<CharacterUpdate>,
    push_receipts: Vec<(String, CharacterPushState)>,
    push_collisions: Vec<rapier3d::control::CharacterCollision>,
}

impl CharacterScratch3d {
    fn clear_and_cap(&mut self) {
        cap_vec_3d(&mut self.inputs, MAX_CHARACTERS);
        cap_vec_3d(&mut self.platforms, MAX_CHARACTERS);
        cap_vec_3d(&mut self.platform_generations, MAX_CHARACTERS);
        cap_vec_3d(&mut self.tilting_riders, MAX_CHARACTERS);
        cap_vec_3d(&mut self.updates, MAX_CHARACTERS);
        cap_vec_3d(&mut self.push_receipts, MAX_CHARACTERS);
        cap_vec_3d(&mut self.push_collisions, MAX_CHARACTERS * 4);
    }
}

std::thread_local! {
    static CHARACTER_SCRATCH_3D: std::cell::RefCell<CharacterScratch3d> =
        std::cell::RefCell::new(CharacterScratch3d::default());
}

#[cfg(test)]
pub(crate) fn character_scratch_3d_capacities() -> [usize; 7] {
    CHARACTER_SCRATCH_3D.with(|cell| {
        let s = cell.borrow();
        [
            s.inputs.capacity(),
            s.platforms.capacity(),
            s.updates.capacity(),
            s.push_receipts.capacity(),
            s.push_collisions.capacity(),
            s.tilting_riders.capacity(),
            s.platform_generations.capacity(),
        ]
    })
}

pub(super) fn step(
    world: &mut EngineWorld,
    context: &TickContext,
) -> Result<Vec<character_motion::PendingMotion>, String> {
    if !world.has_component_type::<CharacterController>() {
        return Ok(Vec::new());
    }
    let mut scratch = CHARACTER_SCRATCH_3D.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| std::mem::take(&mut *s))
            .unwrap_or_default()
    });
    let result = step_with_scratch(world, context, &mut scratch);
    scratch.clear_and_cap();
    CHARACTER_SCRATCH_3D.with(|cell| {
        if let Ok(mut s) = cell.try_borrow_mut() {
            *s = scratch;
        }
    });
    result
}

struct CharacterSweepOutcome {
    motor: CharacterMotor,
    ride: Option<CharacterRide>,
    destination: Pose,
    jumped: bool,
    landed: bool,
    motion_receipt: Option<character_motion::PendingMotion>,
    push_velocity: Vector,
    push_collisions: Vec<rapier3d::control::CharacterCollision>,
    start_aabb: Aabb,
    end_aabb: Aabb,
    query_envelope: Aabb,
    moved: bool,
}

struct CharacterSweepContext<'a> {
    physics: &'a PhysicsState,
    query_bvh: &'a Bvh,
    cache_bodies: &'a RigidBodySet,
    cache_colliders: &'a ColliderSet,
    end_geometry: Option<&'a (ColliderSet, Bvh)>,
    platforms: &'a [String],
    platform_generations: &'a [u64],
    /// Colliders of platforms that move on this tick, sorted; filled only for rides.
    moving_platforms: &'a [(u32, u32)],
    commanded_platforms: bool,
    /// Riders sharing a moving tilting platform's frame, including airborne ones
    /// that inherited its velocity, sorted by collider.
    tilting_riders: &'a [TiltingRider],
    /// Resolved start phases parallel to `tilting_riders`; empty while computing them.
    ride_starts: &'a [CharacterSweepStart],
    has_collision_exceptions: bool,
    dt: f32,
}

#[derive(Clone, Copy)]
struct TiltingRider {
    collider: ColliderHandle,
    support: ColliderHandle,
    input: usize,
}

/// Raw handle order is stable within a tick and never enters saved state.
fn tilting_rider(riders: &[TiltingRider], collider: ColliderHandle) -> Option<usize> {
    riders
        .binary_search_by_key(&collider.into_raw_parts(), |r| r.collider.into_raw_parts())
        .ok()
}

fn tilting_support(riders: &[TiltingRider], collider: ColliderHandle) -> Option<ColliderHandle> {
    tilting_rider(riders, collider).map(|i| riders[i].support)
}

fn is_tilting(physics: &PhysicsState, handle: ColliderHandle) -> bool {
    physics
        .collider_entity(handle)
        .and_then(|id| physics.links.get(id))
        .and_then(|link| link.platform_policy.as_ref())
        .is_some_and(|policy| policy.tilting)
}

/// How a character with a ride component moved with a platform on this tick.
#[derive(Clone, Copy, PartialEq)]
enum RidePhase {
    /// No ride component or no platform motion.
    None,
    /// Carried by the platform under its feet.
    Standing,
    /// Carried by that platform once more while jumping from it.
    Leaving,
    /// Airborne with retained platform velocity.
    Airborne,
}

/// Everything resolved against tick-start geometry: initial separation, support,
/// movement intent and swept platform carry. Riders of a tilting platform finish
/// this phase together before any of them commits an end-of-tick pose.
#[derive(Clone)]
struct CharacterSweepStart {
    motor: CharacterMotor,
    ride: Option<CharacterRide>,
    phase: RidePhase,
    excluded: Option<ColliderHandle>,
    unpenetrated: Vector,
    /// Pose after initial separation and carry.
    position: Pose,
    support: Option<ColliderHandle>,
    jumped: bool,
    desired_translation: Vector,
    carry: Vector,
    carry_request_len: f32,
}

/// Complete end-of-tick pose of one resolved platform.
fn platform_end_pose(physics: &PhysicsState, id: &str, dt: f32) -> Pose {
    let link = &physics.links[id];
    let body = &physics.world.bodies[link.body];
    if body.body_type() == RigidBodyType::KinematicPositionBased {
        *body.next_position()
    } else if link.platform_policy.as_ref().is_some_and(|p| p.rotating) {
        body.predict_position_using_velocity(dt)
    } else {
        Pose::from_translation(Vector::from_array(link.config.velocity) * dt) * *body.position()
    }
}

impl CharacterSweepContext<'_> {
    fn platform_lifetime(&self, id: &str) -> Option<EntityLifetime> {
        let index = self
            .platforms
            .binary_search_by(|p| p.as_str().cmp(id))
            .ok()?;
        Some(EntityLifetime {
            entity_id: id.to_owned(),
            generation: *self.platform_generations.get(index)?,
        })
    }

    /// Velocity over this tick of the platform point that ends at `at`.
    fn platform_velocity(&self, id: &str, at: Vector) -> Vector {
        let body = &self.physics.world.bodies[self.physics.links[id].body];
        let end = platform_end_pose(self.physics, id, self.dt);
        let from = body
            .position()
            .transform_point(end.inverse_transform_point(at));
        (at - from) / self.dt
    }

    /// Velocity a ride takes from its support: a platform over this tick, or another
    /// character as last solved. Loose bodies keep the ordinary character behavior.
    fn support_velocity(&self, support: ColliderHandle, at: Vector) -> Vector {
        let Some(id) = self.physics.collider_entity(support) else {
            return Vector::ZERO;
        };
        let link = &self.physics.links[id];
        if self.platform_lifetime(id).is_some() {
            self.platform_velocity(id, at)
        } else if link.character {
            self.physics.world.bodies[link.body].linvel()
        } else {
            Vector::ZERO
        }
    }

    /// Vertical platform speed that an arriving ride character is judged against. A
    /// sinking deck counts only for the character that left it: anyone else is caught.
    fn platform_climb(
        &self,
        input: &CharacterStepInput,
        support: ColliderHandle,
        at: Vector,
    ) -> f32 {
        if input.motor.grounded || !input.inherits() {
            return 0.;
        }
        let Some(id) = self
            .physics
            .collider_entity(support)
            .filter(|id| self.platform_lifetime(id).is_some())
        else {
            return 0.;
        };
        let climb = self.platform_velocity(id, at).y;
        let left = input
            .ride
            .as_ref()
            .and_then(|ride| ride.attachment.as_ref())
            .is_some_and(|a| a.platform.entity_id == id);
        if left { climb } else { climb.max(0.) }
    }
}

fn start_character_sweep(
    ctx: &CharacterSweepContext<'_>,
    input: &CharacterStepInput,
) -> Result<CharacterSweepStart, String> {
    let CharacterSweepContext {
        physics,
        query_bvh,
        cache_bodies,
        cache_colliders,
        platforms,
        tilting_riders,
        has_collision_exceptions,
        dt,
        ..
    } = *ctx;
    let entity_handle = input.handle;
    let id = input.id.as_str();
    let config = &input.config;
    let mut motor = input.motor.clone();
    let mut ride = input.ride.clone();
    let mut phase = RidePhase::None;
    if let Some(ride) = &mut ride {
        ride.carry_yaw = 0.;
        if ride.attachment.as_ref().is_some_and(|a| {
            ctx.platform_lifetime(&a.platform.entity_id).as_ref() != Some(&a.platform)
        }) {
            ride.attachment = None;
        }
    }
    let motion = &input.motion;
    let frame = &input.frame;
    let link = physics
        .links
        .get_by_handle_checked(entity_handle, id)
        .expect("character physics link");
    let handle = link.body;
    let shape = physics.world.colliders[link.collider].shape();
    let start = *physics.world.bodies[handle].position();
    let start_aabb = shape.compute_aabb(&start);
    let up = frame
        .as_ref()
        .map_or(Vector::Y, |frame| Vector::from_array(frame.up().to_array()));
    let min_slope_cos = angle_cos(config.max_slope_angle);
    let controller = controller(config, link.last_transform.scale[0], up);
    let mut excluded = motor
        .blocked_platform
        .as_ref()
        .and_then(|id| physics.links.get(id))
        .map(|l| l.collider);
    if let Some(handle) = excluded
        && (is_tilting(physics, handle)
            || !cache_colliders[handle]
                .compute_aabb()
                .intersects(&start_aabb))
    {
        excluded = None;
        motor.blocked_platform = None;
    }
    motor.pushed_by = None;
    motor.requested_carry = [0.; 3];
    motor.applied_carry = [0.; 3];
    motor.carry_blocked = false;
    let pair_exclusions = if has_collision_exceptions {
        crate::collision_exceptions::excluded_colliders(physics, id)
    } else {
        BTreeSet::new()
    };
    let pair_exclusions = &pair_exclusions;
    let has_pair_exclusions = !pair_exclusions.is_empty();
    // Riders of one tilting platform move together. Until each has its own
    // end-of-tick pose, a neighbour's start pose is a mixed-time obstacle, so this
    // phase skips them and the end-of-tick sweep resolves them.
    let shared_support = tilting_support(tilting_riders, link.collider);
    let co_rider = move |h: ColliderHandle| {
        shared_support.is_some() && tilting_support(tilting_riders, h) == shared_support
    };
    let not_blocked = move |h: ColliderHandle, _: &rapier3d::prelude::Collider| {
        Some(h) != excluded
            && !co_rider(h)
            && (!has_pair_exclusions || !pair_exclusions.contains(&h.into_raw_parts()))
    };
    let queries = QueryPipeline {
        dispatcher: physics.world.narrow_phase.query_dispatcher(),
        bvh: query_bvh,
        bodies: cache_bodies,
        colliders: cache_colliders,
        filter: QueryFilter::default()
            .groups(physics.world.colliders[link.collider].collision_groups())
            .exclude_rigid_body(handle)
            .exclude_sensors()
            .predicate(&not_blocked),
    };
    let unpenetrated = controller.move_shape(dt, &queries, shape, &start, Vector::ZERO, |_| {});
    let mut position = Pose::from_translation(unpenetrated.translation) * start;
    let support = support_normal(&queries, shape, &position, config, up, min_slope_cos);
    let supported = support.is_some();
    // A character arriving from the air meets a platform at their relative speed.
    let landing = !motor.grounded && input.inherits();
    let resting = support.is_some_and(|(handle, _)| {
        motor.vertical_velocity <= ctx.platform_climb(input, handle, position.translation)
    });
    let jumped = motor.jump && resting;
    if jumped {
        motor.vertical_velocity = config.jump_speed;
    } else if resting {
        // Fresh walkable support cancels gravity. Feeding a downward
        // component into Rapier's slope decomposition every grounded
        // tick can turn a nearly-unit floor normal into a negative
        // roundoff residual and incorrectly discard planar movement.
        // Ground snap follows descending terrain; losing support
        // resumes gravity on the next tick. Solid sweeps stay active.
        motor.vertical_velocity = 0.;
    } else {
        if input.motor.grounded
            && !supported
            && let Some(ride) = ride.as_ref().filter(|ride| ride.inherit_velocity)
        {
            // The support vanished between ticks; its climb was never handed over.
            motor.vertical_velocity = ride.velocity[1];
        }
        motor.vertical_velocity =
            (motor.vertical_velocity - config.gravity * dt).max(-config.max_fall_speed);
    }
    let mut desired_translation = if let Some(request) = motion {
        Vector::new(
            request.displacement[0],
            motor.vertical_velocity * dt,
            request.displacement[2],
        )
    } else {
        // Preserve the existing velocity branch and multiplication
        // order exactly when explicit displacement mode is absent.
        let planar =
            glam::Vec2::from_array(motor.desired_velocity).clamp_length_max(config.max_speed);
        let velocity = Vector::new(planar.x, motor.vertical_velocity, planar.y);
        frame
            .as_ref()
            .map_or(velocity, |frame| frame.vector(velocity))
            * dt
    };
    let mut carry = Vector::ZERO;
    let mut carry_request_len = 0.0f32;
    // A jump that keeps platform velocity rides the platform for this whole tick, so
    // the deck neither slides away from nor rises into the character's feet.
    let leaving = jumped && input.inherits();
    if (!jumped || leaving)
        && !platforms.is_empty()
        && (motor.vertical_velocity <= 0. || leaving)
        && (resting || !landing)
        && let Some((support_handle, _)) = support
        && let Some(platform_id) = physics
            .collider_entity(support_handle)
            .filter(|pid| platforms.binary_search_by(|p| p.as_str().cmp(pid)).is_ok())
        && let Some(platform_link) = physics.links.get(platform_id)
    {
        let platform_body = &physics.world.bodies[platform_link.body];
        let policy = platform_link
            .platform_policy
            .as_ref()
            .ok_or("Platform policy missing")?;
        // An upright capsule touches a tilting deck through its lower cap. A ride
        // carries that center, which keeps both the deck position and the clearance.
        let foot = if policy.tilting && ride.is_some() {
            character_ride::foot_offset(link.last_transform.scale)
        } else {
            Vector::ZERO
        };
        let anchor = position.translation + foot;
        let requested = if platform_body.body_type() == RigidBodyType::KinematicPositionBased {
            let local = platform_body.position().inverse_transform_point(anchor);
            platform_body.next_position().transform_point(local) - anchor
        } else if policy.rotating && policy.yaw_speed != 0. {
            let local = platform_body
                .position()
                .inverse_transform_point(position.translation);
            platform_body
                .predict_position_using_velocity(dt)
                .transform_point(local)
                - position.translation
        } else {
            Vector::from_array(platform_link.config.velocity) * dt
        };
        carry_request_len += requested.length();
        motor.requested_carry = requested.to_array();
        let not_support = move |h: ColliderHandle, _: &rapier3d::prelude::Collider| {
            h != support_handle
                && Some(h) != excluded
                && !co_rider(h)
                && (!has_pair_exclusions || !pair_exclusions.contains(&h.into_raw_parts()))
        };
        let carry_queries = QueryPipeline {
            filter: queries.filter.predicate(&not_support),
            ..queries
        };
        let mut carry_controller = controller;
        if policy.rotating || leaving {
            carry_controller.snap_to_ground = None;
            carry_controller.autostep = None;
        }
        carry = if requested == Vector::ZERO {
            Vector::ZERO
        } else if platform_body.body_type() == RigidBodyType::KinematicPositionBased
            && platform_body.angvel() != Vector::ZERO
        {
            let angle = platform_body.angvel().length() * dt;
            let radius = (position.translation - platform_body.translation()).length();
            let max_angle = if radius > 0. {
                (2. * config.skin_width / radius).sqrt().min(0.01)
            } else {
                0.01
            };
            let segments = (angle / max_angle).ceil().max(1.) as u32;
            if segments > 32 {
                return Err("Commanded platform carry exceeds 32 arc segments".into());
            }
            let local = platform_body.position().inverse_transform_point(anchor);
            let mut carried = Vector::ZERO;
            for segment in 1..=segments {
                let desired = if segment == segments {
                    requested
                } else {
                    platform_body
                        .predict_position_using_velocity(dt * segment as f32 / segments as f32)
                        .transform_point(local)
                        - anchor
                };
                let at = Pose::from_translation(carried) * position;
                let remaining = desired - carried;
                let applied = carry_controller
                    .move_shape(
                        dt / segments as f32,
                        &carry_queries,
                        shape,
                        &at,
                        remaining,
                        |_| {},
                    )
                    .translation;
                carried += applied;
                if (remaining - applied).length() > 0.001 {
                    break;
                }
            }
            carried
        } else {
            carry_controller
                .move_shape(dt, &carry_queries, shape, &position, requested, |_| {})
                .translation
        };
        motor.applied_carry = carry.to_array();
        motor.carry_blocked = (requested - carry).length() > 0.001;
        if motor.carry_blocked && !policy.tilting {
            motor.blocked_platform = Some(platform_id.to_owned());
            excluded = Some(support_handle);
        }
        position = Pose::from_translation(carry) * position;
        if let Some(ride) = &mut ride {
            // An obstacle that also stops an airborne rider cuts this on its next tick.
            ride.velocity = (requested / dt).to_array();
            ride.carry_yaw = character_ride::turn_between(
                platform_body.position().rotation,
                platform_end_pose(physics, platform_id, dt).rotation,
            );
            ride.attachment = ctx.platform_lifetime(platform_id).map(|platform| {
                character_ride::attach(
                    platform,
                    platform_body.position(),
                    &position,
                    character_ride::foot_offset(link.last_transform.scale),
                )
            });
            phase = if leaving {
                motor.vertical_velocity += ride.velocity[1];
                RidePhase::Leaving
            } else {
                RidePhase::Standing
            };
        }
    } else if let Some(ride) = &mut ride {
        let resting_on = support.map(|(handle, _)| handle).filter(|_| resting);
        if !ride.inherit_velocity {
            ride.velocity = [0.; 3];
        } else if let Some(handle) = resting_on {
            // Another character underfoot still carries its rider.
            let velocity = ctx.support_velocity(handle, position.translation);
            ride.velocity = [velocity.x, 0., velocity.z]
                .map(|v| v.clamp(-character_ride::MAX_VELOCITY, character_ride::MAX_VELOCITY));
        }
        // Climb or sink with the platform left behind as far as the character's own
        // vertical motion already agrees, so its end pose never catches this start.
        let climb = ride
            .attachment
            .as_ref()
            .filter(|_| landing && !resting)
            .map_or(0., |a| {
                ctx.platform_velocity(&a.platform.entity_id, position.translation)
                    .y
            });
        let shared = if climb * motor.vertical_velocity > 0. {
            climb.abs().min(motor.vertical_velocity.abs()) * climb.signum() * dt
        } else {
            0.
        };
        desired_translation.y -= shared;
        let requested = Vector::new(ride.velocity[0] * dt, shared, ride.velocity[2] * dt);
        if requested != Vector::ZERO {
            let mut ceiling = false;
            // Tick-start poses of moving platforms are stale for a character moving
            // with them. The swept push and end-of-tick sweep test their real motion.
            let moving = ctx.moving_platforms;
            let not_moving = move |h: ColliderHandle, _: &rapier3d::prelude::Collider| {
                Some(h) != resting_on
                    && Some(h) != excluded
                    && moving.binary_search(&h.into_raw_parts()).is_err()
                    && !co_rider(h)
                    && (!has_pair_exclusions || !pair_exclusions.contains(&h.into_raw_parts()))
            };
            let drift_queries = QueryPipeline {
                filter: queries.filter.predicate(&not_moving),
                ..queries
            };
            let mut drift_controller = controller;
            drift_controller.snap_to_ground = None;
            drift_controller.autostep = None;
            carry = drift_controller
                .move_shape(
                    dt,
                    &drift_queries,
                    shape,
                    &position,
                    requested,
                    |collision| {
                        // Characters have not all moved yet, so a neighbour's old pose
                        // delays this one without ending its momentum.
                        let normal = collision.hit.normal1;
                        ceiling |= normal.dot(up) < -0.1;
                        if normal.dot(up) < min_slope_cos
                            && let Some(link) = physics
                                .collider_entity(collision.handle)
                                .and_then(|id| physics.links.get(id))
                            && !link.character
                        {
                            // Tick-start velocities: an earlier character's push
                            // must not reach this sweep in only one evaluation order.
                            let body = &cache_bodies[link.body];
                            let surface = body.velocity_at_point(collision.hit.witness1);
                            character_ride::clip(&mut ride.velocity, normal, surface);
                        }
                    },
                )
                .translation;
            if ceiling && motor.vertical_velocity > 0. {
                motor.vertical_velocity = 0.;
                desired_translation.y = 0.;
            }
            carry_request_len += requested.length();
            position = Pose::from_translation(carry) * position;
            phase = RidePhase::Airborne;
        }
    }
    Ok(CharacterSweepStart {
        motor,
        ride,
        phase,
        excluded,
        unpenetrated: unpenetrated.translation,
        position,
        support: support.map(|(handle, _)| handle),
        jumped,
        desired_translation,
        carry,
        carry_request_len,
    })
}

fn evaluate_character_sweep(
    ctx: &CharacterSweepContext<'_>,
    input: &CharacterStepInput,
) -> Result<CharacterSweepOutcome, String> {
    let CharacterSweepContext {
        physics,
        query_bvh,
        cache_bodies,
        cache_colliders,
        end_geometry,
        commanded_platforms,
        tilting_riders,
        ride_starts,
        has_collision_exceptions,
        dt,
        ..
    } = *ctx;
    let entity_handle = input.handle;
    let id = input.id.as_str();
    let config = &input.config;
    let push = &input.push;
    let link = physics
        .links
        .get_by_handle_checked(entity_handle, id)
        .expect("character physics link");
    let shape = physics.world.colliders[link.collider].shape();
    let handle = link.body;
    let start = *physics.world.bodies[handle].position();
    let start_aabb = shape.compute_aabb(&start);
    let up = input
        .frame
        .as_ref()
        .map_or(Vector::Y, |frame| Vector::from_array(frame.up().to_array()));
    let min_slope_cos = angle_cos(config.max_slope_angle);
    let mut controller = controller(config, link.last_transform.scale[0], up);
    let shared = tilting_rider(tilting_riders, link.collider);
    let shared_support = shared.map(|i| tilting_riders[i].support);
    let CharacterSweepStart {
        mut motor,
        mut ride,
        phase,
        mut excluded,
        unpenetrated,
        mut position,
        support,
        jumped,
        desired_translation,
        mut carry,
        mut carry_request_len,
    } = match shared.and_then(|i| ride_starts.get(i)) {
        Some(start) => start.clone(),
        None => start_character_sweep(ctx, input)?,
    };
    let pair_exclusions = if has_collision_exceptions {
        crate::collision_exceptions::excluded_colliders(physics, id)
    } else {
        BTreeSet::new()
    };
    let pair_exclusions = &pair_exclusions;
    let has_pair_exclusions = !pair_exclusions.is_empty();
    let co_rider = move |h: ColliderHandle| {
        shared_support.is_some() && tilting_support(tilting_riders, h) == shared_support
    };
    let mut push_collisions = Vec::new();
    let mut push_velocity = Vector::ZERO;
    let (translation, normal, ceiling, mid_position, sweep_pad) = {
        let end_bvh = end_geometry.map_or(query_bvh, |(_, bvh)| bvh);
        let end_colliders = end_geometry.map_or(cache_colliders, |(colliders, _)| colliders);
        let filter = QueryFilter::default()
            .groups(physics.world.colliders[link.collider].collision_groups())
            .exclude_rigid_body(handle)
            .exclude_sensors();
        if commanded_platforms {
            let mut push_excluded = pair_exclusions.clone();
            if let Some(h) = excluded {
                push_excluded.insert(h.into_raw_parts());
            }
            if (!jumped || phase == RidePhase::Leaving)
                && let Some(h) = support
            {
                push_excluded.insert(h.into_raw_parts());
            }
            // Retained velocity is real motion relative to every platform, including
            // the one it came from.
            let (push_from, push_motion) = if phase == RidePhase::Airborne {
                (
                    Pose::from_translation(-carry) * position,
                    carry + desired_translation,
                )
            } else {
                (position, desired_translation)
            };
            if let Some((platform_id, requested)) = crate::platform_motion::swept_push(
                physics,
                id,
                &push_from,
                push_motion / dt,
                dt,
                &push_excluded,
                config.skin_width,
            )? {
                carry_request_len += requested.length();
                let pushing = physics.links[&platform_id].collider;
                let not_push = |h: ColliderHandle, _: &rapier3d::prelude::Collider| {
                    h != pushing
                        && Some(h) != excluded
                        && !co_rider(h)
                        && (!has_pair_exclusions || !pair_exclusions.contains(&h.into_raw_parts()))
                };
                // A carried rider already stands in the end frame, so its own deck
                // and rails must be tested there too.
                let (bvh, colliders) = if shared_support.is_some() {
                    (end_bvh, end_colliders)
                } else {
                    (query_bvh, cache_colliders)
                };
                let push_queries = QueryPipeline {
                    dispatcher: physics.world.narrow_phase.query_dispatcher(),
                    bvh,
                    bodies: cache_bodies,
                    colliders,
                    filter: filter.predicate(&not_push),
                };
                let mut push_control = controller;
                push_control.snap_to_ground = None;
                push_control.autostep = None;
                let applied = push_control
                    .move_shape(dt, &push_queries, shape, &position, requested, |_| {})
                    .translation;
                motor.pushed_by = Some(platform_id.clone());
                motor.requested_carry =
                    (Vector::from_array(motor.requested_carry) + requested).to_array();
                motor.applied_carry =
                    (Vector::from_array(motor.applied_carry) + applied).to_array();
                motor.carry_blocked = (Vector::from_array(motor.requested_carry)
                    - Vector::from_array(motor.applied_carry))
                .length()
                    > 0.001;
                if (requested - applied).length() > 0.001 && !is_tilting(physics, pushing) {
                    motor.blocked_platform = Some(platform_id.clone());
                    excluded = Some(pushing);
                }
                position = Pose::from_translation(applied) * position;
                carry += applied;
                if phase == RidePhase::Airborne
                    && let Some(ride) = &mut ride
                    && let Some(normal) = requested.try_normalize()
                {
                    let body = &physics.world.bodies[physics.links[&platform_id].body];
                    let surface = body.velocity_at_point(position.translation);
                    character_ride::clip(&mut ride.velocity, normal, surface);
                }
            }
        }
        let not_blocked_end = |h: ColliderHandle, _: &rapier3d::prelude::Collider| {
            Some(h) != excluded
                && (!has_pair_exclusions || !pair_exclusions.contains(&h.into_raw_parts()))
        };
        let queries = QueryPipeline {
            dispatcher: physics.world.narrow_phase.query_dispatcher(),
            bvh: end_bvh,
            bodies: cache_bodies,
            colliders: end_colliders,
            filter: filter.predicate(&not_blocked_end),
        };
        // Penetration is only corrected by a motionless sweep. Separate a walking
        // rider from neighbours whose carry was obstructed before it moves.
        let mut settled = Vector::ZERO;
        if (shared_support.is_some() || phase == RidePhase::Airborne)
            && desired_translation != Vector::ZERO
        {
            let mut settle = controller;
            settle.snap_to_ground = None;
            settle.autostep = None;
            settled = settle
                .move_shape(dt, &queries, shape, &position, Vector::ZERO, |_| {})
                .translation;
            position = Pose::from_translation(settled) * position;
        }
        // A jump from a sinking deck rises relative to it even while falling.
        let climbing_from = ride
            .as_ref()
            .filter(|_| phase == RidePhase::Airborne)
            .and_then(|ride| ride.attachment.as_ref())
            .map_or(0., |a| {
                ctx.platform_velocity(&a.platform.entity_id, position.translation)
                    .y
                    .min(0.)
            });
        let rising = motor.vertical_velocity > climbing_from || phase == RidePhase::Leaving;
        if rising {
            controller.snap_to_ground = None;
        }
        if push.is_some() {
            push_velocity = desired_translation / dt;
        }
        let mut ceiling = false;
        let moved = controller.move_shape(
            dt,
            &queries,
            shape,
            &position,
            desired_translation,
            |collision| {
                if push.is_some() {
                    push_collisions.push(collision);
                }
                if collision.hit.normal1.dot(up) < -0.1 {
                    ceiling = true;
                }
            },
        );
        let end = Pose::from_translation(moved.translation) * position;
        let landing = !input.motor.grounded && input.inherits();
        let normal = if phase == RidePhase::Leaving || (rising && !landing) {
            None
        } else {
            support_normal(&queries, shape, &end, config, up, min_slope_cos).filter(|(h, _)| {
                !landing
                    || motor.vertical_velocity <= ctx.platform_climb(input, *h, end.translation)
            })
        };
        let sweep_pad = desired_translation.length()
            + carry_request_len
            + config.step_height
            + config.ground_snap
            + config.skin_width
            + 0.1;
        (
            unpenetrated + carry + settled + moved.translation,
            normal,
            ceiling,
            position,
            sweep_pad,
        )
    };
    let landed = !motor.grounded && normal.is_some();
    motor.jump = false;
    motor.grounded = normal.is_some();
    // Rotated Rapier collider frames can return a support normal a few
    // ulps outside [-1,1]. Publish a normalized producer observation;
    // retain strict authored/checkpoint validation instead of weakening it.
    motor.ground_normal = match normal {
        Some((_, normal)) => glam::Vec3::from_array(normal.to_array())
            .try_normalize()
            .ok_or("Invalid physical support normal")?
            .to_array(),
        None => [0.; 3],
    };
    motor.support =
        normal.and_then(|(handle, _)| physics.collider_entity(handle).map(str::to_owned));
    if motor.grounded || (ceiling && motor.vertical_velocity > 0.) {
        motor.vertical_velocity = 0.;
    }
    motor.applied_velocity = (translation / dt).to_array();
    let mut destination = Pose::from_translation(translation) * start;
    let motion_receipt = input.motion.as_ref().map(|request| {
        let rotation =
            character_motion::turned_rotation(start.rotation.to_array(), request.delta_yaw);
        destination.rotation =
            Rotation::from_xyzw(rotation[0], rotation[1], rotation[2], rotation[3]);
        character_motion::PendingMotion {
            handle: entity_handle,
            id: id.to_owned(),
            request: request.clone(),
            start_translation: start.translation.to_array(),
            start_rotation: start.rotation.to_array(),
        }
    });
    if let Some(ride) = &mut ride {
        finish_ride(ctx, id, ride, &mut motor, phase, &start, &mut destination);
    }
    let end_aabb = shape.compute_aabb(&destination);
    let mid_aabb = shape.compute_aabb(&mid_position);
    let query_envelope = start_aabb
        .merged(&mid_aabb)
        .merged(&end_aabb)
        .loosened(sweep_pad);
    Ok(CharacterSweepOutcome {
        motor,
        ride,
        destination,
        jumped,
        landed,
        motion_receipt,
        push_velocity,
        push_collisions,
        start_aabb,
        end_aabb,
        query_envelope,
        moved: destination != start,
    })
}

/// Publish the ride against the platform's end-of-tick pose.
fn finish_ride(
    ctx: &CharacterSweepContext<'_>,
    id: &str,
    ride: &mut CharacterRide,
    motor: &mut CharacterMotor,
    phase: RidePhase,
    start: &Pose,
    destination: &mut Pose,
) {
    let physics = ctx.physics;
    if ride.turn && ride.carry_yaw != 0. {
        let [x, y, z, w] =
            character_motion::turned_rotation(start.rotation.to_array(), ride.carry_yaw);
        destination.rotation = Rotation::from_xyzw(x, y, z, w);
    }
    let foot = character_ride::foot_offset(physics.links[id].last_transform.scale);
    let support = motor
        .support
        .as_deref()
        .and_then(|id| ctx.platform_lifetime(id));
    if motor.grounded {
        let continued = phase == RidePhase::Standing
            && ride.attachment.as_ref().map(|a| &a.platform) == support.as_ref();
        if !continued {
            // Landing or stepping across takes the new ground's velocity.
            let ground = motor
                .support
                .as_deref()
                .and_then(|id| physics.links.get(id));
            ride.velocity = ground
                .map_or(Vector::ZERO, |link| {
                    ctx.support_velocity(link.collider, destination.translation + foot)
                })
                .to_array()
                .map(|v| v.clamp(-character_ride::MAX_VELOCITY, character_ride::MAX_VELOCITY));
        }
    } else if phase == RidePhase::Standing {
        if ride.inherit_velocity {
            motor.vertical_velocity = ride.velocity[1];
        } else {
            ride.velocity = [0.; 3];
        }
    }
    let platform = if motor.grounded {
        support
    } else {
        ride.attachment.take().map(|a| a.platform)
    };
    ride.attachment = platform.map(|platform| {
        let end = platform_end_pose(physics, &platform.entity_id, ctx.dt);
        character_ride::attach(platform, &end, destination, foot)
    });
}

fn step_with_scratch(
    world: &mut EngineWorld,
    context: &TickContext,
    scratch: &mut CharacterScratch3d,
) -> Result<Vec<character_motion::PendingMotion>, String> {
    let has_motion = world.has_component_type::<CharacterMotion>();
    let has_frame = world.has_component_type::<CharacterFrame>();
    let has_push = world.has_component_type::<CharacterPush>();
    let has_ride = world.has_component_type::<CharacterRide>();
    scratch.inputs.clear();
    for (view, config) in world.iter_views_with::<CharacterController>() {
        if !view.is_active() {
            continue;
        }
        let handle = view.handle();
        let id = view.id();
        scratch.inputs.push(CharacterStepInput {
            handle,
            id: id.to_owned(),
            config: config.clone(),
            motor: view.get::<CharacterMotor>().unwrap().clone(),
            motion: if has_motion {
                view.get::<CharacterMotion>().map(|motion| {
                    motion
                        .request
                        .clone()
                        .unwrap_or(character_motion::CharacterMotionRequest {
                            tick: world.tick(),
                            displacement: [0.; 3],
                            delta_yaw: 0.,
                        })
                })
            } else {
                None
            },
            frame: if has_frame {
                view.get::<CharacterFrame>().cloned()
            } else {
                None
            },
            push: if has_push {
                view.get::<CharacterPush>().cloned()
            } else {
                None
            },
            ride: if has_ride {
                view.get::<CharacterRide>().cloned()
            } else {
                None
            },
        });
    }
    if scratch.inputs.is_empty() {
        return Ok(Vec::new());
    }
    scratch.platforms.clear();
    scratch.platform_generations.clear();
    if world.has_component_type::<CharacterPlatform>() {
        for (view, _) in world.iter_views_with::<CharacterPlatform>() {
            if view.is_active() {
                scratch.platforms.push(view.id().to_owned());
                if has_ride {
                    scratch.platform_generations.push(
                        world
                            .entity_generation(view.id())
                            .ok_or("Missing platform lifetime")?,
                    );
                }
            }
        }
    }
    let platforms = &scratch.platforms;
    let platform_generations = scratch.platform_generations.as_slice();
    scratch.tilting_riders.clear();
    scratch.updates.clear();
    scratch.push_receipts.clear();
    let mut motion_receipts = Vec::new();
    {
        let physics = world.resource_mut::<PhysicsState>().unwrap();
        physics.invalidate_query_cache();
        physics.ensure_collider_index();
        physics.world.integration_parameters.dt = context.dt;
        // Reconciliation may add/remove/teleport colliders. A separate derived query
        // BVH sees those edits without running collision_pipeline before physics_pipeline:
        // doing both mutates persistent-island bookkeeping twice and breaks Rapier's
        // touching-pair invariants. This scratch tree contains no checkpoint state.
        physics
            .world
            .bodies
            .propagate_modified_body_positions_to_colliders(&mut physics.world.colliders);
        let mut cache = match physics.character_cache.take() {
            Some(mut cached) if cached.platform_count == platforms.len() => {
                cached.sync_from(physics);
                cached
            }
            _ => CharacterQueryCache::build(physics, platforms),
        };
        for (index, input) in scratch.inputs.iter().enumerate() {
            // A resting platform needs no shared frame: its riders keep the ordinary
            // character path.
            if let Some(support) = input.carrier()
                && platforms
                    .binary_search_by(|p| p.as_str().cmp(support))
                    .is_ok()
                && let Some(support) = physics.links.get(support)
                && support.platform_policy.as_ref().is_some_and(|p| p.tilting)
                && let body = &physics.world.bodies[support.body]
                && body.body_type() == RigidBodyType::KinematicPositionBased
                && (body.linvel() != Vector::ZERO || body.angvel() != Vector::ZERO)
                && let Some(rider) = physics.links.get(&input.id)
            {
                scratch.tilting_riders.push(TiltingRider {
                    collider: rider.collider,
                    support: support.collider,
                    input: index,
                });
            }
        }
        scratch
            .tilting_riders
            .sort_unstable_by_key(|r| r.collider.into_raw_parts());
        let tilting_riders = scratch.tilting_riders.as_slice();
        let mut query_bvh = Bvh::from_iter(
            BvhBuildStrategy::Binned,
            cache.enabled_aabbs.iter().copied(),
        );
        let commanded_platforms = !platforms.is_empty()
            && platforms.iter().any(|id| {
                physics.world.bodies[physics.links[id].body].body_type()
                    == RigidBodyType::KinematicPositionBased
            });
        let has_collision_exceptions = !physics.collision_exceptions.is_empty();
        let mut moving_platforms = Vec::new();
        if has_ride {
            for id in platforms {
                let link = &physics.links[id];
                if platform_end_pose(physics, id, context.dt)
                    != *physics.world.bodies[link.body].position()
                {
                    moving_platforms.push(link.collider.into_raw_parts());
                }
            }
            moving_platforms.sort_unstable();
        }
        // Resolve every shared-frame carry from tick-start geometry before any
        // character commits, so an obstructed rider is predicted where it really is.
        let ride_starts = if tilting_riders.is_empty() {
            Vec::new()
        } else {
            let inputs = scratch.inputs.as_slice();
            let start_ctx = CharacterSweepContext {
                physics: &*physics,
                query_bvh: &query_bvh,
                cache_bodies: &cache.bodies,
                cache_colliders: &cache.colliders,
                end_geometry: None,
                platforms,
                platform_generations,
                moving_platforms: &moving_platforms,
                commanded_platforms,
                tilting_riders,
                ride_starts: &[],
                has_collision_exceptions,
                dt: context.dt,
            };
            let start =
                |i: usize| start_character_sweep(&start_ctx, &inputs[tilting_riders[i].input]);
            if !force_sequential_character_sweeps()
                && tilting_riders.len() >= PARALLEL_CHARACTER_THRESHOLD3D
            {
                let chunk = (tilting_riders.len() / crate::parallel::worker_count()).max(2);
                crate::parallel::try_map_indexed(tilting_riders.len(), chunk, start)?
            } else {
                (0..tilting_riders.len())
                    .map(start)
                    .collect::<Result<Vec<_>, _>>()?
            }
        };
        let ride_starts = ride_starts.as_slice();
        // Without moving platforms, both sweeps see the same geometry. Reuse
        // the ordered character updates instead of copying all colliders and
        // building an identical second BVH. Platform scenes retain their distinct
        // predicted end frame and the same sweep ordering as before.
        let mut end_geometry = if platforms.is_empty() {
            None
        } else {
            let mut end_colliders = cache.colliders.clone();
            let mut end_aabbs = cache.enabled_aabbs.clone();
            let mut place = |handle: ColliderHandle, end: Pose| {
                end_colliders[handle].set_position(end);
                let slot = handle.into_raw_parts().0 as usize;
                if let Some(&pos) = cache.slot_to_aabb_pos.get(slot)
                    && pos != u32::MAX
                {
                    end_aabbs[pos as usize].1 = end_colliders[handle].compute_aabb();
                }
            };
            for id in platforms {
                let link = &physics.links[id];
                let end = platform_end_pose(physics, id, context.dt);
                place(link.collider, end);
            }
            // Each committed sweep replaces its prediction before later riders test
            // against it.
            for (rider, start) in tilting_riders.iter().zip(ride_starts) {
                place(rider.collider, start.position);
            }
            let end_bvh = Bvh::from_iter(BvhBuildStrategy::Binned, end_aabbs);
            Some((end_colliders, end_bvh))
        };
        // When enough active characters are present, evaluate their read-only sweeps in
        // parallel against the tick-start query BVH, then commit in canonical EntityHandle /
        // UUID order, transparently re-evaluating any character whose conservative query
        // envelope overlaps an earlier moved character so character-character blocking
        // remains 100% bit-identical to pure sequential order.
        let use_parallel = !force_sequential_character_sweeps()
            && scratch.inputs.len() >= PARALLEL_CHARACTER_THRESHOLD3D;
        let mut speculative = if use_parallel {
            let inputs_ref = scratch.inputs.as_slice();
            let sweep_ctx = CharacterSweepContext {
                physics: &*physics,
                query_bvh: &query_bvh,
                cache_bodies: &cache.bodies,
                cache_colliders: &cache.colliders,
                end_geometry: end_geometry.as_ref(),
                platforms,
                platform_generations,
                moving_platforms: &moving_platforms,
                commanded_platforms,
                tilting_riders,
                ride_starts,
                has_collision_exceptions,
                dt: context.dt,
            };
            let min_chunk = (inputs_ref.len() / crate::parallel::worker_count()).max(2);
            Some(crate::parallel::try_map_indexed(
                inputs_ref.len(),
                min_chunk,
                |idx| evaluate_character_sweep(&sweep_ctx, &inputs_ref[idx]),
            )?)
        } else {
            None
        };
        let mut moved_char_aabbs: Vec<(Aabb, Aabb)> = if use_parallel {
            Vec::with_capacity(scratch.inputs.len())
        } else {
            Vec::new()
        };
        for (idx, input) in scratch.inputs.drain(..).enumerate() {
            let outcome = if let Some(ref mut results) = speculative {
                let candidate = std::mem::replace(
                    &mut results[idx],
                    CharacterSweepOutcome {
                        motor: CharacterMotor::default(),
                        ride: None,
                        destination: Pose::IDENTITY,
                        jumped: false,
                        landed: false,
                        motion_receipt: None,
                        push_velocity: Vector::ZERO,
                        push_collisions: Vec::new(),
                        start_aabb: Aabb::new_invalid(),
                        end_aabb: Aabb::new_invalid(),
                        query_envelope: Aabb::new_invalid(),
                        moved: false,
                    },
                );
                let has_conflict = moved_char_aabbs.iter().any(|(prev_start, prev_end)| {
                    candidate.query_envelope.intersects(prev_start)
                        || candidate.query_envelope.intersects(prev_end)
                });
                if has_conflict {
                    let sweep_ctx = CharacterSweepContext {
                        physics,
                        query_bvh: &query_bvh,
                        cache_bodies: &cache.bodies,
                        cache_colliders: &cache.colliders,
                        end_geometry: end_geometry.as_ref(),
                        platforms,
                        platform_generations,
                        moving_platforms: &moving_platforms,
                        commanded_platforms,
                        tilting_riders,
                        ride_starts,
                        has_collision_exceptions,
                        dt: context.dt,
                    };
                    evaluate_character_sweep(&sweep_ctx, &input)?
                } else {
                    candidate
                }
            } else {
                let sweep_ctx = CharacterSweepContext {
                    physics,
                    query_bvh: &query_bvh,
                    cache_bodies: &cache.bodies,
                    cache_colliders: &cache.colliders,
                    end_geometry: end_geometry.as_ref(),
                    platforms,
                    platform_generations,
                    moving_platforms: &moving_platforms,
                    commanded_platforms,
                    tilting_riders,
                    ride_starts,
                    has_collision_exceptions,
                    dt: context.dt,
                };
                evaluate_character_sweep(&sweep_ctx, &input)?
            };
            let link = physics
                .links
                .get_by_handle_checked(input.handle, &input.id)
                .expect("character physics link");
            let handle = link.body;
            let collider_handle = link.collider;
            if let Some(receipt) = outcome.motion_receipt {
                motion_receipts.push(receipt);
            }
            physics.world.bodies[handle].set_next_kinematic_position(outcome.destination);
            physics.mark_body_dirty(handle);
            // Stable entity-ID order gives later characters the already-resolved poses
            // of earlier characters. Two simultaneous sweeps must not cross through
            // each other by both treating the other's old position as stationary.
            let (next_aabb, slot) =
                cache.update_collider_pose(collider_handle, outcome.destination);
            query_bvh.insert(next_aabb, slot);
            // Parallel candidates saw the predicted rider pose. Cover it as well as
            // the endpoints so replacing it invalidates every affected candidate.
            let predicted_aabb = end_geometry
                .as_ref()
                .filter(|_| {
                    use_parallel && tilting_support(tilting_riders, collider_handle).is_some()
                })
                .map(|(colliders, _)| colliders[collider_handle].compute_aabb());
            if let Some((colliders, bvh)) = &mut end_geometry {
                colliders[collider_handle].set_position(outcome.destination);
                bvh.insert(colliders[collider_handle].compute_aabb(), slot);
            }
            if use_parallel && (outcome.moved || predicted_aabb.is_some()) {
                let start = predicted_aabb.map_or(outcome.start_aabb, |predicted| {
                    outcome.start_aabb.merged(&predicted)
                });
                moved_char_aabbs.push((start, outcome.end_aabb));
            }
            if let Some(source) = input.push {
                scratch.push_receipts.push((
                    input.id.clone(),
                    character_push::solve(
                        physics,
                        source,
                        context.tick,
                        outcome.push_velocity,
                        &outcome.push_collisions,
                    )?,
                ));
            }
            scratch.updates.push(CharacterUpdate {
                handle: input.handle,
                id: input.id,
                motor: outcome.motor,
                ride: outcome.ride,
                jumped: outcome.jumped,
                landed: outcome.landed,
            });
        }
        physics.character_cache = Some(cache);
    }
    for (id, state) in scratch.push_receipts.drain(..) {
        world.insert(&id, state)?;
    }
    for update in scratch.updates.drain(..) {
        let CharacterUpdate {
            handle,
            id,
            motor,
            ride,
            jumped,
            landed,
        } = update;
        validate_motor(&motor)?;
        if let Some(ride) = ride {
            character_ride::validate(&ride)?;
            if world.get_by_handle::<CharacterRide>(handle) != Some(&ride) {
                *world.get_mut_by_handle::<CharacterRide>(handle).unwrap() = ride;
            }
        }
        let unchanged = world
            .get_by_handle::<CharacterMotor>(handle)
            .is_some_and(|existing| same_character_motor_bits(existing, &motor));
        if !unchanged {
            *world.get_mut_by_handle::<CharacterMotor>(handle).unwrap() = motor;
        }
        if jumped {
            world.emit(
                "character.jumped",
                &id,
                None,
                "Character jumped from a walkable surface",
            );
        }
        if landed {
            world.emit(
                "character.landed",
                &id,
                None,
                "Character found a walkable supporting surface",
            );
        }
    }
    Ok(motion_receipts)
}

fn character_controller_runtime_eligible(config: &CharacterController) -> bool {
    const SAFE: f64 = 9_007_199_254_740_991.0;
    let CharacterController {
        max_speed,
        jump_speed,
        gravity,
        max_fall_speed,
        max_slope_angle,
        step_height,
        ground_snap,
        skin_width,
    } = config;
    let ok = |v: f32| v.is_finite() && f64::from(v).abs() <= SAFE;
    ok(*max_speed)
        && ok(*jump_speed)
        && ok(*gravity)
        && ok(*max_fall_speed)
        && ok(*max_slope_angle)
        && ok(*step_height)
        && ok(*ground_snap)
        && ok(*skin_width)
}

fn character_motor_runtime_eligible(motor: &CharacterMotor) -> bool {
    const SAFE: f64 = 9_007_199_254_740_991.0;
    let CharacterMotor {
        desired_velocity,
        jump: _,
        vertical_velocity,
        grounded: _,
        ground_normal,
        applied_velocity,
        support: _,
        blocked_platform: _,
        pushed_by: _,
        requested_carry,
        applied_carry,
        carry_blocked: _,
    } = motor;
    let ok = |v: f32| v.is_finite() && f64::from(v).abs() <= SAFE;
    desired_velocity.iter().copied().all(ok)
        && ok(*vertical_velocity)
        && ground_normal.iter().copied().all(ok)
        && applied_velocity.iter().copied().all(ok)
        && requested_carry.iter().copied().all(ok)
        && applied_carry.iter().copied().all(ok)
}

pub(super) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    const _: () = assert!(MAX_CHARACTERS == 128);
    let mut controller = engine_model::parse_static_json(
        r#"{
        "requires":["engine.transform3d@1","engine.rigid_body@1","engine.collider@1","engine.character_motor@1"],
        "description":"Kinematic capsule with explicit optional gravity frame (world Y by default), swept collision, walkable slopes, fixed-obstacle autostep, gravity and ground snap. All distances use world meters.",
        "fields":{
            "max_speed":{"type":"number","minimum":0,"maximum":100,"default":12},
            "jump_speed":{"type":"number","minimum":0,"maximum":100,"default":7},
            "gravity":{"type":"number","minimum":0.01,"maximum":100,"default":20},
            "max_fall_speed":{"type":"number","minimum":0.01,"maximum":100,"default":50},
            "max_slope_angle":{"type":"number","minimum":0,"maximum":1.5,"default":0},
            "step_height":{"type":"number","minimum":0,"maximum":2,"default":0.3},
            "ground_snap":{"type":"number","minimum":0,"maximum":2,"default":0.15},
            "skin_width":{"type":"number","minimum":0.001,"maximum":0.2,"default":0.02}
        }, "scene_limit":128
    }"#,
    );
    controller["fields"]["max_slope_angle"]["default"] = std::f32::consts::FRAC_PI_4.into();
    builder.register_component::<CharacterController>(
        CHARACTER_CONTROLLER,
        controller,
        validate_controller,
    )?;
    builder.enable_runtime_component_validation::<CharacterController>(
        CHARACTER_CONTROLLER,
        character_controller_runtime_eligible,
    )?;
    builder.enable_runtime_component_hash::<CharacterController>(CHARACTER_CONTROLLER)?;
    builder.register_component::<CharacterMotor>(
        CHARACTER_MOTOR,
        engine_model::parse_static_json(
            r#"{
        "requires":["engine.character_controller@1"],
        "entity_references":["/support","/blocked_platform","/pushed_by"],
        "description":"Games write desired_velocity [frame X,Z; world X,Z without CharacterFrame] and jump before physics.step. Jump is consumed once; button-edge policy belongs to the game. With CharacterMotion present desired_velocity must be zero. Remaining fields are checkpointed physics output. Grounded means walkable support, not a steep wall.",
        "fields":{
            "desired_velocity":{"type":"number_array","length":2,"minimum":-1000,"maximum":1000,"default":[0,0]},
            "jump":{"type":"boolean","default":false},
            "vertical_velocity":{"type":"number","minimum":-1000,"maximum":1000,"default":0},
            "grounded":{"type":"boolean","default":false},
            "ground_normal":{"type":"number_array","length":3,"minimum":-1,"maximum":1,"default":[0,0,0]},
            "support":"completed supporting collider entity or null",
            "blocked_platform":"obstructed carrier ignored until separation or null",
            "pushed_by":"earliest commanded platform crossing this tick or null",
            "requested_carry":"float3; sampled platform translation this tick",
            "applied_carry":"float3; physically swept carry",
            "carry_blocked":"boolean",
            "applied_velocity":{"type":"number_array","length":3,"minimum":-1000,"maximum":1000,"default":[0,0,0]}
        }
    }"#,
        ),
        validate_motor,
    )?;
    builder.enable_runtime_component_validation::<CharacterMotor>(
        CHARACTER_MOTOR,
        character_motor_runtime_eligible,
    )?;
    builder.enable_runtime_component_hash::<CharacterMotor>(CHARACTER_MOTOR)?;
    builder
        .model_registry_mut()
        .register_context_scene_validator("engine.physics.characters@1", |context| {
            let scene = context.scene();
            let mut errors = Vec::new();
            let mut count = 0;
            for (id, entity) in &scene.entities {
                let Some(config_value) = entity.components.get(CHARACTER_CONTROLLER) else {
                    continue;
                };
                let config = if let Some(live) =
                    context.runtime_component::<CharacterController>(id, CHARACTER_CONTROLLER)
                {
                    std::borrow::Cow::Borrowed(live)
                } else {
                    let Ok(decoded) = CharacterController::deserialize(config_value) else {
                        continue;
                    };
                    std::borrow::Cow::Owned(decoded)
                };
                count += 1;
                let Some(body_value) = entity.components.get(RIGID_BODY) else {
                    continue;
                };
                let body =
                    if let Some(live) = context.runtime_component::<RigidBody>(id, RIGID_BODY) {
                        std::borrow::Cow::Borrowed(live)
                    } else {
                        let Ok(decoded) = RigidBody::deserialize(body_value) else {
                            continue;
                        };
                        std::borrow::Cow::Owned(decoded)
                    };
                let Some(collider_value) = entity.components.get(COLLIDER) else {
                    continue;
                };
                let collider =
                    if let Some(live) = context.runtime_component::<Collider>(id, COLLIDER) {
                        std::borrow::Cow::Borrowed(live)
                    } else {
                        let Ok(decoded) = Collider::deserialize(collider_value) else {
                            continue;
                        };
                        std::borrow::Cow::Owned(decoded)
                    };
                let frame = entity
                    .components
                    .get(CHARACTER_FRAME)
                    .and_then(|v| CharacterFrame::deserialize(v).ok());
                if let Some(pose) = geometry::scene_pose_context(context, id)
                    && let Err(message) =
                        validate_character(&config, &body, &collider, &pose, frame.as_ref())
                {
                    errors.push(engine_model::Diagnostic::new(
                        "physics_character",
                        format!("/entities/{id}/components/{CHARACTER_CONTROLLER}"),
                        message,
                    ));
                }
            }
            if count > MAX_CHARACTERS {
                errors.push(engine_model::Diagnostic::new(
                    "physics_character_capacity",
                    "/entities",
                    format!("At most {MAX_CHARACTERS} characters are supported"),
                ));
            }
            errors
        })?;
    Ok(())
}
