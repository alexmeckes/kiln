//! Opt-in deck-relative state for characters on moving platforms: saved local pose,
//! carried heading and the momentum kept after losing support.
use super::*;
use engine_core::deferred_commands::EntityLifetime;
use glam::Vec2;

pub const CHARACTER_RIDE: &str = "engine.character_ride@1";
pub(crate) const MAX_VELOCITY: f32 = 100.;
const MAX_LOCAL: f32 = 400_000.;
/// Half-angle roundoff can end an exact half turn just past pi.
const MAX_YAW: f32 = std::f32::consts::PI + 1e-5;

/// Pose relative to the platform a character stands on, or last stood on while it is
/// airborne. Physics output at the completed tick.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RideAttachment {
    pub platform: EntityLifetime,
    /// Platform-local meters (platform scale is not applied) of the foot: the center
    /// of the capsule's lower cap. An upright capsule pivots about this point as the
    /// deck tilts, so it is the one point that stays fixed on the deck.
    pub foot: [f32; 3],
    /// Character heading minus platform heading, radians in -pi..=pi. Heading is the
    /// rotation's twist about world Y.
    pub yaw: f32,
}

#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CharacterRide {
    /// Turn the character's transform with its platform. Disable it when the game
    /// writes an absolute heading, and add `carry_yaw` to that heading instead.
    pub turn: bool,
    /// Keep the platform's velocity at the feet after jumping or losing support.
    pub inherit_velocity: bool,
    /// Platform turn about world Y during the last tick it supported the character.
    /// Zero without platform support.
    pub carry_yaw: f32,
    /// World velocity at the feet of a supporting platform or character. While
    /// airborne, the retained momentum: X/Z move the character, Y was already handed
    /// to the motor. Games may change it before `physics.step`, for example for drag.
    pub velocity: [f32; 3],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attachment: Option<RideAttachment>,
}
impl Default for CharacterRide {
    fn default() -> Self {
        Self {
            turn: true,
            inherit_velocity: true,
            carry_yaw: 0.,
            velocity: [0.; 3],
            attachment: None,
        }
    }
}

/// Twist of a rotation about world Y. None when it is turned upside down.
fn heading(rotation: Rotation) -> Option<Vec2> {
    let twist = Vec2::new(rotation.w, rotation.y);
    (twist.length_squared() > 1e-6).then(|| twist.normalize())
}
/// Shortest heading change. Depends only on the endpoints, so repeated pitching and
/// rolling never accumulate a turn.
pub(crate) fn turn_between(from: Rotation, to: Rotation) -> f32 {
    let (Some(from), Some(to)) = (heading(from), heading(to)) else {
        return 0.;
    };
    let mut half = Vec2::new(to.dot(from), to.y * from.x - to.x * from.y);
    if half.x < 0. {
        half = -half;
    }
    2. * half.to_angle()
}
/// Capsule center to foot, for a world-Y upright capsule of this diameter and height.
pub(crate) fn foot_offset(scale: [f32; 3]) -> Vector {
    Vector::new(0., -(scale[1] - scale[0]).max(0.) * 0.5, 0.)
}

/// Public array form of [`foot_offset`] for platform-relative compact state sync.
pub fn character_foot_offset(scale: [f32; 3]) -> [f32; 3] {
    foot_offset(scale).to_array()
}
/// Remove the part of retained X/Z velocity that runs into a surface moving at
/// `surface`, along its full unit normal: co-moving bodies cost nothing and a shallow
/// ceiling only a proportional share.
pub(crate) fn clip(velocity: &mut [f32; 3], normal: Vector, surface: Vector) {
    let into = (velocity[0] - surface.x) * normal.x + (velocity[2] - surface.z) * normal.z;
    if into < 0. {
        for (axis, v) in [(0, normal.x), (2, normal.z)] {
            velocity[axis] = (velocity[axis] - v * into).clamp(-MAX_VELOCITY, MAX_VELOCITY);
        }
    }
}
pub(crate) fn attach(
    platform: EntityLifetime,
    platform_pose: &Pose,
    character: &Pose,
    foot: Vector,
) -> RideAttachment {
    RideAttachment {
        platform,
        foot: platform_pose
            .inverse_transform_point(character.translation + foot)
            .to_array(),
        yaw: turn_between(platform_pose.rotation, character.rotation),
    }
}

pub(crate) fn validate(ride: &CharacterRide) -> Result<(), String> {
    let turn = |yaw: f32| finite_range(yaw, -MAX_YAW, MAX_YAW);
    if !turn(ride.carry_yaw)
        || ride
            .velocity
            .iter()
            .any(|v| !finite_range(*v, -MAX_VELOCITY, MAX_VELOCITY))
        || ride.attachment.as_ref().is_some_and(|a| {
            !turn(a.yaw)
                || !crate::navigation::canonical_id(&a.platform.entity_id)
                || a.foot
                    .iter()
                    .any(|v| !finite_range(*v, -MAX_LOCAL, MAX_LOCAL))
        })
    {
        return Err("Character ride requires finite bounded yaw, velocity within +/-100 m/s and a valid attachment".into());
    }
    Ok(())
}
fn conflict(turns: bool, displaced: bool, framed: bool) -> Result<(), String> {
    if framed {
        return Err("Character ride is world-Y only and conflicts with a gravity frame".into());
    }
    if turns && displaced {
        return Err("Character motion owns heading: set ride turn:false and add carry_yaw to the requested delta_yaw".into());
    }
    Ok(())
}
pub(super) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<CharacterRide>() {
        return Ok(());
    }
    for (view, ride) in world.iter_views_with::<CharacterRide>() {
        validate(ride)?;
        if view.get::<CharacterController>().is_none() {
            return Err("Character ride requires controller".into());
        }
        conflict(
            ride.turn,
            view.get::<CharacterMotion>().is_some(),
            view.get::<CharacterFrame>().is_some(),
        )?;
    }
    Ok(())
}
pub(super) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<CharacterRide>(
        CHARACTER_RIDE,
        json!({
            "requires":[CHARACTER_CONTROLLER],
            "entity_references":["/attachment/platform/entity_id"],
            "retain_entity_references_on_delete":true,
            "description":"Opt-in deck-relative riding on character platforms: turns with the platform and keeps its velocity after a jump or lost support. Remaining fields are checkpointed physics output. World-Y characters only; no CharacterFrame. With CharacterMotion set turn:false.",
            "fields":{
                "turn":"boolean, default true; false publishes carry_yaw without applying it",
                "inherit_velocity":"boolean, default true",
                "carry_yaw":"radians the supporting platform turned about world Y this tick",
                "velocity":"float3 world m/s of the supporting platform (or character) at the feet, zero on other ground, retained while airborne; games may edit it before physics.step",
                "attachment":"null or platform lifetime, platform-local foot (lower cap center, meters) and heading relative to the platform"
            }
        }),
        validate,
    )?;
    builder
        .model_registry_mut()
        .register_scene_validator(CHARACTER_RIDE, |scene| {
            let mut errors = Vec::new();
            for (id, entity) in &scene.entities {
                let Some(ride) = entity
                    .components
                    .get(CHARACTER_RIDE)
                    .and_then(|v| CharacterRide::deserialize(v).ok())
                else {
                    continue;
                };
                if let Err(message) = conflict(
                    ride.turn,
                    entity.components.contains_key(CHARACTER_MOTION),
                    entity.components.contains_key(CHARACTER_FRAME),
                ) {
                    errors.push(engine_model::Diagnostic::new(
                        "character_ride_authority",
                        format!("/entities/{id}/components/{CHARACTER_RIDE}"),
                        message,
                    ));
                }
            }
            errors
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{Quat, Vec3};

    #[test]
    fn clipping_removes_only_the_speed_into_a_surface() {
        let clipped = |normal: [f32; 3], surface: f32| {
            let mut velocity = [6., 0., 1.];
            let normal = Vector::from_array(normal).normalize();
            clip(&mut velocity, normal, Vector::new(surface, 0., 0.));
            velocity
        };
        assert_eq!(clipped([-1., 0., 0.], 0.), [0., 0., 1.]);
        assert_eq!(clipped([-1., 0., 0.], 2.), [2., 0., 1.]);
        assert_eq!(clipped([-1., 0., 0.], 6.), [6., 0., 1.]);
        // A ceiling sloping down ten degrees ahead.
        let grazed = clipped([-0.17, -0.98, 0.], 0.);
        assert!(grazed[0] > 5.8 && grazed[0] < 6., "{grazed:?}");
    }

    #[test]
    fn heading_change_is_exactly_zero_at_rest_and_ignores_tilt() {
        let rotation = |q: Quat| -> Rotation { Rotation::from_xyzw(q.x, q.y, q.z, q.w) };
        let bow = |yaw: f32, pitch: f32, roll: f32| {
            rotation(
                Quat::from_rotation_y(yaw)
                    * Quat::from_rotation_z(pitch)
                    * Quat::from_rotation_x(roll),
            )
        };
        let tilted = bow(2., 0.2, 0.1);
        assert_eq!(turn_between(tilted, tilted), 0.);
        assert!(turn_between(bow(1., 0., 0.), bow(1., 0.3, 0.)).abs() < 1e-6);
        // The short way across the +/-pi seam.
        let across = turn_between(bow(3.1, 0., 0.), bow(-3.1, 0., 0.));
        assert!((across - (std::f32::consts::TAU - 6.2)).abs() < 1e-5);
        // An overturned deck has no heading and never turns its rider.
        let overturned = rotation(Quat::from_axis_angle(Vec3::X, std::f32::consts::PI));
        assert_eq!(turn_between(overturned, tilted), 0.);
    }
}
