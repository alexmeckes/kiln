//! Bounded fixed-tick path history. Rendering observes points; it never records them.
use crate::ParticleBlend;
use engine_core::{Component, EngineBuilder};
use engine_model::{AssetKind, AssetPathSegment, AssetReferenceDeclaration};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[path = "trails_presentation.rs"]
pub(crate) mod presentation;
#[path = "trails_preview.rs"]
mod preview;
#[path = "trails_runtime.rs"]
mod runtime;
#[path = "trails_schema.rs"]
mod schema;
#[path = "trails_validation.rs"]
mod validation;
pub use presentation::{
    TrailInspection, extract_trails, extract_trails_into, inspect_trails, trail_texture_ids,
};
pub use preview::{
    TrailPreview, TrailPreviewKey, TrailPreviewMotion, TrailPreviewRequest, TrailPreviewRun,
    build_trail_preview, preview_trails,
};
pub(crate) use runtime::{apply_sequence_control_on_state, initialize, update, update_parallel};
pub use runtime::{break_trail, pause_trail, play_trail, restart_trail, stop_trail};
pub use schema::{trail_emitter_schema, trail_preview_request_schema};
pub(crate) use validation::validate_world;
pub use validation::{trail_source_hash, validate_trail_emitter, validate_trail_state};

pub(crate) fn zero_soft_distance(value: &f32) -> bool {
    *value == 0.
}

pub const TRAIL_EMITTER: &str = "engine.trail_emitter@1";
pub const TRAIL_STATE: &str = "engine.trail_state@1";
pub const MAX_TRAIL_EMITTERS: usize = 32;
pub const MAX_TRAIL_POINTS_PER_EMITTER: u32 = 128;
pub const MAX_WORLD_TRAIL_POINTS: u32 = 4096;

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TrailSpace {
    #[default]
    World,
    Local,
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TrailDimension {
    Xy,
    #[default]
    Billboard,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TrailWidthKey {
    pub time: f32,
    pub value: f32,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TrailColorKey {
    pub time: f32,
    pub value: [f32; 4],
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct TrailEmitter {
    pub capacity: u32,
    pub autoplay: bool,
    pub space: TrailSpace,
    pub dimension: TrailDimension,
    /// Live entity reference, even while paused or stopped. None samples the owner.
    pub sample_target: Option<String>,
    pub sample_offset: [f32; 3],
    pub sample_interval_ticks: u32,
    pub min_distance: f32,
    pub break_distance: f32,
    pub lifetime_ticks: u32,
    pub width: Vec<TrailWidthKey>,
    pub color: Vec<TrailColorKey>,
    pub texture: Option<String>,
    #[serde(default, skip_serializing_if = "zero_soft_distance")]
    pub soft_distance: f32,
    pub blend: ParticleBlend,
    pub layer: i32,
}
impl Default for TrailEmitter {
    fn default() -> Self {
        Self {
            capacity: 128,
            autoplay: false,
            space: TrailSpace::World,
            dimension: TrailDimension::Billboard,
            sample_target: None,
            sample_offset: [0.; 3],
            sample_interval_ticks: 1,
            min_distance: 0.01,
            break_distance: 10.,
            lifetime_ticks: 90,
            width: vec![
                TrailWidthKey {
                    time: 0.,
                    value: 0.08,
                },
                TrailWidthKey {
                    time: 1.,
                    value: 0.,
                },
            ],
            color: vec![
                TrailColorKey {
                    time: 0.,
                    value: [1.; 4],
                },
                TrailColorKey {
                    time: 1.,
                    value: [1., 1., 1., 0.],
                },
            ],
            texture: None,
            soft_distance: 0.,
            blend: ParticleBlend::Alpha,
            layer: 0,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TrailPoint {
    pub serial: u32,
    /// Original first serial of this strip, retained when its prefix expires.
    pub strip_serial: u32,
    pub born_tick: u64,
    pub born_elapsed_tick: u64,
    pub born_emission_tick: u64,
    pub position: [f32; 3],
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TrailState {
    pub source_hash: String,
    pub generation: u32,
    pub admitted_tick: u64,
    pub playing: bool,
    pub emitting: bool,
    pub break_pending: bool,
    pub elapsed_ticks: u64,
    pub emission_ticks: u64,
    pub sample_attempts: u64,
    pub skipped: u64,
    pub recorded: u64,
    pub expired: u64,
    pub trimmed: u64,
    pub next_serial: u32,
    pub points: Vec<TrailPoint>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TrailRenderPoint {
    pub serial: u32,
    pub position: [f32; 3],
    /// Full width in world metres, independent of owner scale.
    pub width: f32,
    pub color: [f32; 4],
    /// Current surviving strip's normalized world-space arc length.
    pub u: f32,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TrailRenderStrip {
    pub emitter: String,
    pub strip_serial: u32,
    /// Separate identity namespace for a pooled particle; None is a standalone trail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub particle_serial: Option<u32>,
    pub dimension: TrailDimension,
    pub texture: Option<String>,
    #[serde(default, skip_serializing_if = "zero_soft_distance")]
    pub soft_distance: f32,
    pub blend: ParticleBlend,
    pub layer: i32,
    pub points: Vec<TrailRenderPoint>,
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<TrailEmitter>(TRAIL_EMITTER, json!({
        "description":"Bounded fixed-tick trail history, sampled after solved animation and physics. Local trails require relative target motion. Source changes require restart_trail.",
        "requires":["engine.transform3d@1"], "entity_references":["/sample_target"],
        "limits":{"emitters":MAX_TRAIL_EMITTERS,"points_per_emitter":MAX_TRAIL_POINTS_PER_EMITTER,"sum_capacities":MAX_WORLD_TRAIL_POINTS},
        "schema":trail_emitter_schema(), "fields":trail_emitter_schema()["properties"]
    }), validate_trail_emitter)?;
    builder.register_component_asset_references(
        TRAIL_EMITTER,
        vec![AssetReferenceDeclaration::new(
            AssetKind::Texture,
            vec![AssetPathSegment::optional_field("texture")],
        )],
    )?;
    builder.register_component::<TrailState>(TRAIL_STATE, json!({
        "scope":"runtime", "requires":[TRAIL_EMITTER],
        "description":"Private fixed-tick sampled history; exact source identity, prefix-only eviction, contiguous retained serial suffix, playing/emission clock deltas and attempt accounting are restore invariants. Historical motion is not authenticated."
    }), validate_trail_state)?;
    builder
        .model_registry_mut()
        .register_context_scene_validator("engine.trails.scene@1", validation::validate_scene)?;
    Ok(())
}
