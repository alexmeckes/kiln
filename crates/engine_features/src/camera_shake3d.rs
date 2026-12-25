//! Deterministic 3D trauma-based camera shake computing presentation-time
//! translation offset and roll without mutating simulation `Transform`.
use engine_core::{Component, EngineBuilder, EngineWorld, Plugin, SystemDescriptor, TickContext};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const CAMERA_SHAKE3D: &str = "engine.camera_shake3d@1";
const MAX_DECAY: f32 = 64.0;
const MAX_SHAKE_OFFSET: f32 = 1000.0;
const MAX_SHAKE_ANGLE: f32 = 1.0;
const MIN_FREQUENCY: f32 = 0.1;
const MAX_FREQUENCY: f32 = 120.0;
const SAFE_WIRE_U64: u64 = 9_007_199_254_740_991;

fn default_decay() -> f32 {
    1.5
}
fn default_max_offset() -> [f32; 3] {
    [0.35, 0.35, 0.2]
}
fn default_max_angle() -> f32 {
    0.03
}
fn default_frequency() -> f32 {
    22.0
}
fn default_seed() -> u64 {
    1
}
fn default_active() -> bool {
    true
}
fn is_zero_vec3(v: &[f32; 3]) -> bool {
    *v == [0.0, 0.0, 0.0]
}
fn is_zero_f32(v: &f32) -> bool {
    *v == 0.0
}

/// Deterministic trauma-based 3D camera shake component.
///
/// Can attach to any 3D camera entity (including `engine.follow_camera@1` entities).
/// Each gameplay tick decays `trauma` by `decay * dt` and updates deterministic
/// presentation-time `last_offset` and `last_roll` scaled by quadratic trauma
/// (`trauma * trauma`) via `libm` harmonics, leaving `Transform` untouched.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct CameraShake3d {
    pub trauma: f32,
    #[serde(default = "default_decay")]
    pub decay: f32,
    #[serde(default = "default_max_offset")]
    pub max_offset: [f32; 3],
    #[serde(default = "default_max_angle")]
    pub max_angle: f32,
    #[serde(default = "default_frequency")]
    pub frequency: f32,
    #[serde(default = "default_seed")]
    pub seed: u64,
    #[serde(default = "default_active")]
    pub active: bool,
    #[serde(default, skip_serializing_if = "is_zero_vec3")]
    pub last_offset: [f32; 3],
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub last_roll: f32,
}

impl Default for CameraShake3d {
    fn default() -> Self {
        Self {
            trauma: 0.0,
            decay: default_decay(),
            max_offset: default_max_offset(),
            max_angle: default_max_angle(),
            frequency: default_frequency(),
            seed: default_seed(),
            active: default_active(),
            last_offset: [0.0, 0.0, 0.0],
            last_roll: 0.0,
        }
    }
}

impl CameraShake3d {
    /// Add trauma in `[0, 1]`, clamping the resulting trauma to `0..=1`.
    /// Non-finite or non-positive amounts are ignored.
    pub fn add_trauma(&mut self, amount: f32) {
        if amount.is_finite() && amount > 0.0 {
            self.trauma = normalize_zero((self.trauma + amount).clamp(0.0, 1.0));
        }
    }

    /// Compute the deterministic `(offset_xyz, roll_rad)` presentation sample for
    /// `(tick, dt)` using quadratic trauma (`trauma * trauma`) and `libm` harmonics.
    pub fn compute_sample(&self, tick: u64, dt: f32) -> ([f32; 3], f32) {
        if !self.active || !self.trauma.is_finite() || self.trauma <= 0.0 || !dt.is_finite() {
            return ([0.0, 0.0, 0.0], 0.0);
        }
        let intensity = self.trauma * self.trauma;
        let (phase_x, phase_y, phase_z, phase_r) = seed_phases(self.seed);
        let t = (tick as f32) * dt;
        let omega = self.frequency * std::f32::consts::TAU;
        let wave_x = 0.7 * libm::sinf(t * omega + phase_x)
            + 0.3 * libm::cosf(t * omega * 1.618_034 + phase_y);
        let wave_y = 0.7 * libm::cosf(t * omega * 1.173_205 + phase_y)
            + 0.3 * libm::sinf(t * omega * 1.931_852 + phase_z);
        let wave_z = 0.7 * libm::sinf(t * omega * 1.319_508 + phase_z)
            + 0.3 * libm::cosf(t * omega * 2.114_743 + phase_x);
        let wave_r = 0.7 * libm::cosf(t * omega * 0.894_427 + phase_r)
            + 0.3 * libm::sinf(t * omega * 1.732_051 + phase_x);
        let ox = normalize_zero((wave_x * self.max_offset[0] * intensity).clamp(-4000.0, 4000.0));
        let oy = normalize_zero((wave_y * self.max_offset[1] * intensity).clamp(-4000.0, 4000.0));
        let oz = normalize_zero((wave_z * self.max_offset[2] * intensity).clamp(-4000.0, 4000.0));
        let roll = normalize_zero(
            (wave_r * self.max_angle * intensity).clamp(-MAX_SHAKE_ANGLE, MAX_SHAKE_ANGLE),
        );
        ([ox, oy, oz], roll)
    }

    /// Compute the deterministic 3D translational offset for `(tick, dt)`.
    pub fn compute_offset(&self, tick: u64, dt: f32) -> [f32; 3] {
        self.compute_sample(tick, dt).0
    }

    /// Compute the deterministic camera roll offset (radians) for `(tick, dt)`.
    pub fn compute_roll(&self, tick: u64, dt: f32) -> f32 {
        self.compute_sample(tick, dt).1
    }
}

#[inline]
fn normalize_zero(value: f32) -> f32 {
    if value == 0.0 { 0.0 } else { value }
}

fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

fn seed_phases(seed: u64) -> (f32, f32, f32, f32) {
    let a = splitmix64(seed);
    let b = splitmix64(a);
    let c = splitmix64(b);
    let d = splitmix64(c);
    let scale = std::f32::consts::TAU / ((1_u32 << 24) as f32);
    (
        ((a >> 40) as f32) * scale,
        ((b >> 40) as f32) * scale,
        ((c >> 40) as f32) * scale,
        ((d >> 40) as f32) * scale,
    )
}

pub fn validate_camera_shake3d(shake: &CameraShake3d) -> Result<(), String> {
    if !shake.trauma.is_finite() || !(0.0..=1.0).contains(&shake.trauma) {
        return Err("CameraShake3d trauma must be finite within 0..=1".into());
    }
    if !shake.decay.is_finite() || !(0.0..=MAX_DECAY).contains(&shake.decay) {
        return Err(format!(
            "CameraShake3d decay must be finite within 0..={MAX_DECAY}"
        ));
    }
    if shake
        .max_offset
        .iter()
        .any(|v| !v.is_finite() || !(0.0..=MAX_SHAKE_OFFSET).contains(v))
    {
        return Err(format!(
            "CameraShake3d max_offset must be finite within 0..={MAX_SHAKE_OFFSET}"
        ));
    }
    if !shake.max_angle.is_finite() || !(0.0..=MAX_SHAKE_ANGLE).contains(&shake.max_angle) {
        return Err(format!(
            "CameraShake3d max_angle must be finite within 0..={MAX_SHAKE_ANGLE}"
        ));
    }
    if !shake.frequency.is_finite() || !(MIN_FREQUENCY..=MAX_FREQUENCY).contains(&shake.frequency) {
        return Err(format!(
            "CameraShake3d frequency must be finite within {MIN_FREQUENCY}..={MAX_FREQUENCY}"
        ));
    }
    if shake.seed > SAFE_WIRE_U64 {
        return Err("CameraShake3d seed exceeds safe wire integer range".into());
    }
    if shake
        .last_offset
        .iter()
        .any(|v| !v.is_finite() || v.abs() > 4000.0)
    {
        return Err("CameraShake3d last_offset must be finite within -4000..=4000".into());
    }
    if !shake.last_roll.is_finite() || shake.last_roll.abs() > MAX_SHAKE_ANGLE {
        return Err(format!(
            "CameraShake3d last_roll must be finite within -{MAX_SHAKE_ANGLE}..={MAX_SHAKE_ANGLE}"
        ));
    }
    Ok(())
}

fn wire_eligible(shake: &CameraShake3d) -> bool {
    let CameraShake3d {
        trauma,
        decay,
        max_offset,
        max_angle,
        frequency,
        seed,
        active: _,
        last_offset,
        last_roll,
    } = shake;
    trauma.is_finite()
        && decay.is_finite()
        && max_offset.iter().all(|v| v.is_finite())
        && max_angle.is_finite()
        && frequency.is_finite()
        && *seed <= SAFE_WIRE_U64
        && last_offset.iter().all(|v| v.is_finite())
        && last_roll.is_finite()
}

/// Add `amount` trauma (clamped to `0..=1`) to every active `CameraShake3d`
/// entity whose `active` flag is enabled. Returns the count of updated entities.
pub fn trigger_camera_shake3d(world: &mut EngineWorld, amount: f32) -> usize {
    if !amount.is_finite() || amount <= 0.0 || !world.has_component_type::<CameraShake3d>() {
        return 0;
    }
    let targets: Vec<String> = world
        .iter::<CameraShake3d>()
        .filter(|&(id, shake)| shake.active && world.is_entity_active(id))
        .map(|(id, _)| id.to_owned())
        .collect();
    let mut updated = 0usize;
    for id in targets {
        if let Some(shake) = world.get_mut::<CameraShake3d>(&id) {
            shake.add_trauma(amount);
            updated += 1;
        }
    }
    updated
}

/// Standalone opt-in plugin installing `engine.camera_shake3d@1` and its fixed-tick
/// decay/sample system when not using the full `FeaturesPlugin` bundle.
pub struct CameraShake3dPlugin;

impl Plugin for CameraShake3dPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        let registered = builder.catalog()["components"]
            .as_object()
            .is_some_and(|c| c.contains_key(CAMERA_SHAKE3D));
        if !registered {
            register(builder)?;
        }
        if !builder.has_tick_system("features.camera_shake3d") {
            install(builder)?;
        }
        Ok(())
    }
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    engine_script::register_camera_shake_trigger(builder, trigger_camera_shake3d);
    builder.register_component::<CameraShake3d>(
        CAMERA_SHAKE3D,
        json!({
            "description": "Deterministic trauma-based 3D camera shake computing presentation-time offset and roll without mutating Transform.",
            "fields": {
                "trauma": {"type": "number", "minimum": 0, "maximum": 1, "default": 0},
                "decay": {"type": "number", "minimum": 0, "maximum": MAX_DECAY, "default": 1.5, "units": "trauma/second"},
                "max_offset": {"type": "number_array", "length": 3, "minimum": 0, "maximum": MAX_SHAKE_OFFSET, "default": [0.35, 0.35, 0.2]},
                "max_angle": {"type": "number", "minimum": 0, "maximum": MAX_SHAKE_ANGLE, "default": 0.03, "units": "radians"},
                "frequency": {"type": "number", "minimum": MIN_FREQUENCY, "maximum": MAX_FREQUENCY, "default": 22.0, "units": "Hz"},
                "seed": {"type": "integer", "minimum": 0, "default": 1},
                "active": {"type": "boolean", "default": true},
                "last_offset": {"type": "number_array", "length": 3, "minimum": -4000, "maximum": 4000, "default": [0, 0, 0]},
                "last_roll": {"type": "number", "minimum": -MAX_SHAKE_ANGLE, "maximum": MAX_SHAKE_ANGLE, "default": 0, "units": "radians"}
            }
        }),
        validate_camera_shake3d,
    )?;
    builder.enable_runtime_component_validation::<CameraShake3d>(CAMERA_SHAKE3D, wire_eligible)?;
    builder.enable_runtime_component_hash::<CameraShake3d>(CAMERA_SHAKE3D)?;
    Ok(())
}

pub(crate) fn install(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.add_parallel_write_system_when(
        SystemDescriptor::new("features.camera_shake3d")
            .reads(engine_core::system_access::ENTITIES)
            .reads(CAMERA_SHAKE3D)
            .writes(CAMERA_SHAKE3D),
        |w, _| w.has_component_type::<CameraShake3d>(),
        update_parallel,
    )?;
    Ok(())
}

pub(crate) fn update_parallel(
    world: &engine_core::ReadWorld<'_>,
    context: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    if !world.has_component_type::<CameraShake3d>() {
        return Ok(());
    }
    let mut updates = Vec::new();
    for (handle, shake) in world.iter_handles::<CameraShake3d>()? {
        if !world.is_entity_active_by_handle(handle)? {
            continue;
        }
        let (next_trauma, offset, roll) = if !shake.active {
            (shake.trauma, [0.0, 0.0, 0.0], 0.0)
        } else {
            let next_trauma = if context.dt > 0.0 && shake.trauma > 0.0 {
                normalize_zero((shake.trauma - shake.decay * context.dt).max(0.0))
            } else {
                shake.trauma
            };
            let mut next_shake = shake.clone();
            next_shake.trauma = next_trauma;
            let (offset, roll) = next_shake.compute_sample(context.tick, context.dt);
            (next_trauma, offset, roll)
        };
        if next_trauma.to_bits() != shake.trauma.to_bits()
            || offset != shake.last_offset
            || roll.to_bits() != shake.last_roll.to_bits()
        {
            let mut next_shake = shake.clone();
            next_shake.trauma = next_trauma;
            next_shake.last_offset = offset;
            next_shake.last_roll = roll;
            updates.push((handle, next_shake));
        }
    }
    if !updates.is_empty() {
        out.set_components_by_handle(updates)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FeaturesPlugin, FollowCamera, follow_camera_view};
    use engine_core::{InputState, Transform};
    use engine_model::{EntityDef, Scene};
    use std::collections::BTreeMap;

    const CAM_ID: &str = "c3000000-0000-4000-8000-000000000001";
    const TARGET_ID: &str = "c3000000-0000-4000-8000-000000000002";

    fn shake3d_scene(shake: CameraShake3d) -> Scene {
        Scene {
            schema_version: 1,
            id: "c3000000-0000-4000-9000-000000000001".into(),
            label: "CameraShake3d test".into(),
            entities: BTreeMap::from([
                (
                    CAM_ID.into(),
                    EntityDef {
                        label: "3D Camera".into(),
                        parent: None,
                        components: BTreeMap::from([
                            (
                                "engine.transform3d@1".into(),
                                serde_json::to_value(Transform {
                                    translation: [1.0, 4.0, 9.0],
                                    ..Transform::default()
                                })
                                .unwrap(),
                            ),
                            (
                                crate::camera::FOLLOW_CAMERA.into(),
                                serde_json::to_value(FollowCamera {
                                    target: TARGET_ID.into(),
                                    ..FollowCamera::default()
                                })
                                .unwrap(),
                            ),
                            (CAMERA_SHAKE3D.into(), serde_json::to_value(shake).unwrap()),
                        ]),
                    },
                ),
                (
                    TARGET_ID.into(),
                    EntityDef {
                        label: "Player".into(),
                        parent: None,
                        components: BTreeMap::from([(
                            "engine.transform3d@1".into(),
                            serde_json::to_value(Transform::default()).unwrap(),
                        )]),
                    },
                ),
            ]),
        }
    }

    #[test]
    fn wave47_camera_shake3d_validates_bounds_and_clamps_add_trauma() {
        let mut shake = CameraShake3d::default();
        assert!(validate_camera_shake3d(&shake).is_ok());
        // Zero runtime offset/roll fields are omitted on serialization.
        let serialized = serde_json::to_value(&shake).unwrap();
        assert!(serialized.get("last_offset").is_none());
        assert!(serialized.get("last_roll").is_none());

        shake.add_trauma(0.45);
        assert!((shake.trauma - 0.45).abs() < 1e-6);
        shake.add_trauma(0.8);
        assert_eq!(shake.trauma, 1.0);
        shake.add_trauma(f32::NAN);
        shake.add_trauma(-0.2);
        assert_eq!(shake.trauma, 1.0);

        for bad in [
            CameraShake3d {
                trauma: 1.1,
                ..Default::default()
            },
            CameraShake3d {
                decay: -0.1,
                ..Default::default()
            },
            CameraShake3d {
                max_offset: [1001.0, 0.5, 0.5],
                ..Default::default()
            },
            CameraShake3d {
                max_angle: 1.5,
                ..Default::default()
            },
            CameraShake3d {
                frequency: 0.05,
                ..Default::default()
            },
            CameraShake3d {
                seed: SAFE_WIRE_U64 + 1,
                ..Default::default()
            },
            CameraShake3d {
                last_roll: 2.0,
                ..Default::default()
            },
        ] {
            assert!(validate_camera_shake3d(&bad).is_err());
        }
    }

    #[test]
    fn wave47_camera_shake3d_decays_deterministically_composes_with_follow_camera_and_checkpoints()
    {
        let initial = CameraShake3d {
            trauma: 1.0,
            decay: 6.0,
            max_offset: [0.6, 0.5, 0.3],
            max_angle: 0.08,
            frequency: 22.0,
            seed: 47,
            active: true,
            ..Default::default()
        };
        let make_engine = || {
            let mut builder = EngineBuilder::new();
            builder.add_plugin(FeaturesPlugin).unwrap();
            builder.build(shake3d_scene(initial.clone()), 47).unwrap()
        };
        let mut a = make_engine();
        let mut b = make_engine();

        let mut mid_cp = None;
        let mut saw_nonzero_offset = false;
        let mut saw_nonzero_roll = false;
        let mut saw_view_shifted = false;
        for tick in 0..20 {
            a.step(InputState::default()).unwrap();
            b.step(InputState::default()).unwrap();
            assert_eq!(a.state_hash().unwrap(), b.state_hash().unwrap());
            assert_eq!(a.state_hash().unwrap(), a.snapshot().unwrap().state_hash);
            let shake = a.world().get::<CameraShake3d>(CAM_ID).unwrap();
            if shake.last_offset != [0.0, 0.0, 0.0] {
                saw_nonzero_offset = true;
                let view = follow_camera_view(a.world()).unwrap().unwrap();
                let state = a
                    .world()
                    .get::<crate::camera::FollowCameraState>(CAM_ID)
                    .unwrap();
                if view.target != state.target_position {
                    saw_view_shifted = true;
                }
            }
            if shake.last_roll != 0.0 {
                saw_nonzero_roll = true;
            }
            assert_eq!(
                a.world().get::<Transform>(CAM_ID).unwrap().translation,
                [1.0, 4.0, 9.0]
            );
            if tick == 4 {
                mid_cp = Some(a.checkpoint().unwrap());
            }
        }
        assert!(saw_nonzero_offset, "expected nonzero 3D shake offset");
        assert!(saw_nonzero_roll, "expected nonzero 3D shake roll");
        assert!(
            saw_view_shifted,
            "expected follow_camera_view target to include 3D shake offset"
        );

        // Trauma decays cleanly to zero with zero residual offset/roll.
        let final_shake = a.world().get::<CameraShake3d>(CAM_ID).unwrap();
        assert_eq!(final_shake.trauma, 0.0);
        assert_eq!(final_shake.last_offset, [0.0, 0.0, 0.0]);
        assert_eq!(final_shake.last_roll, 0.0);

        // Mid-run checkpoint save/restore parity across remaining ticks.
        let mut restored = make_engine();
        restored.restore(mid_cp.unwrap()).unwrap();
        for _ in 5..20 {
            restored.step(InputState::default()).unwrap();
        }
        assert_eq!(restored.state_hash().unwrap(), a.state_hash().unwrap());
        assert_eq!(restored.checkpoint().unwrap(), a.checkpoint().unwrap());

        // trigger_camera_shake3d updates active cameras and skips inactive ones.
        let mut triggered = a
            .edited_candidate(|world| {
                assert_eq!(trigger_camera_shake3d(world, 0.7), 1);
                assert!((world.get::<CameraShake3d>(CAM_ID).unwrap().trauma - 0.7).abs() < 1e-6);
                world.get_mut::<CameraShake3d>(CAM_ID).unwrap().active = false;
                assert_eq!(trigger_camera_shake3d(world, 0.2), 0);
                Ok(())
            })
            .unwrap();
        triggered.step(InputState::default()).unwrap();
        let after_inactive = triggered.world().get::<CameraShake3d>(CAM_ID).unwrap();
        assert_eq!(after_inactive.last_offset, [0.0, 0.0, 0.0]);
        assert_eq!(after_inactive.last_roll, 0.0);
    }

    #[test]
    fn wave47_camera_shake3d_standalone_plugin_works() {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(CameraShake3dPlugin).unwrap();
        let scene = Scene {
            schema_version: 1,
            id: "c3000000-0000-4000-9000-000000000002".into(),
            label: "Standalone CameraShake3dPlugin".into(),
            entities: BTreeMap::from([(
                CAM_ID.into(),
                EntityDef {
                    label: "StandaloneCam".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            serde_json::to_value(Transform::default()).unwrap(),
                        ),
                        (
                            CAMERA_SHAKE3D.into(),
                            serde_json::to_value(CameraShake3d {
                                trauma: 0.8,
                                ..Default::default()
                            })
                            .unwrap(),
                        ),
                    ]),
                },
            )]),
        };
        let mut engine = builder.build(scene, 7).unwrap();
        engine.step(InputState::default()).unwrap();
        let shake = engine.world().get::<CameraShake3d>(CAM_ID).unwrap();
        assert!(shake.trauma < 0.8);
        assert_ne!(shake.last_offset, [0.0, 0.0, 0.0]);
    }
}
