//! Authoring component/resource types, constants, and fast validation helpers for 3D physics.
use engine_core::Component;
use serde::{Deserialize, Serialize};

pub const RIGID_BODY: &str = "engine.rigid_body@1";
pub const COLLIDER: &str = "engine.collider@1";
pub const PHYSICS_STATE: &str = "engine.physics.state@1";
pub const PHYSICS_SETTINGS: &str = "engine.physics.settings@1";
pub(crate) const MAX_BODIES: usize = 2048;
pub(crate) const BACKEND: &str =
    "rapier3d-0.36.0-f32-enhanced-determinism-postcard14-heightfields-lifecycle-activation";

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RigidBody {
    pub kind: String,
    pub mass: f32,
    pub restitution: f32,
    pub friction: f32,
    pub velocity: [f32; 3],
    pub gravity_scale: f32,
}

impl Default for RigidBody {
    fn default() -> Self {
        Self {
            kind: "dynamic".into(),
            mass: 1.,
            restitution: 0.2,
            friction: 0.6,
            velocity: [0.; 3],
            gravity_scale: 1.,
        }
    }
}

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Collider {
    pub shape: String,
    pub sensor: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PhysicsSettings {
    pub gravity: [f32; 3],
}

impl Default for PhysicsSettings {
    fn default() -> Self {
        Self {
            gravity: [0., -9.81, 0.],
        }
    }
}

#[derive(Debug, Serialize)]
pub struct RayHit {
    pub entity_id: String,
    pub distance: f32,
    pub point: [f32; 3],
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShapeKind {
    Box,
    Sphere,
    Capsule,
    TriMesh,
    Heightfield,
    ConvexHull,
    Compound,
}

impl ShapeKind {
    #[inline]
    pub(crate) fn from_str(shape: &str) -> Option<Self> {
        match shape {
            "box" => Some(Self::Box),
            "sphere" => Some(Self::Sphere),
            "capsule" => Some(Self::Capsule),
            "trimesh" => Some(Self::TriMesh),
            "heightfield" => Some(Self::Heightfield),
            "convex_hull" => Some(Self::ConvexHull),
            "compound" => Some(Self::Compound),
            _ => None,
        }
    }
}

#[inline]
pub(crate) fn finite_range(value: f32, min: f32, max: f32) -> bool {
    value.is_finite() && value >= min && value <= max
}

#[inline]
pub(crate) fn validate_body(value: &RigidBody) -> Result<(), String> {
    if !matches!(value.kind.as_str(), "dynamic" | "fixed" | "kinematic")
        || !finite_range(value.mass, 0.001, 100_000.)
        || !finite_range(value.restitution, 0., 1.)
        || !finite_range(value.friction, 0., 10.)
        || !finite_range(value.gravity_scale, -10., 10.)
        || !finite_range(value.velocity[0], -1000., 1000.)
        || !finite_range(value.velocity[1], -1000., 1000.)
        || !finite_range(value.velocity[2], -1000., 1000.)
    {
        return Err("Rigid body requires a valid kind, positive bounded mass, finite velocity, and bounded material/gravity parameters".into());
    }
    Ok(())
}

#[inline]
pub(crate) fn validate_collider(value: &Collider) -> Result<(), String> {
    if ShapeKind::from_str(&value.shape).is_some() {
        Ok(())
    } else {
        Err("Collider shape must be box, sphere, capsule, trimesh, heightfield, convex_hull, or compound".into())
    }
}

pub(crate) fn validate_settings(value: &PhysicsSettings) -> Result<(), String> {
    if value.gravity.iter().all(|v| finite_range(*v, -100., 100.)) {
        Ok(())
    } else {
        Err("Gravity must be finite within +/-100".into())
    }
}

pub(crate) fn rigid_body_runtime_eligible(body: &RigidBody) -> bool {
    const SAFE: f64 = 9_007_199_254_740_991.0;
    let RigidBody {
        kind: _,
        mass,
        restitution,
        friction,
        velocity,
        gravity_scale,
    } = body;
    let ok = |v: f32| v.is_finite() && f64::from(v).abs() <= SAFE;
    ok(*mass)
        && ok(*restitution)
        && ok(*friction)
        && ok(*gravity_scale)
        && velocity.iter().copied().all(ok)
}

pub(crate) fn collider_runtime_eligible(collider: &Collider) -> bool {
    let Collider {
        shape: _,
        sensor: _,
    } = collider;
    true
}

struct JsonByteLimitWriter {
    written: usize,
    limit: usize,
    exceeded: bool,
}

impl std::io::Write for JsonByteLimitWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.written = self.written.saturating_add(buf.len());
        if self.written > self.limit {
            self.exceeded = true;
            return Err(std::io::Error::other("json byte limit exceeded"));
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(crate) fn json_exceeds_limit<T: Serialize>(value: &T, limit: usize) -> Result<bool, String> {
    let mut writer = JsonByteLimitWriter {
        written: 0,
        limit,
        exceeded: false,
    };
    match serde_json::to_writer(&mut writer, value) {
        Ok(()) => Ok(false),
        Err(_) if writer.exceeded => Ok(true),
        Err(err) => Err(err.to_string()),
    }
}
