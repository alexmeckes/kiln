//! Deterministic 2D trauma-based camera shake writing presentation-time
//! `Camera2d.offset` without mutating simulation `Transform`.
use engine_core::{Camera2d, Component, EngineBuilder, EngineWorld, SystemDescriptor, TickContext};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const CAMERA_SHAKE2D: &str = "engine.camera_shake2d@1";
const MAX_DECAY: f32 = 64.0;
const MAX_SHAKE_OFFSET: f32 = 1000.0;
const MIN_FREQUENCY: f32 = 0.1;
const MAX_FREQUENCY: f32 = 120.0;
const SAFE_WIRE_U64: u64 = 9_007_199_254_740_991;

fn default_decay() -> f32 {
    1.5
}
fn default_max_offset() -> [f32; 2] {
    [0.5, 0.5]
}
fn default_frequency() -> f32 {
    24.0
}
fn default_seed() -> u64 {
    1
}
fn default_active() -> bool {
    true
}

/// Deterministic trauma-based 2D camera shake component.
///
/// Requires `engine.camera2d@1` on the same entity. Each gameplay tick decays
/// `trauma` by `decay * dt` and writes a smooth seeded offset scaled by
/// `trauma * trauma` into `Camera2d.offset`, leaving `Transform` untouched.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct CameraShake2d {
    pub trauma: f32,
    #[serde(default = "default_decay")]
    pub decay: f32,
    #[serde(default = "default_max_offset")]
    pub max_offset: [f32; 2],
    #[serde(default = "default_frequency")]
    pub frequency: f32,
    #[serde(default = "default_seed")]
    pub seed: u64,
    #[serde(default = "default_active")]
    pub active: bool,
}

impl Default for CameraShake2d {
    fn default() -> Self {
        Self {
            trauma: 0.0,
            decay: default_decay(),
            max_offset: default_max_offset(),
            frequency: default_frequency(),
            seed: default_seed(),
            active: default_active(),
        }
    }
}

impl CameraShake2d {
    /// Add trauma in `[0, 1]`, clamping the resulting trauma to `0..=1`.
    /// Non-finite or non-positive amounts are ignored.
    pub fn add_trauma(&mut self, amount: f32) {
        if amount.is_finite() && amount > 0.0 {
            self.trauma = (self.trauma + amount).clamp(0.0, 1.0);
        }
    }

    /// Compute the deterministic presentation offset for `(tick, dt)` using
    /// quadratic trauma (`trauma * trauma`) and cross-platform `libm` harmonics.
    pub fn compute_offset(&self, tick: u64, dt: f32) -> [f32; 2] {
        if !self.active || !self.trauma.is_finite() || self.trauma <= 0.0 || !dt.is_finite() {
            return [0.0, 0.0];
        }
        let intensity = self.trauma * self.trauma;
        let (phase_x, phase_y) = seed_phases(self.seed);
        let t = (tick as f32) * dt;
        let omega = self.frequency * std::f32::consts::TAU;
        let wave_x = 0.7 * libm::sinf(t * omega + phase_x)
            + 0.3 * libm::cosf(t * omega * 1.618_034 + phase_y);
        let wave_y = 0.7 * libm::cosf(t * omega * 1.173_205 + phase_y)
            + 0.3 * libm::sinf(t * omega * 1.931_852 + phase_x);
        let ox = normalize_zero((wave_x * self.max_offset[0] * intensity).clamp(-4000.0, 4000.0));
        let oy = normalize_zero((wave_y * self.max_offset[1] * intensity).clamp(-4000.0, 4000.0));
        [ox, oy]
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

fn seed_phases(seed: u64) -> (f32, f32) {
    let a = splitmix64(seed);
    let b = splitmix64(a);
    let unit_a = ((a >> 40) as f32) / ((1_u32 << 24) as f32);
    let unit_b = ((b >> 40) as f32) / ((1_u32 << 24) as f32);
    (
        unit_a * std::f32::consts::TAU,
        unit_b * std::f32::consts::TAU,
    )
}

pub fn validate_camera_shake2d(shake: &CameraShake2d) -> Result<(), String> {
    if !shake.trauma.is_finite() || !(0.0..=1.0).contains(&shake.trauma) {
        return Err("CameraShake2d trauma must be finite within 0..=1".into());
    }
    if !shake.decay.is_finite() || !(0.0..=MAX_DECAY).contains(&shake.decay) {
        return Err(format!(
            "CameraShake2d decay must be finite within 0..={MAX_DECAY}"
        ));
    }
    if shake
        .max_offset
        .iter()
        .any(|v| !v.is_finite() || !(0.0..=MAX_SHAKE_OFFSET).contains(v))
    {
        return Err(format!(
            "CameraShake2d max_offset must be finite within 0..={MAX_SHAKE_OFFSET}"
        ));
    }
    if !shake.frequency.is_finite() || !(MIN_FREQUENCY..=MAX_FREQUENCY).contains(&shake.frequency) {
        return Err(format!(
            "CameraShake2d frequency must be finite within {MIN_FREQUENCY}..={MAX_FREQUENCY}"
        ));
    }
    if shake.seed > SAFE_WIRE_U64 {
        return Err("CameraShake2d seed exceeds safe wire integer range".into());
    }
    Ok(())
}

fn wire_eligible(shake: &CameraShake2d) -> bool {
    let CameraShake2d {
        trauma,
        decay,
        max_offset,
        frequency,
        seed,
        active: _,
    } = shake;
    trauma.is_finite()
        && decay.is_finite()
        && max_offset.iter().all(|v| v.is_finite())
        && frequency.is_finite()
        && *seed <= SAFE_WIRE_U64
}

/// Add `amount` trauma (clamped to `0..=1`) to every active `CameraShake2d`
/// entity whose `active` flag is enabled. Returns the count of updated entities.
pub fn trigger_camera_shake2d(world: &mut EngineWorld, amount: f32) -> usize {
    if !amount.is_finite() || amount <= 0.0 || !world.has_component_type::<CameraShake2d>() {
        return 0;
    }
    let targets: Vec<String> = world
        .iter::<CameraShake2d>()
        .filter(|&(id, shake)| shake.active && world.is_entity_active(id))
        .map(|(id, _)| id.to_owned())
        .collect();
    let mut updated = 0usize;
    for id in targets {
        if let Some(shake) = world.get_mut::<CameraShake2d>(&id) {
            shake.add_trauma(amount);
            updated += 1;
        }
    }
    updated
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    engine_script::register_camera_shake_trigger(builder, trigger_camera_shake2d);
    builder.register_component::<CameraShake2d>(
        CAMERA_SHAKE2D,
        json!({
            "requires": ["engine.camera2d@1"],
            "description": "Deterministic trauma-based 2D camera shake writing Camera2d.offset without mutating Transform.",
            "fields": {
                "trauma": {"type": "number", "minimum": 0, "maximum": 1, "default": 0},
                "decay": {"type": "number", "minimum": 0, "maximum": MAX_DECAY, "default": 1.5, "units": "trauma/second"},
                "max_offset": {"type": "number_array", "length": 2, "minimum": 0, "maximum": MAX_SHAKE_OFFSET, "default": [0.5, 0.5]},
                "frequency": {"type": "number", "minimum": MIN_FREQUENCY, "maximum": MAX_FREQUENCY, "default": 24.0, "units": "Hz"},
                "seed": {"type": "integer", "minimum": 0, "default": 1},
                "active": {"type": "boolean", "default": true}
            }
        }),
        validate_camera_shake2d,
    )?;
    builder.enable_runtime_component_validation::<CameraShake2d>(CAMERA_SHAKE2D, wire_eligible)?;
    builder.enable_runtime_component_hash::<CameraShake2d>(CAMERA_SHAKE2D)?;
    Ok(())
}

pub(crate) fn install(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.add_parallel_write_system_when(
        SystemDescriptor::new("features.camera_shake2d")
            .reads(engine_core::system_access::ENTITIES)
            .reads(CAMERA_SHAKE2D)
            .reads("engine.camera2d@1")
            .writes(CAMERA_SHAKE2D)
            .writes("engine.camera2d@1"),
        |w, _| w.has_component_type::<CameraShake2d>(),
        update_parallel,
    )?;
    Ok(())
}

pub(crate) fn update_parallel(
    world: &engine_core::ReadWorld<'_>,
    context: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    if !world.has_component_type::<CameraShake2d>() {
        return Ok(());
    }
    let mut shake_updates = Vec::new();
    let mut camera_updates = Vec::new();
    for (handle, shake) in world.iter_handles::<CameraShake2d>()? {
        if !world.is_entity_active_by_handle(handle)? {
            continue;
        }
        let Some(camera) = world.get_by_handle::<Camera2d>(handle)? else {
            continue;
        };
        if !shake.active {
            if camera.offset != [0.0, 0.0] {
                let mut next_camera = camera.clone();
                next_camera.offset = [0.0, 0.0];
                camera_updates.push((handle, next_camera));
            }
            continue;
        }
        let next_trauma = if context.dt > 0.0 && shake.trauma > 0.0 {
            normalize_zero((shake.trauma - shake.decay * context.dt).max(0.0))
        } else {
            shake.trauma
        };
        let mut next_shake = shake.clone();
        next_shake.trauma = next_trauma;
        let offset = next_shake.compute_offset(context.tick, context.dt);
        if next_trauma != shake.trauma {
            shake_updates.push((handle, next_shake));
        }
        if camera.offset != offset {
            let mut next_camera = camera.clone();
            next_camera.offset = offset;
            camera_updates.push((handle, next_camera));
        }
    }
    if !shake_updates.is_empty() {
        out.set_components_by_handle(shake_updates)?;
    }
    if !camera_updates.is_empty() {
        out.set_components_by_handle(camera_updates)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FeaturesPlugin;
    use engine_core::{InputState, Transform};
    use engine_model::{EntityDef, Scene};
    use std::collections::BTreeMap;

    const CAM_ID: &str = "c2000000-0000-4000-8000-000000000001";

    fn shake_scene(shake: CameraShake2d) -> Scene {
        Scene {
            schema_version: 1,
            id: "c2000000-0000-4000-9000-000000000001".into(),
            label: "CameraShake2d test".into(),
            entities: BTreeMap::from([(
                CAM_ID.into(),
                EntityDef {
                    label: "2D Camera".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            serde_json::to_value(Transform {
                                translation: [3.0, -4.0, 10.0],
                                ..Transform::default()
                            })
                            .unwrap(),
                        ),
                        ("engine.camera2d@1".into(), json!({"height": 10.0})),
                        (CAMERA_SHAKE2D.into(), serde_json::to_value(shake).unwrap()),
                    ]),
                },
            )]),
        }
    }

    #[test]
    fn validates_bounds_and_clamps_add_trauma() {
        let mut shake = CameraShake2d::default();
        assert!(validate_camera_shake2d(&shake).is_ok());
        shake.add_trauma(0.4);
        assert!((shake.trauma - 0.4).abs() < 1e-6);
        shake.add_trauma(0.9);
        assert_eq!(shake.trauma, 1.0);
        shake.add_trauma(f32::NAN);
        shake.add_trauma(-0.5);
        assert_eq!(shake.trauma, 1.0);

        for bad in [
            CameraShake2d {
                trauma: 1.1,
                ..Default::default()
            },
            CameraShake2d {
                decay: -0.1,
                ..Default::default()
            },
            CameraShake2d {
                max_offset: [1001.0, 0.5],
                ..Default::default()
            },
            CameraShake2d {
                frequency: 0.05,
                ..Default::default()
            },
            CameraShake2d {
                seed: SAFE_WIRE_U64 + 1,
                ..Default::default()
            },
        ] {
            assert!(validate_camera_shake2d(&bad).is_err());
        }
    }

    #[test]
    fn decays_deterministically_resets_to_zero_leaves_transform_untouched_and_matches_hash() {
        let initial = CameraShake2d {
            trauma: 1.0,
            decay: 6.0,
            max_offset: [2.0, 1.5],
            frequency: 24.0,
            seed: 42,
            active: true,
        };
        let make_engine = || {
            let mut builder = EngineBuilder::new();
            builder.add_plugin(FeaturesPlugin).unwrap();
            builder.build(shake_scene(initial.clone()), 7).unwrap()
        };
        let mut a = make_engine();
        let mut b = make_engine();

        let mut saw_nonzero_offset = false;
        for _ in 0..20 {
            a.step(InputState::default()).unwrap();
            b.step(InputState::default()).unwrap();
            assert_eq!(a.state_hash().unwrap(), b.state_hash().unwrap());
            assert_eq!(a.state_hash().unwrap(), a.snapshot().unwrap().state_hash);
            let cam = a.world().get::<Camera2d>(CAM_ID).unwrap();
            if cam.offset != [0.0, 0.0] {
                saw_nonzero_offset = true;
            }
            assert_eq!(
                a.world().get::<Transform>(CAM_ID).unwrap().translation,
                [3.0, -4.0, 10.0]
            );
        }
        assert!(
            saw_nonzero_offset,
            "expected nonzero Camera2d.offset while shaking"
        );

        // After 20 ticks at 60 Hz with decay = 6.0/s (2.0 total decay > 1.0), trauma is 0.
        assert_eq!(a.world().get::<CameraShake2d>(CAM_ID).unwrap().trauma, 0.0);
        assert_eq!(
            a.world().get::<Camera2d>(CAM_ID).unwrap().offset,
            [0.0, 0.0]
        );

        // Inactive shake immediately clears Camera2d.offset to [0, 0].
        let mut inactive = a
            .edited_candidate(|world| {
                let shake = world.get_mut::<CameraShake2d>(CAM_ID).unwrap();
                shake.add_trauma(0.9);
                shake.active = false;
                world.get_mut::<Camera2d>(CAM_ID).unwrap().offset = [1.0, -1.0];
                Ok(())
            })
            .unwrap();
        inactive.step(InputState::default()).unwrap();
        assert_eq!(
            inactive.world().get::<Camera2d>(CAM_ID).unwrap().offset,
            [0.0, 0.0]
        );
    }
}
