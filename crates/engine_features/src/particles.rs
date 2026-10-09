//! Bounded deterministic effects. Particles are pooled values, never ECS entities.
//! Birth sampling uses a private counter hash; observation cannot advance a clock.
use engine_core::{Component, EngineBuilder};
use engine_model::{AssetKind, AssetPathSegment, AssetReferenceDeclaration};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[path = "particles_presentation.rs"]
mod presentation;
#[path = "particles_preview.rs"]
mod preview;
#[path = "particles_runtime.rs"]
mod runtime;
#[path = "particles_validation.rs"]
mod validation;
pub use presentation::{extract_particles, particle_texture_ids};
pub use preview::{ParticlePreview, preview_particles};
pub use runtime::{
    emit_particles, pause_particles, play_particles, restart_particles, stop_particles,
};
pub(crate) use runtime::{initialize, update};
pub(crate) use validation::validate_world;
pub use validation::{particle_source_hash, validate_particle_emitter, validate_particle_state};

pub const PARTICLE_EMITTER: &str = "engine.particle_emitter@1";
pub const PARTICLE_STATE: &str = "engine.particle_state@1";
pub const MAX_PARTICLE_EMITTERS: usize = 64;
pub const MAX_PARTICLES_PER_EMITTER: u32 = 2048;
pub const MAX_WORLD_PARTICLES: u32 = 8192;
pub const MAX_PARTICLE_BURSTS: usize = 32;
pub const MAX_PARTICLE_LIFETIME: u32 = 3600;

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ParticleSpace {
    Local,
    #[default]
    World,
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ParticleDimension {
    Xy,
    #[default]
    Billboard,
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ParticleBlend {
    #[default]
    Alpha,
    Additive,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ParticleSizeKey {
    pub time: f32,
    pub value: f32,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ParticleColorKey {
    pub time: f32,
    pub value: [f32; 4],
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ParticleTexture {
    pub asset: String,
    pub columns: u32,
    pub rows: u32,
    pub frame_ticks: u32,
    #[serde(default)]
    pub looped: bool,
}

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct ParticleEmitter {
    pub capacity: u32,
    pub seed: u32,
    pub autoplay: bool,
    pub space: ParticleSpace,
    pub dimension: ParticleDimension,
    /// Integer particles/second. A checkpointed integer remainder resolves 60 Hz.
    pub rate_per_second: u32,
    pub burst: u32,
    pub lifetime_ticks: [u32; 2],
    pub position_min: [f32; 3],
    pub position_max: [f32; 3],
    pub velocity_min: [f32; 3],
    pub velocity_max: [f32; 3],
    /// World axes for world simulation, emitter-local axes for local simulation.
    pub acceleration: [f32; 3],
    pub size: Vec<ParticleSizeKey>,
    pub color: Vec<ParticleColorKey>,
    pub rotation: [f32; 2],
    pub angular_velocity: [f32; 2],
    pub texture: Option<ParticleTexture>,
    pub blend: ParticleBlend,
    pub layer: i32,
}
impl Default for ParticleEmitter {
    fn default() -> Self {
        Self {
            capacity: 256,
            seed: 1,
            autoplay: false,
            space: ParticleSpace::World,
            dimension: ParticleDimension::Billboard,
            rate_per_second: 0,
            burst: 0,
            lifetime_ticks: [30, 60],
            position_min: [0.; 3],
            position_max: [0.; 3],
            velocity_min: [-1., 0., -1.],
            velocity_max: [1., 2., 1.],
            acceleration: [0., -9.8, 0.],
            size: vec![
                ParticleSizeKey {
                    time: 0.,
                    value: 0.15,
                },
                ParticleSizeKey {
                    time: 1.,
                    value: 0.,
                },
            ],
            color: vec![
                ParticleColorKey {
                    time: 0.,
                    value: [1.; 4],
                },
                ParticleColorKey {
                    time: 1.,
                    value: [1., 1., 1., 0.],
                },
            ],
            rotation: [0.; 2],
            angular_velocity: [0.; 2],
            texture: None,
            blend: ParticleBlend::Alpha,
            layer: 0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ParticleBurst {
    pub count: u32,
    /// Captured at the command, before later motion of the emitter hierarchy.
    pub birth_frame: [[f32; 4]; 4],
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Particle {
    pub serial: u32,
    pub born_tick: u64,
    pub born_elapsed_ticks: u64,
    pub age_ticks: u32,
    pub lifetime_ticks: u32,
    /// Maps authored spawn position/velocity into the selected simulation space.
    pub birth_frame: [[f32; 4]; 4],
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ParticleState {
    pub source_hash: String,
    pub playing: bool,
    pub emitting: bool,
    pub generation: u32,
    pub elapsed_ticks: u64,
    pub rate_remainder: u32,
    pub next_serial: u32,
    pub emitted: u64,
    pub dropped: u64,
    pub expired: u64,
    pub particles: Vec<Particle>,
    pub pending: Vec<ParticleBurst>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ParticleRenderInstance {
    pub emitter: String,
    pub serial: u32,
    pub position: [f32; 3],
    /// World-space diameter, independent of emitter transform scale.
    pub size: f32,
    pub rotation: f32,
    /// Linear RGBA; the renderer applies its normal output transfer function.
    pub color: [f32; 4],
    pub uv_rect: [f32; 4],
    pub texture: Option<String>,
    pub dimension: ParticleDimension,
    pub blend: ParticleBlend,
    pub layer: i32,
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<ParticleEmitter>(PARTICLE_EMITTER, json!({
        "description":"Pooled fixed-tick effects; read-only render projection. Spawn distributions are emitter-local. World acceleration uses world axes. Size is world metres.",
        "requires":["engine.transform3d@1"],
        "limits":{"emitters":MAX_PARTICLE_EMITTERS,"capacity_per_emitter":MAX_PARTICLES_PER_EMITTER,"sum_capacities":MAX_WORLD_PARTICLES,"pending_bursts":MAX_PARTICLE_BURSTS},
        "fields": {
            "capacity":{"type":"integer","minimum":1,"maximum":MAX_PARTICLES_PER_EMITTER,"default":256},
            "seed":{"type":"integer","minimum":0,"maximum":u32::MAX,"default":1},
            "autoplay":{"type":"boolean","default":false},
            "space":{"enum":["local","world"],"default":"world"},
            "dimension":{"enum":["xy","billboard"],"default":"billboard"},
            "rate_per_second":{"type":"integer","minimum":0,"maximum":12000,"default":0},
            "burst":{"type":"integer","minimum":0,"maximum":MAX_WORLD_PARTICLES,"default":0},
            "lifetime_ticks":{"type":"integer_array","length":2,"minimum":1,"maximum":MAX_PARTICLE_LIFETIME},
            "position_min":{"type":"number_array","length":3},"position_max":{"type":"number_array","length":3},
            "velocity_min":{"type":"number_array","length":3},"velocity_max":{"type":"number_array","length":3},
            "acceleration":{"type":"number_array","length":3},
            "size":{"type":"array","min_length":2,"max_length":16,"items":{"time":"strictly increasing 0..1, endpoints required","value":"0..100 world metres"}},
            "color":{"type":"array","min_length":2,"max_length":16,"items":{"time":"strictly increasing 0..1, endpoints required","value":"linear RGBA 0..1"}},
            "rotation":{"type":"number_array","length":2},"angular_velocity":{"type":"number_array","length":2},
            "texture":{"type":"object_or_null","fields":{"asset":"sha256 PNG/JPEG","columns":"1..64","rows":"1..64","frame_ticks":"1..3600","looped":"boolean"}},
            "blend":{"enum":["alpha","additive"],"default":"alpha"},
            "layer":{"type":"integer","minimum":-10000,"maximum":10000,"default":0}
        }
    }),validate_particle_emitter)?;
    builder.register_component_asset_references(
        PARTICLE_EMITTER,
        vec![AssetReferenceDeclaration::new(
            AssetKind::Texture,
            vec![
                AssetPathSegment::optional_field("texture"),
                AssetPathSegment::field("asset"),
            ],
        )],
    )?;
    builder.register_component::<ParticleState>(PARTICLE_STATE,json!({
        "scope":"runtime","requires":[PARTICLE_EMITTER],
        "description":"Complete emitter clock, private counter-sampled births, pending commands and saturation receipts. Source changes require restart_particles; birth inputs are explicit historical checkpoint data.",
        "counters":"next_serial = emitted + dropped; emitted = expired + live; restart begins a new generation"
    }),validate_particle_state)?;
    builder
        .model_registry_mut()
        .register_scene_validator("engine.particles.scene@1", validation::validate_scene)?;
    Ok(())
}
