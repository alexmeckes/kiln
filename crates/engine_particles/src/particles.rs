//! Bounded deterministic effects. Particles are pooled values, never ECS entities.
//! Birth sampling uses a private counter hash; observation cannot advance a clock.
use engine_core::{Component, EngineBuilder};
use engine_model::{AssetKind, AssetPathSegment, AssetReferenceDeclaration};
use serde::{Deserialize, Serialize};

#[path = "particles_trails.rs"]
pub(crate) mod attached_trails;
pub use attached_trails::{
    ParticleTrail, ParticleTrailHistory, ParticleTrailPoint, ParticleTrails,
};

#[path = "particles_compact.rs"]
mod compact;
#[path = "particles_dynamics.rs"]
mod dynamics;
#[path = "particles_pool.rs"]
mod pool;
#[path = "particles_presentation.rs"]
mod presentation;
#[path = "particles_preview.rs"]
mod preview;
#[path = "particles_runtime.rs"]
mod runtime;
#[path = "particles_sampling.rs"]
mod sampling;
pub use compact::{
    AutoOffloadGpuBatch, AutoOffloadGpuEmitter, CompactCameraBasis, CompactParticleBatch,
    CompactParticleInstance, CompactParticleSortKey, ParticleFrameScratch,
    emit_compact_emitter_particles, extract_particle_frame_with_scratch,
    is_gpu_auto_offload_eligible, pack_unorm16, try_extract_auto_offload_emitter,
};
pub use dynamics::{
    ParticleCollisionHit, ParticleCollisionQuery, ParticleQuery2d, ParticleQuery3d,
    ParticleQueryRead2d, ParticleQueryRead3d, ParticleQueryReadFn,
};
pub use pool::{ParticlePool, ParticlePoolIter};
#[path = "particles_validation.rs"]
mod validation;
pub use presentation::{
    ParticleExtractionScratch, extract_particles, extract_particles_into,
    extract_particles_with_scratch, particle_mesh_ids, particle_texture_ids,
};
pub use preview::{ParticlePreview, preview_particles};
pub use runtime::{
    emit_particles, pause_particles, play_particles, restart_particles, stop_particles,
    try_emit_particles,
};
pub(crate) use runtime::{emit_particles_on_state, initialize, is_active, update, update_parallel};
pub(crate) use validation::validate_world;
pub use validation::{particle_source_hash, validate_particle_emitter, validate_particle_state};

pub const PARTICLE_EMITTER: &str = "engine.particle_emitter@1";
pub const PARTICLE_STATE: &str = "engine.particle_state@1";
pub const MAX_PARTICLE_EMITTERS: usize = 64;
pub const MAX_PARTICLES_PER_EMITTER: u32 = 2048;
pub const MAX_WORLD_PARTICLES: u32 = 8192;
pub const MAX_PARTICLE_BURSTS: usize = 32;
pub const MAX_PARTICLE_LIFETIME: u32 = 3600;
pub const MAX_PARTICLE_TIMED_BURSTS: usize = 32;
pub const MAX_PARTICLE_BURST_PERIOD: u32 = 3600;

pub use engine_model::{ParticleBillboard, ParticleShape, ParticleVelocityShape};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ParticleTimedBurst {
    /// Zero-based emitting update, or offset within a repeating period.
    pub tick: u32,
    pub count: u32,
}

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

/// Point sweeps against completed physics geometry; VFX never applies impulses.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ParticleCollision {
    pub dimension: crate::PerceptionDimension,
    pub response: ParticleCollisionResponse,
    pub restitution: f32,
    pub friction: f32,
    pub max_hits: u32,
    pub memberships: u32,
    pub filter: u32,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ParticleCollisionResponse {
    Bounce,
    Kill,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ParticleTrigger {
    Collision,
    Death,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ParticleSubEmitter {
    pub trigger: ParticleTrigger,
    pub target: String,
    pub count: u32,
}
/// Historical physical observations are saved explicitly, separate from birth sampling.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ParticleMotion {
    pub position: [f32; 3],
    pub velocity: [f32; 3],
    pub hits: u32,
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
    pub timed_bursts: Vec<ParticleTimedBurst>,
    /// None plays the timed schedule once per restart; Some repeats it.
    pub burst_period_ticks: Option<u32>,
    pub lifetime_ticks: [u32; 2],
    pub shape: ParticleShape,
    pub position_min: [f32; 3],
    pub position_max: [f32; 3],
    pub velocity_shape: ParticleVelocityShape,
    pub velocity_min: [f32; 3],
    pub velocity_max: [f32; 3],
    /// World axes for world simulation, emitter-local axes for local simulation.
    pub acceleration: [f32; 3],
    pub collision: Option<ParticleCollision>,
    pub sub_emitters: Vec<ParticleSubEmitter>,
    pub size: Vec<ParticleSizeKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billboard: Option<ParticleBillboard>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trail: Option<ParticleTrail>,
    pub color: Vec<ParticleColorKey>,
    pub rotation: [f32; 2],
    pub angular_velocity: [f32; 2],
    pub texture: Option<ParticleTexture>,
    pub mesh: Option<String>,
    pub soft_distance: f32,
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
            timed_bursts: Vec::new(),
            burst_period_ticks: None,
            lifetime_ticks: [30, 60],
            shape: ParticleShape::Box,
            position_min: [0.; 3],
            position_max: [0.; 3],
            velocity_shape: ParticleVelocityShape::Box,
            velocity_min: [-1., 0., -1.],
            velocity_max: [1., 2., 1.],
            acceleration: [0., -9.8, 0.],
            collision: None,
            sub_emitters: Vec::new(),
            billboard: None,
            trail: None,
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
            mesh: None,
            soft_distance: 0.,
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
    #[serde(default)]
    pub motion: Option<ParticleMotion>,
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
    /// Advances only while emitting. Pause freezes both clocks; stop drains
    /// particles while retaining this schedule cursor for a later play command.
    pub emission_ticks: u64,
    pub rate_remainder: u32,
    pub next_serial: u32,
    pub emitted: u64,
    pub dropped: u64,
    pub expired: u64,
    pub sub_emitted: u64,
    pub sub_dropped: u64,
    pub particles: ParticlePool,
    pub pending: Vec<ParticleBurst>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trails: Option<ParticleTrails>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billboard: Option<ParticleBillboard>,
    /// Instantaneous world velocity; omitted for legacy square particles.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub velocity: Option<[f32; 3]>,
    /// Linear HDR RGB 0..64 and alpha 0..1; normal exposure/tone mapping applies.
    pub color: [f32; 4],
    pub uv_rect: [f32; 4],
    pub texture: Option<String>,
    #[serde(default)]
    pub mesh: Option<String>,
    #[serde(default)]
    pub soft_distance: f32,
    pub dimension: ParticleDimension,
    pub blend: ParticleBlend,
    pub layer: i32,
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    const _: () = assert!(MAX_PARTICLE_EMITTERS == 64);
    const _: () = assert!(MAX_PARTICLES_PER_EMITTER == 2048);
    const _: () = assert!(MAX_WORLD_PARTICLES == 8192);
    const _: () = assert!(MAX_PARTICLE_BURSTS == 32);
    const _: () = assert!(MAX_PARTICLE_TIMED_BURSTS == 32);
    const _: () = assert!(MAX_PARTICLE_BURST_PERIOD == 3600);
    const _: () = assert!(MAX_PARTICLE_LIFETIME == 3600);
    builder.register_component::<ParticleEmitter>(
        PARTICLE_EMITTER,
        engine_model::parse_static_json(
            r#"{
        "description":"Pooled fixed-tick effects; read-only render projection. Spawn distributions are emitter-local. World acceleration uses world axes. Size is world metres.",
        "requires":["engine.transform3d@1"],
        "entity_references":["/sub_emitters/*/target"],
        "limits":{"emitters":64,"capacity_per_emitter":2048,"sum_capacities":8192,"pending_bursts":32},
        "fields": {
            "capacity":{"type":"integer","minimum":1,"maximum":2048,"default":256},
            "seed":{"type":"integer","minimum":0,"maximum":4294967295,"default":1},
            "autoplay":{"type":"boolean","default":false},
            "space":{"enum":["local","world"],"default":"world"},
            "dimension":{"enum":["xy","billboard"],"default":"billboard"},
            "rate_per_second":{"type":"integer","minimum":0,"maximum":12000,"default":0},
            "burst":{"type":"integer","minimum":0,"maximum":8192,"default":0},
            "timed_bursts":{"type":"array","max_length":32,"default":[],"items":{"tick":"strictly increasing 0..3599 emitting updates","count":"1..8192"},"sum_counts_maximum":8192},
            "burst_period_ticks":{"type":"integer_or_null","minimum":1,"maximum":3600,"default":null,"description":"Repeat timed bursts; must exceed the last scheduled tick. Null plays once per restart."},
            "lifetime_ticks":{"type":"integer_array","length":2,"minimum":1,"maximum":3600},
            "shape":{"tag":"kind","default":{"kind":"box"},"variants":{"box":"uses position_min/max","disk":{"inner_radius":"0..1000","outer_radius":"inner_radius..1000","plane":"local XY","distribution":"uniform area"},"sphere":{"inner_radius":"0..1000","outer_radius":"inner_radius..1000","distribution":"uniform volume"}},"description":"Disk and sphere require default position_min/max; equal radii produce a ring or spherical surface."},
            "position_min":{"type":"number_array","length":3},"position_max":{"type":"number_array","length":3},
            "velocity_shape":{"tag":"kind","default":{"kind":"box"},"variants":{"box":"uses velocity_min/max","cone":{"axis":"components -1..1, length at least 0.001, normalized at sampling","half_angle_radians":"0..pi","speed":"ordered 0..100 range"}},"description":"Cone requires default velocity_min/max and samples uniform solid angle independently of the position shape."},
            "velocity_min":{"type":"number_array","length":3},"velocity_max":{"type":"number_array","length":3},
            "acceleration":{"type":"number_array","length":3},
            "collision":{"type":"object_or_null","description":"World-space point sweeps: dimension xy/xyz, response bounce/kill, restitution/friction 0..1, max_hits 1..16, memberships/filter u32. At most 512 reserved colliding particles/world. At most one sweep/hit per particle/tick; bounce discards unused tick displacement."},
            "sub_emitters":{"type":"array","max_length":2,"items":{"trigger":"collision/death","target":"emitter UUID","count":"1..16"},"description":"Acyclic references, delivered after the complete particle update for next-tick admission. Full target queues drop requests with source receipts."},
            "billboard":{"type":"object_or_null","description":"Quad-only {aspect_ratio:0.0625..16 (width/base height), velocity_aligned:bool, stretch_seconds:0..10, max_length:0.0001..100 >= every size key}. Defaults 1,false,0,100. Align local +Y with projected instantaneous world velocity, then apply authored rotation. Zero/projected-parallel velocity retains authored rotation. Full world speed stretches height; emitter transform motion is excluded."},
            "trail":{"type":"object_or_null","description":"CPU particle trails: capacity 1..256 histories, points_per_trail 2..64, lifetime_ticks 2..3600, retain_after_death boolean, break_distance (0,100000], width/color curves, optional whole-image texture and billboard-only soft_distance 0..100 view-space metres (default zero). Shares 4096 reserved world points with standalone trails. Saturation skips new trails with a saved dropped receipt; particles still spawn. History follows particle space and samples completed motion once per tick."},
            "size":{"type":"array","min_length":2,"max_length":16,"items":{"time":"strictly increasing 0..1, endpoints required","value":"0..100 world metres"}},
            "color":{"type":"array","min_length":2,"max_length":16,"items":{"time":"strictly increasing 0..1, endpoints required","value":"linear HDR RGB 0..64, alpha 0..1; mesh RGB above1 becomes emissive excess"}},
            "rotation":{"type":"number_array","length":2},"angular_velocity":{"type":"number_array","length":2},
            "texture":{"type":"object_or_null","fields":{"asset":"sha256 PNG/JPEG","columns":"1..64","rows":"1..64","frame_ticks":"1..3600","looped":"boolean"}},
            "mesh":{"type":"string_or_null","format":"sha256","description":"Static GLB particle geometry, uniform world scale from size and world Z spin. Replaces quad; no skin/morph/atlas/additive/soft fade. At most 256 reserved mesh particles per world."},
            "soft_distance":{"type":"number","minimum":0,"maximum":100,"default":0,"description":"Billboard alpha fade distance in view-depth metres from opaque surfaces."},
            "blend":{"enum":["alpha","additive"],"default":"alpha"},
            "layer":{"type":"integer","minimum":-10000,"maximum":10000,"default":0}
        }
    }"#,
        ),
        validate_particle_emitter,
    )?;
    builder.register_component_asset_references(
        PARTICLE_EMITTER,
        vec![
            AssetReferenceDeclaration::new(
                AssetKind::Texture,
                vec![
                    AssetPathSegment::optional_field("trail"),
                    AssetPathSegment::optional_field("texture"),
                ],
            ),
            AssetReferenceDeclaration::new(
                AssetKind::Mesh,
                vec![AssetPathSegment::optional_field("mesh")],
            ),
            AssetReferenceDeclaration::new(
                AssetKind::Texture,
                vec![
                    AssetPathSegment::optional_field("texture"),
                    AssetPathSegment::field("asset"),
                ],
            ),
        ],
    )?;
    builder.register_component::<ParticleState>(
        PARTICLE_STATE,
        engine_model::parse_static_json(
            r#"{"scope":"runtime","requires":["engine.particle_emitter@1"],"description":"Complete particle-age and emission-only schedule clocks, private counter-sampled births, pending commands and saturation receipts. Source changes require restart_particles; birth inputs are explicit historical checkpoint data.","counters":"next_serial = emitted + dropped; emitted = expired + live; emission_ticks determines continuous rate_remainder and a source-derived automatic birth lower bound on next_serial; restart begins a new generation"}"#,
        ),
        validate_particle_state,
    )?;
    builder.enable_runtime_component_validation::<ParticleState>(
        PARTICLE_STATE,
        validation::particle_state_wire_eligible,
    )?;
    builder.enable_runtime_component_hash::<ParticleState>(PARTICLE_STATE)?;
    let registry = builder.model_registry_mut();
    registry.cache_component_decode::<ParticleEmitter>(PARTICLE_EMITTER)?;
    registry
        .register_context_scene_validator("engine.particles.scene@1", validation::validate_scene)?;
    Ok(())
}
