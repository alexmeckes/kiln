//! Generic fixed-tick engine kernel. Game behavior enters exclusively through plugins.
// Production kernel code is strictly safe Rust; native unit-test-only staging_bench uses
// a GlobalAlloc counting allocator under `#[cfg(all(test, not(target_arch = "wasm32")))]`.
#![cfg_attr(not(test), forbid(unsafe_code))]
pub use bevy_ecs::prelude::Component;
use bevy_ecs::{
    component::Mutable,
    prelude::{Entity, World as EcsWorld},
};
pub use engine_model::{
    AssetKind, AssetPathSegment, AssetReferenceDeclaration, MAX_SPRITE_BATCHES2D,
    MAX_SPRITE_TINT_RGB, ResolvedAssetReference, SPRITE_BATCHES2D, SpriteBatch2d, SpriteBatches2d,
    SpriteBlend, SpriteInstance2d, asset_reference_limits, interpolate_sprite_batches,
    interpolate_sprite_batches_validated_into, parallel,
};
use engine_model::{ComponentRegistry, EntityDef, Scene};
use glam::{Mat4, Quat, Vec3};
use scene_projection::{Projection, SceneCodecs};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    any::{Any, TypeId},
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub const TICK_HZ: u32 = 60;
pub const MAX_TICK: u64 = 9_007_199_254_704_991;
pub const MAX_ADVANCE_TICKS: u32 = 100_000;
pub mod activation;
mod builder;
mod engine;
mod wire_codecs;
mod world_validation;
pub use builder::{CompiledApplicationIdentities, EngineBuilder};
pub(crate) use builder::{catalog, ordered};
pub(crate) use engine::LastStepRecord;
pub use engine::{Checkpoint, Engine, Snapshot, StepDelta};
pub(crate) use wire_codecs::{
    body_runtime_eligible, camera2d_runtime_eligible, encode_body_checked, encode_camera2d_checked,
    encode_entity_lifecycle_checked, encode_mesh_checked, encode_presentation_checked,
    encode_previous_actions_checked, encode_shape_checked, encode_sprite_batches_checked,
    encode_sprite_checked, encode_tilemap_checked, encode_transform_checked, hash,
    previous_actions_hash_eligible, shape_runtime_eligible, sprite_batches_hash_eligible,
    sprite_runtime_eligible, surface_runtime_eligible, tilemap_runtime_eligible,
    transform_runtime_eligible, validate_live_body, validate_live_camera2d, validate_live_shape,
    validate_live_sprite, validate_live_sprite_assets, validate_live_surface,
    validate_live_surface_assets, validate_live_tilemap, validate_live_tilemap_assets,
    validate_live_transform, validate_wire_numbers,
};
pub use wire_codecs::{canonical_hash, f32_to_json_checked, u64_to_json_checked};
pub(crate) use world_validation::ValidationOutput;
pub mod atomic_commands;
pub mod body_controls;
pub mod body_influences;
pub mod body_mass_properties;
pub mod body_motion_settings;
mod canonical_hash;
pub mod causal_trace;
pub use causal_trace::{
    CausalBoundaryRecord, CausalComponentRef, CausalDeferredCommand, CausalInputFrame,
    CausalMessageActivity, CausalScriptExecution, CausalScriptMutation, CausalStateChange,
    CausalTickTrace, PointerDiff,
};
pub mod change_tracking;
pub mod collision_exceptions;
pub mod contact_observations;
#[doc(hidden)]
pub mod contact_separation;
pub mod damping;
pub mod deferred_commands;
mod entity_lifecycle;
mod hierarchy;
pub mod kinematic_batches;
pub mod kinematic_commands;
pub mod motion_test;
pub mod physics_material;
pub mod recovery_test;
pub mod relative_motion;
pub mod rotation_move;
pub mod rotation_sweep;
pub mod slide_test;
pub use hierarchy::HierarchyStats;
pub mod entity_pools;
pub mod host_channels;
pub mod input_contexts;
pub mod jobs;
pub mod messages;
mod on_demand_presentation;
pub mod processing;
pub mod queries;
pub mod random;
pub mod relationships;
pub mod reparent;
pub mod reservations;
mod scene_projection;
pub mod scopes;
pub mod spatial;
pub mod spatial_overlaps;
pub mod spatial_volumes;
pub(crate) mod swept_geometry;
pub mod swept_triggers;
pub mod system_access;
pub use system_access::{
    ParallelCommandBuffer, ParallelSystemFn, ParallelWave, ParallelWaveStats, ParallelWriteBuffer,
    ParallelWriteSystemFn, ReadWorld, StagePlan, StagePlanSummary, SystemConflict, SystemMode,
};
mod tick_dirty;
pub mod time;
pub mod typed_queries;
pub mod validation_policy;
pub mod value_modifiers;
pub use entity_lifecycle::{ENTITY_LIFECYCLE, EntityBatch};
pub use on_demand_presentation::{
    FullPresentationReason, PresentationMode, PresentationModifierScope, PresentationReceipt,
};
pub use tick_dirty::ComponentCheck;
pub use validation_policy::{
    ForcedValidation, ValidationPolicy, ValidationReceipt, ValidationWatermark,
};
pub const CORE_VERSION: &str = "generic-kernel-v3";
mod extensions;
pub mod numeric;
mod player_controls;
pub use player_controls::{PlayerControlsState, PlayerPause};
mod lighting2d;
mod material;
pub use lighting2d::{Light2d, Light2dEnvironment, Light2dOccluder, Light2dReceiver};
pub mod gpu_particles;
pub mod instances;
pub use gpu_particles::{GpuParticleEmitter, GpuParticleState};
pub mod procedural_geometry;
pub use procedural_geometry::{PROCEDURAL_MESH, ProceduralMesh, ProceduralVertex};
mod morph;
pub use morph::{MAX_MORPH_TARGETS, MORPH_WEIGHTS, MorphWeights};
mod presentation2d;
mod render_extensions;
pub use material::{AlphaMode, Light, LightKind, Material, RenderLight, RenderMaterialFeatures};
pub use render_extensions::{RenderPipeline, Surface, ViewTexture};
pub mod dormancy;
pub use dormancy::ClockFields;
pub mod profiling;
pub mod progress;
mod system_watch;
pub use system_watch::{
    MAX_SYSTEM_WATCH_POINTER_BYTES, MAX_SYSTEM_WATCH_SELECTORS, MAX_SYSTEM_WATCH_TRACE_BYTES,
    MAX_SYSTEM_WATCH_VALUE_BYTES, SystemWatchChange, SystemWatchConfig, SystemWatchObservation,
    SystemWatchRegistrations, SystemWatchSelector, SystemWatchTrace,
};
mod skin;
mod sprite_skin2d;
pub use presentation2d::{Camera2d, Sprite, Tilemap};
pub use profiling::{ProfileOptions, ProfileSample, TickProfile};
pub use skin::{RenderSkin, Skin};
pub use sprite_skin2d::{
    MAX_SPRITE_SKIN_TRIANGLES, MAX_SPRITE_SKIN_VERTICES, RenderSpriteSkin2d, SPRITE_SKIN2D,
    SpriteBone2d, SpriteSkin2d, SpriteVertex2d, deform_sprite_skin, prepare_sprite_skin2d,
    sprite_planar_matrix,
};

/// A presentation-only detail range. Its authored values are checkpointed;
/// selected camera tier and renderer counters are not simulation state.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(transparent)]
pub struct Lod(pub engine_model::LodDefinition);
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct MeshLod(pub engine_model::MeshLodDefinition);
/// Presentation-only draw-time snap to the pixel grid; see `engine_model::PixelSnap`.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(transparent)]
pub struct PixelSnap(pub engine_model::PixelSnap);
/// Presentation-only dither fade on the Bayer lane; see `engine_model::DitherFade`.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(transparent)]
pub struct DitherFade(pub engine_model::DitherFade);
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(transparent)]
pub struct Terrain(pub engine_model::TerrainDefinition);
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(transparent)]
pub struct EnvironmentLighting(pub engine_model::EnvironmentLighting);
/// Explicit persistent debug geometry; methods set/replace/clear bounded data.
#[derive(Component, Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(transparent)]
pub struct DebugDraw(pub engine_model::DebugDraw);
impl std::ops::Deref for DebugDraw {
    type Target = engine_model::DebugDraw;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl std::ops::DerefMut for DebugDraw {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}
pub use engine_model::{DebugCircle, DebugLine};

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(transparent)]
pub struct ReflectionProbe(pub engine_model::ReflectionProbe);
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(transparent)]
pub struct Lightmap(pub engine_model::Lightmap);
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(transparent)]
pub struct Decal(pub engine_model::DecalDefinition);

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Transform {
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
}
impl Default for Transform {
    fn default() -> Self {
        Self {
            translation: [0.; 3],
            rotation: [0., 0., 0., 1.],
            scale: [1.; 3],
        }
    }
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Shape {
    pub kind: String,
    pub color: [f32; 3],
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Body {
    pub kind: String,
    pub solid: bool,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Mesh {
    pub asset: String,
    /// Source glTF node. Absent means a legacy static asset with baked hierarchy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_index: Option<u32>,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Presentation {
    pub active: bool,
    pub role: String,
}
impl Default for Presentation {
    fn default() -> Self {
        Self {
            active: true,
            role: "object".into(),
        }
    }
}
fn default_roughness() -> f32 {
    0.65
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RenderEntity {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
    pub color: [f32; 3],
    pub role: String,
    pub active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub procedural_mesh: Option<Box<ProceduralMesh>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_set: Option<Box<engine_model::instances::InstanceSet>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_burst: Option<Box<engine_model::instances::InstanceBurst>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_particle_emitter: Option<Box<engine_model::gpu_particles::GpuParticleEmitter>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_particle_state: Option<Box<engine_model::gpu_particles::GpuParticleState>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terrain: Option<Box<engine_model::TerrainDefinition>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment_lighting: Option<Box<engine_model::EnvironmentLighting>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reflection_probe: Option<Box<engine_model::ReflectionProbe>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lightmap: Option<Box<engine_model::Lightmap>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub debug_draw: Option<Box<engine_model::DebugDraw>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decal: Option<Box<engine_model::DecalDefinition>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh_node: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skin: Option<Box<RenderSkin>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sprite_skin: Option<Box<RenderSpriteSkin2d>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub morph_weights: Option<Box<MorphWeights>>,
    #[serde(default = "default_roughness")]
    pub roughness: f32,
    #[serde(default)]
    pub metallic: f32,
    #[serde(default)]
    pub material_override: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_texture: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material_features: Option<Box<RenderMaterialFeatures>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<Box<engine_model::SurfaceDefinition>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub render_pipeline: Option<Box<engine_model::RenderPipeline>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_texture: Option<Box<engine_model::ViewTexture>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub light: Option<Box<RenderLight>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub light2d: Option<Box<engine_model::Light2dDefinition>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub light2d_environment: Option<Box<engine_model::Light2dEnvironment>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub light2d_receiver: Option<Box<engine_model::Light2dReceiver>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub light2d_occluder: Option<engine_model::Light2dOccluder>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lod: Option<engine_model::LodDefinition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh_lod: Option<Box<engine_model::MeshLodDefinition>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pixel_snap: Option<Box<engine_model::PixelSnap>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dither_fade: Option<engine_model::DitherFade>,
    /// Exact composed column-major matrix; TRS fields are inspection conveniences.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub world_matrix: Option<[[f32; 4]; 4]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sprite: Option<Box<Sprite>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tilemap: Option<Box<Tilemap>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera2d: Option<Box<Camera2d>>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct GameEvent {
    pub tick: u64,
    pub kind: String,
    pub entity_id: String,
    pub other_id: Option<String>,
    pub message: String,
}
/// Opt-in observation of one scheduled system. Declared access is advisory;
/// events are attributed at emission, but arbitrary component writes have no causal claim.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SystemTrace {
    pub system: String,
    pub tick: u64,
    pub events: Vec<GameEvent>,
    pub events_dropped: usize,
    pub declared_reads: Vec<String>,
    pub declared_writes: Vec<String>,
    pub fault: Option<String>,
    /// Selected value observations around this callback, outside saved state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watched: Option<SystemWatchTrace>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct InputState {
    pub actions: BTreeMap<String, f32>,
    /// Ordered, bounded device messages. Plugins validate their own payloads at
    /// a fixed-tick boundary; hosts never mutate authoritative components.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<InputMessage>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct InputMessage {
    pub channel: String,
    pub entity: String,
    pub payload: Value,
}
/// Built-in opt-in resource name for checkpointing previous-tick non-zero action values.
pub const PREVIOUS_ACTIONS: &str = "engine.previous_actions@1";

/// Checkpointed previous-tick non-zero action values for edge detection across restores.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PreviousActions {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub actions: BTreeMap<String, f32>,
}

fn validate_previous_actions(value: &PreviousActions) -> Result<(), String> {
    const SAFE: f64 = 9_007_199_254_740_991.0;
    if value.actions.len() > 128
        || value.actions.iter().any(|(k, v)| {
            k.is_empty() || k.len() > 96 || !v.is_finite() || *v == 0. || f64::from(*v).abs() > SAFE
        })
    {
        return Err(
            "Previous actions must contain at most 128 bounded non-zero finite values".into(),
        );
    }
    Ok(())
}

impl InputState {
    pub fn action(&self, name: &str) -> f32 {
        self.actions.get(name).copied().unwrap_or(0.)
    }
    /// Rising-edge helper against a prior tick's action map:
    /// `self.action(name) > 0.5 && previous <= 0.5`.
    pub fn pressed_since(&self, previous: &BTreeMap<String, f32>, name: &str) -> bool {
        self.action(name) > 0.5 && previous.get(name).copied().unwrap_or(0.) <= 0.5
    }
    /// Falling-edge helper against a prior tick's action map:
    /// `self.action(name) <= 0.5 && previous > 0.5`.
    pub fn released_since(&self, previous: &BTreeMap<String, f32>, name: &str) -> bool {
        self.action(name) <= 0.5 && previous.get(name).copied().unwrap_or(0.) > 0.5
    }
    pub fn validate(&self) -> Result<(), String> {
        const SAFE: f64 = 9_007_199_254_740_991.0;
        if self.messages.len() > 32 {
            return Err("Input admits at most 32 ordered messages per tick".into());
        }
        let mut bytes = 0;
        for message in &self.messages {
            if message.channel.is_empty()
                || message.channel.len() > 96
                || message.channel.chars().any(char::is_control)
                || !engine_model::is_canonical_uuid(&message.entity)
            {
                return Err(
                    "Input messages need bounded channels and canonical entity UUIDs".into(),
                );
            }
            validate_wire_numbers(&message.payload)?;
            bytes += canonical_hash::json_byte_len(&message.payload)?;
            if bytes > 64 * 1024 {
                return Err("Input message payloads exceed 64 KiB".into());
            }
        }
        if self.actions.len() > 128
            || self.actions.iter().any(|(k, v)| {
                k.is_empty() || k.len() > 96 || !v.is_finite() || f64::from(*v).abs() > SAFE
            })
        {
            Err("Input actions must be finite wire-safe numbers; at most 128 named actions.".into())
        } else if canonical_hash::json_byte_len(self)? > 64 * 1024 {
            Err("Input envelope exceeds 64 KiB".into())
        } else {
            Ok(())
        }
    }
    /// Validate envelope bounds plus per-action ranges against `registered`, falling
    /// back to `[-1, 1]` for unregistered action names.
    pub fn validate_with_actions(
        &self,
        registered: &BTreeMap<String, ActionDescriptor>,
    ) -> Result<(), String> {
        self.validate()?;
        for (name, value) in &self.actions {
            if let Some(action) = registered.get(name) {
                if *value < action.minimum || *value > action.maximum {
                    return Err(format!(
                        "Input action {name} is outside its registered range"
                    ));
                }
            } else if value.abs() > 1. {
                return Err(format!(
                    "Input action {name} is outside its default range [-1,1]"
                ));
            }
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ActionDescriptor {
    pub description: String,
    pub minimum: f32,
    pub maximum: f32,
    pub default: f32,
}
#[derive(Clone, Debug)]
pub struct TickContext {
    pub tick: u64,
    pub dt: f32,
    pub input: InputState,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SystemDescriptor {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_context: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub processing: Option<processing::SystemProcessing>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    pub name: String,
    pub before: Vec<String>,
    pub after: Vec<String>,
    pub reads: Vec<String>,
    pub writes: Vec<String>,
}
impl SystemDescriptor {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            input_context: None,
            processing: None,
            owner: None,
            before: vec![],
            after: vec![],
            reads: vec![],
            writes: vec![],
        }
    }
    pub fn after(mut self, name: impl Into<String>) -> Self {
        self.after.push(name.into());
        self
    }
    pub fn before(mut self, name: impl Into<String>) -> Self {
        self.before.push(name.into());
        self
    }
    pub fn reads(mut self, name: impl Into<String>) -> Self {
        self.reads.push(name.into());
        self
    }
    pub fn writes(mut self, name: impl Into<String>) -> Self {
        self.writes.push(name.into());
        self
    }
}
pub type SystemFn = fn(&mut EngineWorld, &TickContext) -> Result<(), String>;
pub type WorldValidator = fn(&EngineWorld) -> Result<(), String>;
/// Read-only projection of typed feature state into ordinary render entities.
pub type PresentationModifier = fn(&EngineWorld, &mut [RenderEntity]) -> Result<(), String>;
type ResourceValidator = Arc<dyn Fn(&dyn Any) -> Result<(), String> + Send + Sync>;
type MessageBoundary = fn(&mut EngineWorld) -> Result<(), String>;
pub trait Plugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String>;
}

/// Trusted single-pass checked JSON encoder for a built-in component type.
/// Output and wire-number errors must match `serde_json::to_value` followed by
/// `validate_wire_numbers` identically.
#[doc(hidden)]
pub trait CheckedComponentEncoder: Component {
    fn encode_checked(&self, name: &str) -> Result<Value, String>;

    /// Whether `encode_checked` produces the exact same canonical JSON as derived `Serialize`
    /// on eligible values. Defaults to `false` (replacing the checked encoder revokes
    /// `enable_runtime_component_hash`); override to `true` to preserve streaming hash opt-in.
    fn matches_serde_hash() -> bool {
        false
    }
}

#[derive(Clone)]
struct ComponentBinding {
    ty: TypeId,
    normalize: fn(Value) -> Result<Value, String>,
    insert: fn(&mut EcsWorld, Entity, Value) -> Result<(), String>,
    copy: fn(&EcsWorld, Entity, &mut EcsWorld, Entity),
    encode: fn(&EcsWorld, Entity) -> Result<Option<Value>, String>,
    encode_checked: fn(&EcsWorld, Entity, &str) -> Result<Option<Value>, String>,
    check_wire: fn(&EcsWorld, Entity, &str) -> Result<(), String>,
    read: for<'world> fn(&'world EcsWorld, Entity) -> Option<&'world (dyn Any + Sync)>,
    read_ref:
        for<'world> fn(bevy_ecs::world::EntityRef<'world>) -> Option<&'world (dyn Any + Sync)>,
    runtime_eligible: Option<RuntimeComponentBinding>,
    trusted_decode: bool,
}

#[inline]
pub(crate) fn is_valid_builtin_transform(t: &Transform) -> bool {
    let [tx, ty, tz] = [
        f64::from(t.translation[0]),
        f64::from(t.translation[1]),
        f64::from(t.translation[2]),
    ];
    let [sx, sy, sz] = [
        f64::from(t.scale[0]),
        f64::from(t.scale[1]),
        f64::from(t.scale[2]),
    ];
    let [rx, ry, rz, rw] = [
        f64::from(t.rotation[0]),
        f64::from(t.rotation[1]),
        f64::from(t.rotation[2]),
        f64::from(t.rotation[3]),
    ];
    let norm_sq = ((rx * rx + ry * ry) + rz * rz) + rw * rw;
    (-100_000.0..=100_000.0).contains(&tx)
        && (-100_000.0..=100_000.0).contains(&ty)
        && (-100_000.0..=100_000.0).contains(&tz)
        && (0.001..=1000.0).contains(&sx)
        && (0.001..=1000.0).contains(&sy)
        && (0.001..=1000.0).contains(&sz)
        && (norm_sq - 1.0).abs() <= 0.001
}

#[inline]
pub(crate) fn is_valid_builtin_sprite<'a>(
    s: &'a Sprite,
    last_valid_texture: &mut Option<&'a str>,
) -> bool {
    let [r, g, b, a] = s.tint;
    let [w, h] = s.size;
    let [ax, ay] = s.anchor;
    let [u0, v0, u1, v1] = s.uv_rect;
    let tex_str = s.texture.as_str();
    let tex_ok = last_valid_texture.is_some_and(|prev| prev == tex_str)
        || engine_model::is_lowercase_sha256(tex_str);
    if tex_ok
        && (0.0..=engine_model::MAX_SPRITE_TINT_RGB).contains(&r)
        && (0.0..=engine_model::MAX_SPRITE_TINT_RGB).contains(&g)
        && (0.0..=engine_model::MAX_SPRITE_TINT_RGB).contains(&b)
        && (0.0..=1.0).contains(&a)
        && (-32768..=32767).contains(&s.layer)
        && (s.filter == "nearest" || (!s.pixel_scale && s.filter == "linear"))
        && (0.001..=1000.0).contains(&w)
        && (0.001..=1000.0).contains(&h)
        && (0.0..=1.0).contains(&ax)
        && (0.0..=1.0).contains(&ay)
        && (0.0..=1.0).contains(&u0)
        && (0.0..=1.0).contains(&v0)
        && (0.0..=1.0).contains(&u1)
        && (0.0..=1.0).contains(&v1)
        && u0 < u1
        && v0 < v1
    {
        *last_valid_texture = Some(tex_str);
        true
    } else {
        false
    }
}

#[inline]
pub(crate) fn is_valid_builtin_shape(s: &Shape) -> bool {
    let [r, g, b] = s.color;
    matches!(
        s.kind.as_str(),
        "box" | "sphere" | "capsule" | "cylinder" | "ring"
    ) && (0.0..=1.0).contains(&r)
        && (0.0..=1.0).contains(&g)
        && (0.0..=1.0).contains(&b)
}

#[inline]
pub(crate) fn is_valid_builtin_surface<'a>(
    s: &'a Surface,
    last_valid_program: &mut Option<&'a str>,
) -> bool {
    let program = s.0.program.as_str();
    let program_ok = last_valid_program.is_some_and(|prev| prev == program)
        || engine_model::is_lowercase_sha256(program);
    if !program_ok || s.0.parameters.len() > engine_model::MAX_SURFACE_PARAMETERS {
        return false;
    }
    let valid_scalar = |v: &serde_json::Value| {
        v.as_f64()
            .is_some_and(|f| f.is_finite() && f.abs() <= 10_000.0)
    };
    for (name, value) in &s.0.parameters {
        let bytes = name.as_bytes();
        if bytes.is_empty()
            || bytes.len() > 32
            || !bytes[0].is_ascii_alphabetic()
            || !bytes
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
        {
            return false;
        }
        let value_ok = valid_scalar(value)
            || value
                .as_array()
                .is_some_and(|a| (2..=4).contains(&a.len()) && a.iter().all(valid_scalar));
        if !value_ok {
            return false;
        }
    }
    *last_valid_program = Some(program);
    true
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FastLiveKind {
    Generic,
    BuiltinTransform,
    BuiltinShape,
    BuiltinSprite,
    BuiltinSurface,
    BuiltinPresentation,
}

#[derive(Clone)]
struct RuntimeComponentBinding {
    registration: engine_model::RuntimeComponentRegistration,
    eligible: RuntimeComponentEligibility,
    hash: Option<canonical_hash::state::ComponentWriter>,
    fast_kind: FastLiveKind,
}
type RuntimeComponentEligibility = Arc<dyn Fn(&dyn Any) -> bool + Send + Sync>;

/// Scene resources are rebuilt on entry. Session resources explicitly opt into
/// carrying portable, typed domain state between independently constructed worlds.
/// Session scope does not make scene-local entity IDs or backend handles portable.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResourceScope {
    #[default]
    Scene,
    Session,
}

#[derive(Clone)]
pub(crate) struct RuntimeResourceHash {
    pub(crate) eligible: RuntimeComponentEligibility,
    pub(crate) writer: canonical_hash::state::ResourceWriter,
}

type ResourceCheckedEncoder = fn(&dyn Any, &str) -> Result<Value, String>;

#[derive(Clone)]
pub(crate) struct ResourceBinding {
    ty: TypeId,
    scope: ResourceScope,
    descriptor: Value,
    initial: Arc<dyn Fn() -> Box<dyn Any + Send + Sync> + Send + Sync>,
    clone: fn(&dyn Any) -> Box<dyn Any + Send + Sync>,
    decode: fn(&Value) -> Result<Box<dyn Any + Send + Sync>, String>,
    encode: fn(&dyn Any) -> Result<Value, String>,
    encode_checked: Option<ResourceCheckedEncoder>,
    validate: ResourceValidator,
    pub(crate) hash: Option<RuntimeResourceHash>,
}

impl ResourceBinding {
    pub(crate) fn encode_checked(&self, name: &str, resource: &dyn Any) -> Result<Value, String> {
        if let Some(fast) = self.encode_checked {
            return fast(resource, name);
        }
        let value = (self.encode)(resource)?;
        validate_wire_numbers(&value).map_err(|error| format!("Resource {name}: {error}"))?;
        // Reject non-roundtrippable serde output, such as an unguarded NaN
        // encoded as null for a required floating-point field.
        (self.decode)(&value)?;
        Ok(value)
    }
}

#[derive(Clone)]
struct Registry {
    atomic_commands: Option<atomic_commands::AtomicRegistry>,
    runtime_jobs: Option<jobs::JobRegistry>,
    value_modifiers: Option<value_modifiers::ValueRegistry>,
    message_boundaries: Vec<MessageBoundary>,
    scope_message_cancellations: Vec<scopes::MessageCancellation>,
    scope_message_references: Vec<scopes::MessageReferences>,
    application_identity: Option<String>,
    model: ComponentRegistry,
    components: BTreeMap<String, ComponentBinding>,
    reuse_restore_projection: bool,
    resources: BTreeMap<String, ResourceBinding>,
    // Derived lookup indexes only. Catalogs, snapshots and callbacks retain the
    // ordered name maps; a Rust type can have exactly one registered name.
    component_names_by_type: BTreeMap<TypeId, String>,
    resource_names_by_type: BTreeMap<TypeId, String>,
    actions: BTreeMap<String, ActionDescriptor>,
    presentation_modifiers: BTreeMap<String, on_demand_presentation::ScopedModifier>,
    progress: Option<progress::ProgressContract>,
    durable_sections: Vec<progress::DurableSection>,
    component_clocks: BTreeMap<String, ClockFields>,
    resource_clocks: BTreeMap<String, ClockFields>,
    extensions: BTreeMap<String, extensions::ExtensionBinding>,
    internal_hooks: BTreeMap<TypeId, Arc<dyn Any + Send + Sync>>,
    big_numbers: bool,
    host_channels: host_channels::HostChannels,
}
#[derive(Clone)]
struct RegisteredSystem {
    descriptor: SystemDescriptor,
    run: system_access::SystemRunner,
    access: Option<Arc<system_access::AccessIndex>>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct EntityState {
    pub label: String,
    pub parent: Option<String>,
    pub components: BTreeMap<String, Value>,
}
struct EntityMeta {
    label: String,
    parent: Option<String>,
    entity: Entity,
    canonical_uuid: bool,
    label_valid: bool,
}

fn is_valid_label(label: &str) -> bool {
    let mut diagnostics = Vec::new();
    engine_model::validate_label(label, "", &mut diagnostics);
    diagnostics.is_empty()
}

/// Borrowed single-lookup view of a live entity for zero-lookup multi-component reads.
#[derive(Clone, Copy)]
pub struct EntityView<'a> {
    world: &'a EngineWorld,
    id: &'a str,
    meta: &'a EntityMeta,
    entity_ref: bevy_ecs::world::EntityRef<'a>,
}

impl<'a> EntityView<'a> {
    #[inline]
    pub fn id(&self) -> &'a str {
        self.id
    }
    #[inline]
    pub fn label(&self) -> &'a str {
        self.meta.label.as_str()
    }
    #[inline]
    pub fn parent(&self) -> Option<&'a str> {
        self.meta.parent.as_deref()
    }
    #[inline]
    pub fn get<T: Component>(&self) -> Option<&'a T> {
        self.entity_ref.get::<T>()
    }
    #[inline]
    pub fn is_active(&self) -> bool {
        if !self.world.has_activation_overrides() {
            return true;
        }
        self.world.cached_entity_active(self.id)
    }
    /// Incarnation generation of this live entity without re-looking up the entity map.
    #[inline]
    pub fn generation(&self) -> u64 {
        self.world.entity_generation_live(self.id)
    }
}

/// Fast deterministic 64-bit hasher for internal O(1) point-lookup maps (`entity_index`,
/// `presentation_entity_versions`, hierarchy caches). Never iterated for deterministic output.
#[derive(Clone, Copy, Default)]
pub(crate) struct FastStrBuildHasher;

pub(crate) struct FastStrHasher(u64);

impl std::hash::BuildHasher for FastStrBuildHasher {
    type Hasher = FastStrHasher;
    #[inline]
    fn build_hasher(&self) -> Self::Hasher {
        FastStrHasher(0)
    }
}

impl std::hash::Hasher for FastStrHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        const K: u64 = 0x517c_c1b7_2722_0a95;
        let mut hash = self.0;
        let (chunks, remainder) = bytes.as_chunks::<8>();
        for &chunk in chunks {
            let word = u64::from_le_bytes(chunk);
            hash = (hash.rotate_left(5) ^ word).wrapping_mul(K);
        }
        for &b in remainder {
            hash = (hash.rotate_left(5) ^ u64::from(b)).wrapping_mul(K);
        }
        self.0 = hash;
    }
    #[inline]
    fn write_u8(&mut self, i: u8) {
        const K: u64 = 0x517c_c1b7_2722_0a95;
        self.0 = (self.0.rotate_left(5) ^ u64::from(i)).wrapping_mul(K);
    }
    #[inline]
    fn write_u32(&mut self, i: u32) {
        const K: u64 = 0x517c_c1b7_2722_0a95;
        self.0 = (self.0.rotate_left(5) ^ u64::from(i)).wrapping_mul(K);
    }
    #[inline]
    fn write_u64(&mut self, i: u64) {
        const K: u64 = 0x517c_c1b7_2722_0a95;
        self.0 = (self.0.rotate_left(5) ^ i).wrapping_mul(K);
    }
    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.write_u64(i as u64);
    }
}

pub(crate) type FastMap<K, V> = std::collections::HashMap<K, V, FastStrBuildHasher>;
pub(crate) type FastSet<K> = std::collections::HashSet<K, FastStrBuildHasher>;

pub struct EngineWorld {
    pub(crate) derived_identity: Arc<()>,
    hierarchy: std::sync::Mutex<hierarchy::Hierarchy>,
    scene_codecs_scratch: std::sync::Mutex<scene_projection::SceneCodecsScratch>,
    typed_query_cache: typed_queries::QueryCache,
    restore_projection: entity_lifecycle::RestoreProjection,
    ecs: EcsWorld,
    entities: BTreeMap<String, EntityMeta>,
    /// O(1) point-lookup index kept strictly in sync with `entities`; never iterated for
    /// deterministic output (ordered traversal always uses `entities`).
    entity_index: FastMap<String, Entity>,
    resources: BTreeMap<String, Box<dyn Any + Send + Sync>>,
    registry: Arc<Registry>,
    scene_id: String,
    scene_label: String,
    tick: u64,
    seed: u64,
    events: Vec<GameEvent>,
    events_emitted: u64,
    // Debug observations are ephemeral and never participate in checkpoints or gameplay.
    trace_events: Option<Vec<GameEvent>>,
    trace_events_dropped: usize,
    pub(crate) causal_recorder: Option<causal_trace::ActiveCausalRecorder>,
    // Presentation-only discontinuities invalidate host interpolation history.
    presentation_epoch: u64,
    presentation_reset_epoch: u64,
    presentation_entity_versions: FastMap<String, u64>,
    // Values and resources written since the previous step boundary (never state).
    tick_dirty: tick_dirty::TickDirty,
    // Cached membership of CHANGE_TRACKING in `self.resources` (invariant per world).
    change_tracking_enabled: bool,
    // Non-zero action values from the previous gameplay tick (mirrors `PreviousActions`
    // resource when `enable_action_edges()` is enabled).
    previous_actions: BTreeMap<String, f32>,
}
impl EngineWorld {
    fn from_scene(scene: Scene, seed: u64, registry: Arc<Registry>) -> Result<Self, String> {
        let errors = {
            #[cfg(all(test, not(target_arch = "wasm32")))]
            let _staging_phase = entity_lifecycle::staging_bench::enter(
                entity_lifecycle::staging_bench::Phase::ModelValidation,
            );
            scene.validate_with_registry(&registry.model)
        };
        if !errors.is_empty() {
            return Err(serde_json::to_string(&errors).unwrap());
        }
        #[cfg(all(test, not(target_arch = "wasm32")))]
        let staging_setup = entity_lifecycle::staging_bench::enter(
            entity_lifecycle::staging_bench::Phase::WorldSetup,
        );
        let mut ecs = EcsWorld::new();
        let tick_dirty = tick_dirty::TickDirty::new(&mut ecs);
        let change_tracking_enabled = registry
            .resources
            .contains_key(change_tracking::CHANGE_TRACKING);
        let mut world = Self {
            derived_identity: Arc::new(()),
            hierarchy: hierarchy::new_hierarchy(),
            scene_codecs_scratch: std::sync::Mutex::new(
                scene_projection::SceneCodecsScratch::default(),
            ),
            typed_query_cache: typed_queries::QueryCache::default(),
            restore_projection: Default::default(),
            ecs,
            entities: BTreeMap::new(),
            entity_index: FastMap::with_capacity_and_hasher(
                scene.entities.len(),
                FastStrBuildHasher,
            ),
            resources: registry
                .resources
                .iter()
                .map(|(name, b)| (name.clone(), (b.initial)()))
                .collect(),
            registry,
            scene_id: scene.id,
            scene_label: scene.label,
            tick: 0,
            seed,
            events: vec![],
            events_emitted: 0,
            trace_events: None,
            trace_events_dropped: 0,
            causal_recorder: None,
            presentation_epoch: 0,
            presentation_reset_epoch: 0,
            presentation_entity_versions: FastMap::default(),
            tick_dirty,
            change_tracking_enabled,
            previous_actions: BTreeMap::new(),
        };
        #[cfg(all(test, not(target_arch = "wasm32")))]
        drop(staging_setup);
        #[cfg(all(test, not(target_arch = "wasm32")))]
        let staging_decode = entity_lifecycle::staging_bench::enter(
            entity_lifecycle::staging_bench::Phase::EntityDecoding,
        );
        for (id, entity) in scene.entities {
            world.insert_entity(&id, entity)?;
        }
        #[cfg(all(test, not(target_arch = "wasm32")))]
        drop(staging_decode);
        #[cfg(all(test, not(target_arch = "wasm32")))]
        let _staging_hierarchy = entity_lifecycle::staging_bench::enter(
            entity_lifecycle::staging_bench::Phase::HierarchySetup,
        );
        world.rebuild_hierarchy();
        Ok(world)
    }
    fn insert_entity(&mut self, id: &str, definition: EntityDef) -> Result<(), String> {
        let entity = self
            .ecs
            .spawn(typed_queries::RuntimeEntityId(Arc::from(id)))
            .id();
        let inserted = (|| {
            for (name, value) in definition.components {
                let binding = self
                    .registry
                    .components
                    .get(&name)
                    .ok_or_else(|| format!("No runtime codec for component {name}"))?;
                (binding.insert)(&mut self.ecs, entity, value)?;
            }
            Ok::<(), String>(())
        })();
        if let Err(error) = inserted {
            self.ecs.despawn(entity);
            return Err(error);
        }
        let label_valid = is_valid_label(&definition.label);
        self.entities.insert(
            id.into(),
            EntityMeta {
                label: definition.label,
                parent: definition.parent,
                entity,
                canonical_uuid: engine_model::is_canonical_uuid(id),
                label_valid,
            },
        );
        self.entity_index.insert(id.into(), entity);
        Ok(())
    }
    /// Copy selected entities from `self.ecs` into `dst_ecs` / `dst_entities` / `dst_entity_index`
    /// using an `ArchetypeId`-indexed table of `ComponentBinding::copy` hooks
    /// (zero JSON encode/decode).
    fn copy_entities_into(
        &self,
        dst_ecs: &mut EcsWorld,
        dst_entities: &mut BTreeMap<String, EntityMeta>,
        dst_entity_index: &mut FastMap<String, Entity>,
        skip: impl Fn(&str) -> bool,
    ) {
        let mut copy_codecs = Vec::with_capacity(
            self.registry
                .components
                .len()
                .min(self.ecs.components().len()),
        );
        for binding in self.registry.components.values() {
            let Some(comp_id) = self.ecs.components().get_id(binding.ty) else {
                continue;
            };
            copy_codecs.push((comp_id, binding.copy));
        }
        let archetype_count = self.ecs.archetypes().len();
        let mut arch_ranges: Vec<Option<(usize, usize)>> = vec![None; archetype_count];
        let mut arch_copiers: Vec<fn(&EcsWorld, Entity, &mut EcsWorld, Entity)> =
            Vec::with_capacity(copy_codecs.len().saturating_mul(2));
        for (id, meta) in &self.entities {
            if skip(id) {
                continue;
            }
            let src_entity = self.ecs.entity(meta.entity);
            let archetype = src_entity.archetype();
            let arch_idx = archetype.id().index();
            let (start, end) = *arch_ranges[arch_idx].get_or_insert_with(|| {
                let s = arch_copiers.len();
                for &(comp_id, copy_fn) in &copy_codecs {
                    if archetype.contains(comp_id) {
                        arch_copiers.push(copy_fn);
                    }
                }
                (s, arch_copiers.len())
            });
            let dst_entity = dst_ecs
                .spawn(typed_queries::RuntimeEntityId(Arc::from(id.as_str())))
                .id();
            for &copy_fn in &arch_copiers[start..end] {
                copy_fn(&self.ecs, meta.entity, dst_ecs, dst_entity);
            }
            dst_entities.insert(
                id.clone(),
                EntityMeta {
                    label: meta.label.clone(),
                    parent: meta.parent.clone(),
                    entity: dst_entity,
                    canonical_uuid: meta.canonical_uuid,
                    label_valid: meta.label_valid,
                },
            );
            dst_entity_index.insert(id.clone(), dst_entity);
        }
    }
    /// Clone this live world directly in Rust memory without JSON round-trip.
    fn clone_live(&self) -> Self {
        let mut ecs = EcsWorld::new();
        let tick_dirty = tick_dirty::TickDirty::new(&mut ecs);
        let mut entities = BTreeMap::new();
        let mut entity_index =
            FastMap::with_capacity_and_hasher(self.entities.len(), FastStrBuildHasher);
        self.copy_entities_into(&mut ecs, &mut entities, &mut entity_index, |_| false);
        let resources = self
            .registry
            .resources
            .iter()
            .map(|(name, binding)| (name.clone(), (binding.clone)(self.resources[name].as_ref())))
            .collect();
        let mut cloned = Self {
            derived_identity: Arc::new(()),
            hierarchy: hierarchy::new_hierarchy(),
            scene_codecs_scratch: std::sync::Mutex::new(
                scene_projection::SceneCodecsScratch::default(),
            ),
            typed_query_cache: typed_queries::QueryCache::default(),
            restore_projection: Default::default(),
            ecs,
            entities,
            entity_index,
            resources,
            registry: self.registry.clone(),
            scene_id: self.scene_id.clone(),
            scene_label: self.scene_label.clone(),
            tick: self.tick,
            seed: self.seed,
            events: self.events.clone(),
            events_emitted: self.events_emitted,
            trace_events: None,
            trace_events_dropped: 0,
            causal_recorder: None,
            presentation_epoch: self.presentation_epoch.wrapping_add(1),
            presentation_reset_epoch: self.presentation_reset_epoch.wrapping_add(1),
            presentation_entity_versions: FastMap::default(),
            tick_dirty,
            change_tracking_enabled: self.change_tracking_enabled,
            previous_actions: self.previous_actions.clone(),
        };
        cloned.rebuild_hierarchy();
        cloned
    }
    /// Build a private staged world for `prepare_entity_batch` by copying
    /// untouched entities directly from `self.ecs` and decoding only `replace`
    /// and `spawn` entities. Skips unused resource initialization and hierarchy
    /// rebuild because `commit_entity_batch` only consumes `ecs` and `entities`.
    pub(crate) fn stage_copied_world(
        &self,
        removed: &BTreeSet<String>,
        replace: BTreeMap<String, EntityDef>,
        spawn: BTreeMap<String, EntityDef>,
    ) -> Result<Self, String> {
        #[cfg(all(test, not(target_arch = "wasm32")))]
        let staging_setup = entity_lifecycle::staging_bench::enter(
            entity_lifecycle::staging_bench::Phase::WorldSetup,
        );
        let mut ecs = EcsWorld::new();
        let tick_dirty = tick_dirty::TickDirty::new(&mut ecs);
        let mut entities = BTreeMap::new();
        let mut entity_index = FastMap::with_capacity_and_hasher(
            self.entities
                .len()
                .saturating_sub(removed.len())
                .saturating_add(spawn.len()),
            FastStrBuildHasher,
        );
        #[cfg(all(test, not(target_arch = "wasm32")))]
        drop(staging_setup);
        #[cfg(all(test, not(target_arch = "wasm32")))]
        let staging_decode = entity_lifecycle::staging_bench::enter(
            entity_lifecycle::staging_bench::Phase::EntityDecoding,
        );
        self.copy_entities_into(&mut ecs, &mut entities, &mut entity_index, |id| {
            removed.contains(id) || replace.contains_key(id)
        });
        let mut staged = Self {
            derived_identity: Arc::new(()),
            hierarchy: hierarchy::new_hierarchy(),
            scene_codecs_scratch: std::sync::Mutex::new(
                scene_projection::SceneCodecsScratch::default(),
            ),
            typed_query_cache: typed_queries::QueryCache::default(),
            restore_projection: Default::default(),
            ecs,
            entities,
            entity_index,
            resources: BTreeMap::new(),
            registry: self.registry.clone(),
            scene_id: self.scene_id.clone(),
            scene_label: self.scene_label.clone(),
            tick: 0,
            seed: self.seed,
            events: Vec::new(),
            events_emitted: 0,
            trace_events: None,
            trace_events_dropped: 0,
            causal_recorder: None,
            presentation_epoch: 0,
            presentation_reset_epoch: 0,
            presentation_entity_versions: FastMap::default(),
            tick_dirty,
            change_tracking_enabled: self.change_tracking_enabled,
            previous_actions: BTreeMap::new(),
        };
        for (id, definition) in replace {
            staged.insert_entity(&id, definition)?;
        }
        for (id, definition) in spawn {
            staged.insert_entity(&id, definition)?;
        }
        #[cfg(all(test, not(target_arch = "wasm32")))]
        drop(staging_decode);
        Ok(staged)
    }
    pub(crate) fn encode_entity(&self, id: &str, check_wire: bool) -> Result<EntityDef, String> {
        let meta = self.entities.get(id).ok_or("Unknown entity")?;
        let entity = self.ecs.entity(meta.entity);
        let archetype = entity.archetype();
        let mut components = BTreeMap::new();
        for (name, binding) in &self.registry.components {
            let Some(comp_id) = self.ecs.components().get_id(binding.ty) else {
                continue;
            };
            if !archetype.contains(comp_id) {
                continue;
            }
            let encoded = if check_wire {
                (binding.encode_checked)(&self.ecs, meta.entity, name)?
            } else {
                (binding.encode)(&self.ecs, meta.entity)?
            };
            if let Some(value) = encoded {
                components.insert(name.clone(), value);
            }
        }
        Ok(EntityDef {
            label: meta.label.clone(),
            parent: meta.parent.clone(),
            components,
        })
    }
    pub fn ids(&self) -> Vec<String> {
        self.entities.keys().cloned().collect()
    }
    /// Reusable-buffer variant of [`Self::ids`], preserving `out`'s outer and
    /// inner `String` capacities across steady-state calls in ascending UUID order.
    pub fn ids_into(&self, out: &mut Vec<String>) {
        let mut written = 0usize;
        for id in self.entities.keys() {
            if written < out.len() {
                let slot = &mut out[written];
                slot.clear();
                slot.push_str(id);
            } else {
                out.push(id.clone());
            }
            written += 1;
        }
        out.truncate(written);
    }
    /// Read-only authored registry for runtime fragment preparation. The live
    /// registry cannot be changed after the application's schedule is built.
    pub fn model_registry(&self) -> &ComponentRegistry {
        &self.registry.model
    }
    /// Whether this ECS world has ever registered component type `T`.
    /// When `false`, no live entity currently holds `T`.
    #[inline]
    pub fn has_component_type<T: Component>(&self) -> bool {
        self.ecs.components().get_id(TypeId::of::<T>()).is_some()
    }
    /// Whether any `Activation` override has ever been registered in this ECS world.
    #[inline]
    pub fn has_activation_overrides(&self) -> bool {
        self.has_component_type::<activation::Activation>()
    }
    /// Resolve a single-lookup read-only view of a live entity.
    #[inline]
    pub fn entity_view(&self, id: &str) -> Option<EntityView<'_>> {
        let (key, meta) = self.entities.get_key_value(id)?;
        Some(EntityView {
            world: self,
            id: key.as_str(),
            meta,
            entity_ref: self.ecs.entity(meta.entity),
        })
    }
    /// Allocation-free, stable UUID order iteration yielding a single-lookup
    /// `EntityView` alongside component `T`, eliminating repeated `entities` map
    /// lookups when reading multiple sibling components per entity.
    pub fn iter_views_with<T: Component>(&self) -> impl Iterator<Item = (EntityView<'_>, &T)> {
        let entities = self
            .ecs
            .components()
            .get_id(TypeId::of::<T>())
            .map(|_| self.entities.iter())
            .unwrap_or_default();
        entities.filter_map(|(id, meta)| {
            let entity_ref = self.ecs.entity(meta.entity);
            let value = entity_ref.get::<T>()?;
            Some((
                EntityView {
                    world: self,
                    id: id.as_str(),
                    meta,
                    entity_ref,
                },
                value,
            ))
        })
    }
    /// Allocation-free, stable UUID order. Collect IDs first if the caller needs
    /// to mutate this world; the iterator intentionally retains a shared borrow.
    pub fn iter<T: Component>(&self) -> impl Iterator<Item = (&str, &T)> {
        // Bevy registers a component when it first enters this world. For a
        // dormant type there is no matching UUID, even in a populated world.
        let entities = self
            .ecs
            .components()
            .get_id(TypeId::of::<T>())
            .map(|_| self.entities.iter())
            .unwrap_or_default();
        entities.filter_map(|(id, meta)| {
            self.ecs
                .get::<T>(meta.entity)
                .map(|value| (id.as_str(), value))
        })
    }
    /// Read two components together without allocating or cloning UUIDs.
    pub fn iter_pair<A: Component, B: Component>(&self) -> impl Iterator<Item = (&str, &A, &B)> {
        let present = self.ecs.components().get_id(TypeId::of::<A>()).is_some()
            && self.ecs.components().get_id(TypeId::of::<B>()).is_some();
        present
            .then(|| self.entities.iter())
            .into_iter()
            .flatten()
            .filter_map(|(id, meta)| {
                Some((
                    id.as_str(),
                    self.ecs.get::<A>(meta.entity)?,
                    self.ecs.get::<B>(meta.entity)?,
                ))
            })
    }
    pub fn query<T: Component>(&self) -> Vec<String> {
        self.iter::<T>().map(|(id, _)| id.to_owned()).collect()
    }
    /// Reusable-buffer variant of [`Self::query`], preserving `out`'s outer and
    /// inner `String` capacities across steady-state calls in ascending UUID order.
    pub fn query_into<T: Component>(&self, out: &mut Vec<String>) {
        let mut written = 0usize;
        for (id, _) in self.iter::<T>() {
            if written < out.len() {
                let slot = &mut out[written];
                slot.clear();
                slot.push_str(id);
            } else {
                out.push(id.to_owned());
            }
            written += 1;
        }
        out.truncate(written);
    }
    #[inline]
    pub fn contains(&self, id: &str) -> bool {
        self.entity_index.contains_key(id)
    }
    #[cfg(test)]
    pub(crate) fn assert_entity_index_in_sync(&self) {
        assert_eq!(self.entity_index.len(), self.entities.len());
        for (id, meta) in &self.entities {
            assert_eq!(
                self.entity_index.get(id.as_str()).copied(),
                Some(meta.entity),
                "entity_index desynced for {id}"
            );
        }
    }
    pub fn presentation_epoch(&self) -> u64 {
        self.presentation_epoch
    }
    /// Global pose discontinuities (teleport/load), distinct from local topology changes.
    /// Presentation observations only; neither value participates in checkpoints.
    pub fn presentation_reset_epoch(&self) -> u64 {
        self.presentation_reset_epoch
    }
    pub fn presentation_entity_version(&self, id: &str) -> Option<u64> {
        self.contains(id).then(|| {
            self.presentation_entity_versions
                .get(id)
                .copied()
                .unwrap_or(0)
        })
    }
    pub(crate) fn mark_presentation_structure_change(
        &mut self,
        ids: impl IntoIterator<Item = String>,
    ) {
        self.presentation_epoch = self.presentation_epoch.wrapping_add(1);
        self.presentation_entity_versions
            .retain(|id, _| self.entity_index.contains_key(id));
        for id in ids {
            if self.contains(&id) {
                self.presentation_entity_versions
                    .insert(id.clone(), self.presentation_epoch);
            }
            self.tick_dirty.mark_structural([id]);
        }
    }
    pub fn scene_id(&self) -> &str {
        &self.scene_id
    }
    /// Call after a teleport or other discontinuous pose change. Hosts snap to
    /// the new pose; this presentation hint never affects saves or state hashes.
    /// Successful topology changes already invalidate history automatically.
    pub fn mark_presentation_discontinuity(&mut self) {
        self.presentation_epoch = self.presentation_epoch.wrapping_add(1);
        self.presentation_reset_epoch = self.presentation_reset_epoch.wrapping_add(1);
    }
    pub fn label(&self, id: &str) -> Option<&str> {
        self.entities.get(id).map(|m| m.label.as_str())
    }
    /// Returns the number of currently live entities in this world.
    #[inline]
    pub fn entity_count(&self) -> usize {
        self.entities.len()
    }
    /// Returns `true` only while an opt-in [`Engine::step_causal`] pass is recording.
    #[inline]
    pub fn is_causal_recording(&self) -> bool {
        self.causal_recorder.is_some()
    }
    /// Record a per-entity script execution when opt-in causal recording is active.
    pub fn record_script_execution(&mut self, execution: CausalScriptExecution) {
        if let Some(rec) = &mut self.causal_recorder {
            rec.script_executions.push(execution);
        }
    }
    /// Read a targeted RFC 6901 snapshot pointer directly from live world state.
    pub fn read_snapshot_pointer(&self, pointer: &str) -> Result<Option<Value>, String> {
        causal_trace::read_snapshot_pointer(self, pointer)
    }
    pub fn parent(&self, id: &str) -> Option<&str> {
        self.entities.get(id).and_then(|m| m.parent.as_deref())
    }
    pub fn get<T: Component>(&self, id: &str) -> Option<&T> {
        // Dormant feature types need no UUID lookup. Bevy's membership registry
        // is authoritative across insertion, restoration and entity recycling.
        self.ecs.components().get_id(TypeId::of::<T>())?;
        let entity = *self.entity_index.get(id)?;
        self.ecs.get::<T>(entity)
    }
    pub fn get_mut<T: Component<Mutability = Mutable>>(&mut self, id: &str) -> Option<&mut T> {
        self.ecs.components().get_id(TypeId::of::<T>())?;
        let entity = *self.entity_index.get(id)?;
        let need_invalidate =
            Self::is_hierarchy_component::<T>() && !self.hierarchy_cache_is_empty();
        let track = self.change_tracking_enabled();
        if need_invalidate || track {
            self.ecs.get::<T>(entity)?;
            if need_invalidate {
                self.invalidate_hierarchy_component_for::<T>(id, entity);
            }
            if track
                && let Some(name) = self
                    .registry
                    .component_names_by_type
                    .get(&TypeId::of::<T>())
                    .cloned()
            {
                self.record_component_change(
                    id,
                    &name,
                    change_tracking::ChangeKind::ComponentChanged {
                        component: name.clone(),
                    },
                );
            }
        }
        self.ecs.get_mut::<T>(entity).map(|v| v.into_inner())
    }
    /// Returns true if entity `id` currently holds the registered component `name`.
    pub fn has_component_named(&self, id: &str, name: &str) -> bool {
        let Some(binding) = self.registry.components.get(name) else {
            return false;
        };
        let Some(&entity) = self.entity_index.get(id) else {
            return false;
        };
        (binding.read)(&self.ecs, entity).is_some()
    }
    /// Read one component from the current entity using the scene's checked wire codec.
    ///
    /// A registered component absent from an existing entity returns `None`. An
    /// encoded JSON null is `Some(Value::Null)`. Unknown names and IDs are errors.
    /// This observes only the requested value and does not validate or hash the world.
    pub fn component_json(&self, id: &str, name: &str) -> Result<Option<Value>, String> {
        let binding = self
            .registry
            .components
            .get(name)
            .ok_or_else(|| format!("Unknown component {name}"))?;
        let entity = *self
            .entity_index
            .get(id)
            .ok_or_else(|| format!("Unknown entity {id}"))?;
        (binding.encode_checked)(&self.ecs, entity, name)
    }

    /// Read a batch of `(entity_id, component_name)` pairs using the exact same wire-checked
    /// encoder as `component_json`, returning `Ok(None)` for absent components on live entities.
    pub fn checked_components_batch(
        &self,
        requests: &[(&str, &str)],
    ) -> Result<Vec<Option<Value>>, String> {
        let mut results = Vec::with_capacity(requests.len());
        let mut last_entity: Option<(&str, Entity)> = None;
        let mut last_binding: Option<(&str, &ComponentBinding)> = None;
        for &(id, name) in requests {
            let binding = match last_binding {
                Some((cached_name, cached_binding)) if cached_name == name => cached_binding,
                _ => {
                    let found = self
                        .registry
                        .components
                        .get(name)
                        .ok_or_else(|| format!("Unknown component {name}"))?;
                    last_binding = Some((name, found));
                    found
                }
            };
            let entity = match last_entity {
                Some((cached_id, cached_entity)) if cached_id == id => cached_entity,
                _ => {
                    let entity = *self
                        .entity_index
                        .get(id)
                        .ok_or_else(|| format!("Unknown entity {id}"))?;
                    last_entity = Some((id, entity));
                    entity
                }
            };
            results.push((binding.encode_checked)(&self.ecs, entity, name)?);
        }
        Ok(results)
    }

    fn resource_binding(&self, name: &str) -> Result<(&ResourceBinding, &dyn Any), String> {
        let binding = self
            .registry
            .resources
            .get(name)
            .ok_or_else(|| format!("Unknown resource {name}"))?;
        let resource = self
            .resources
            .get(name)
            .ok_or_else(|| format!("Missing resource {name}"))?;
        Ok((binding, resource.as_ref()))
    }

    /// Serialize one registered resource for local use without checking its wire format.
    pub fn resource_json(&self, name: &str) -> Result<Value, String> {
        let (binding, resource) = self.resource_binding(name)?;
        (binding.encode)(resource)
    }

    /// Read one resource with the same numeric and decode checks as a snapshot.
    /// This runs no semantic validators and reads no other resources or components.
    pub fn checked_resource_json(&self, name: &str) -> Result<Value, String> {
        let (binding, resource) = self.resource_binding(name)?;
        binding.encode_checked(name, resource)
    }

    /// Encode only one declared resource scope, avoiding unrelated backend state.
    /// Transfer rejects invalid or nonroundtrippable values before candidate work.
    pub fn resource_values_with_scope(
        &self,
        scope: ResourceScope,
    ) -> Result<BTreeMap<String, Value>, String> {
        self.registry
            .resources
            .iter()
            .filter(|(_, binding)| binding.scope == scope)
            .map(|(name, binding)| {
                let resource = self.resources[name].as_ref();
                (binding.validate)(resource)
                    .map_err(|error| format!("Resource {name}: {error}"))?;
                let value = binding.encode_checked(name, resource)?;
                Ok((name.clone(), value))
            })
            .collect()
    }
    pub fn has_action(&self, name: &str) -> bool {
        self.registry.actions.contains_key(name)
    }
    pub fn resource<T: 'static>(&self) -> Option<&T> {
        let name = self
            .registry
            .resource_names_by_type
            .get(&TypeId::of::<T>())?;
        self.resources.get(name)?.downcast_ref()
    }
    pub fn resource_mut<T: 'static>(&mut self) -> Option<&mut T> {
        let name = self
            .registry
            .resource_names_by_type
            .get(&TypeId::of::<T>())?;
        self.tick_dirty.touch_resource(TypeId::of::<T>());
        if self.change_tracking_enabled() {
            let name = name.clone();
            self.record_resource_change(&name);
            return self.resources.get_mut(&name)?.downcast_mut();
        }
        self.resources.get_mut(name)?.downcast_mut()
    }
    pub fn tick(&self) -> u64 {
        self.tick
    }
    /// Borrow the opt-in `engine.sprite_batches@1` resource if registered.
    pub fn sprite_batches(&self) -> Option<&SpriteBatches2d> {
        self.resource::<SpriteBatches2d>()
    }
    /// Mutably borrow the opt-in `engine.sprite_batches@1` resource if registered.
    pub fn sprite_batches_mut(&mut self) -> Option<&mut SpriteBatches2d> {
        self.resource_mut::<SpriteBatches2d>()
    }
    pub fn seed(&self) -> u64 {
        self.seed
    }
    /// Non-zero action values admitted on the previous gameplay tick (empty on tick 0).
    pub fn previous_actions(&self) -> &BTreeMap<String, f32> {
        if let Some(saved) = self.resource::<PreviousActions>() {
            &saved.actions
        } else {
            &self.previous_actions
        }
    }
    /// Previous gameplay tick's value for `name` (`0.0` if absent or on tick 0).
    pub fn previous_action(&self, name: &str) -> f32 {
        self.previous_actions().get(name).copied().unwrap_or(0.)
    }
    /// Rising-edge check: `input.action(name) > 0.5 && self.previous_action(name) <= 0.5`.
    pub fn action_pressed(&self, input: &InputState, name: &str) -> bool {
        input.pressed_since(self.previous_actions(), name)
    }
    /// Falling-edge check: `input.action(name) <= 0.5 && self.previous_action(name) > 0.5`.
    pub fn action_released(&self, input: &InputState, name: &str) -> bool {
        input.released_since(self.previous_actions(), name)
    }
    pub(crate) fn record_previous_actions(&mut self, actions: &BTreeMap<String, f32>) {
        let next: BTreeMap<String, f32> = actions
            .iter()
            .filter(|(_, value)| **value != 0.)
            .map(|(name, value)| (name.clone(), *value))
            .collect();
        if let Some(saved) = self.resource::<PreviousActions>() {
            if saved.actions != next {
                self.resource_mut::<PreviousActions>().unwrap().actions = next;
            }
        } else {
            self.previous_actions = next;
        }
    }
    pub fn insert<T: Component<Mutability = Mutable> + Serialize>(
        &mut self,
        id: &str,
        value: T,
    ) -> Result<(), String> {
        let name = self
            .registry
            .component_names_by_type
            .get(&TypeId::of::<T>())
            .ok_or("Unregistered component Rust type")?;
        let errors = if self.registry.model.can_validate_typed_component::<T>(name) {
            match canonical_hash::check_insert_wire(&value)? {
                canonical_hash::InsertWireStatus::Clean => {
                    if let Some(errors) = self.registry.model.validate_typed_component(name, &value)
                    {
                        errors
                    } else {
                        let encoded = serde_json::to_value(&value).map_err(|e| e.to_string())?;
                        self.registry.model.validate_component(name, &encoded)
                    }
                }
                canonical_hash::InsertWireStatus::NeedsJsonFallback => {
                    let encoded = serde_json::to_value(&value).map_err(|e| e.to_string())?;
                    self.registry.model.validate_component(name, &encoded)
                }
            }
        } else {
            let encoded = serde_json::to_value(&value).map_err(|e| e.to_string())?;
            self.registry.model.validate_component(name, &encoded)
        };
        if !errors.is_empty() {
            return Err(serde_json::to_string(&errors).unwrap());
        }
        let entity = *self.entity_index.get(id).ok_or("Unknown entity")?;
        let tracked_change = self
            .change_tracking_enabled()
            .then(|| (name.clone(), self.ecs.get::<T>(entity).is_some()));
        self.ecs.entity_mut(entity).insert(value);
        self.invalidate_hierarchy_component_for::<T>(id, entity);
        if let Some((name, existed)) = tracked_change {
            let change = if existed {
                change_tracking::ChangeKind::ComponentChanged {
                    component: name.clone(),
                }
            } else {
                change_tracking::ChangeKind::ComponentAdded {
                    component: name.clone(),
                }
            };
            self.record_component_change(id, &name, change);
        }
        Ok(())
    }
    /// Remove one registered typed component without despawning its entity.
    /// As with insert, systems may coordinate several edits before the engine
    /// validates the complete world at the tick/admission boundary. Callers must
    /// also release dependent subsystem authority and update required bindings.
    /// Returns false for an absent component; unknown entities/types are errors.
    pub fn remove_component<T: Component>(&mut self, id: &str) -> Result<bool, String> {
        if !self
            .registry
            .component_names_by_type
            .contains_key(&TypeId::of::<T>())
        {
            return Err("Unregistered component Rust type".into());
        }
        let entity = *self.entity_index.get(id).ok_or("Unknown entity")?;
        if self.ecs.get::<T>(entity).is_none() {
            return Ok(false);
        }
        let tracked_name = self
            .change_tracking_enabled()
            .then(|| self.registry.component_names_by_type[&TypeId::of::<T>()].clone());
        self.ecs.entity_mut(entity).remove::<T>();
        self.invalidate_hierarchy_component_for::<T>(id, entity);
        if let Some(name) = tracked_name {
            self.record_component_change(
                id,
                &name,
                change_tracking::ChangeKind::ComponentRemoved {
                    component: name.clone(),
                },
            );
        }
        self.mark_presentation_structure_change([id.to_owned()]);
        Ok(true)
    }
    pub fn spawn(&mut self, id: &str, entity: EntityDef) -> Result<(), String> {
        self.spawn_batch(BTreeMap::from([(id.to_owned(), entity)]))
    }
    /// Spawn a mutually referencing group, validating its final combined scene.
    /// Existing entities cannot be replaced. If any runtime codec fails, all
    /// entities inserted by this call are removed; existing entities, resources
    /// and events remain unchanged. This cannot undo external effects in custom
    /// Deserialize implementations, which must be pure like other codecs.
    pub fn spawn_batch(&mut self, entities: BTreeMap<String, EntityDef>) -> Result<(), String> {
        // A no-op must not serialize unrelated entities or invalidate history.
        // Normal tick validation still checks any earlier gameplay writes.
        if entities.is_empty() {
            return Ok(());
        }
        if entities.keys().any(|id| self.entity_index.contains_key(id)) {
            return Err("Entity ID already exists".into());
        }
        let entities = if self.validate_spawn_candidate(&entities)? {
            entities
        } else {
            let live_names = self.overlay_live_components(entities.values());
            let (mut candidate, live) = self.project_untouched_entities(
                &BTreeSet::new(),
                &BTreeMap::new(),
                live_names.as_ref(),
            )?;
            let incoming_ids: Vec<String> = entities.keys().cloned().collect();
            candidate.entities.extend(entities);
            let errors = if live.is_empty() {
                candidate.validate_with_registry(&self.registry.model)
            } else {
                candidate.validate_runtime_projection(&self.registry.model, &live)
            };
            if !errors.is_empty() {
                return Err(serde_json::to_string(&errors).unwrap());
            }
            let mut recovered = BTreeMap::new();
            for id in incoming_ids {
                recovered.insert(
                    id.clone(),
                    candidate.entities.remove(&id).expect("Incoming entity"),
                );
            }
            recovered
        };
        let generation = if entities.is_empty() {
            None
        } else {
            Some(self.next_generation()?)
        };
        let mut inserted = Vec::with_capacity(entities.len());
        for (id, definition) in entities {
            if let Err(error) = self.insert_entity(&id, definition) {
                for id in inserted {
                    self.entity_index.remove(&id);
                    if let Some(meta) = self.entities.remove(&id) {
                        self.ecs.despawn(meta.entity);
                    }
                }
                return Err(error);
            }
            inserted.push(id);
        }
        if let Some(generation) = generation {
            self.attach_hierarchy(inserted.iter().cloned());
            self.record_spawn(&inserted, generation);
            for id in &inserted {
                self.record_entity_added(id);
            }
            // Invalidate only after commit: a failed batch must retain the live
            // world's history. IDs alone cannot detect same-tick replacements.
            self.mark_presentation_structure_change(inserted);
        }
        Ok(())
    }
    /// Validate incoming spawn definitions against the live world without cloning
    /// or JSON-serializing untouched entities when possible.
    pub(crate) fn validate_spawn_definitions(
        &self,
        incoming: &BTreeMap<String, EntityDef>,
    ) -> Result<(), String> {
        if self.validate_spawn_candidate(incoming)? {
            return Ok(());
        }
        let live_names = self.overlay_live_components(incoming.values());
        let (mut scene, live) = self.project_untouched_entities(
            &BTreeSet::new(),
            &BTreeMap::new(),
            live_names.as_ref(),
        )?;
        scene.entities.extend(incoming.clone());
        let errors = if live.is_empty() {
            scene.validate_with_registry(&self.registry.model)
        } else {
            scene.validate_runtime_projection(&self.registry.model, &live)
        };
        if !errors.is_empty() {
            return Err(serde_json::to_string(&errors).unwrap());
        }
        Ok(())
    }
    /// Zero-`Scene` fast path for validating a spawn batch when no scene validators
    /// are active and all present existing components are live-validated. Returns
    /// `Ok(false)` on any diagnostic, active scene validator, or ineligible value
    /// so the caller falls back to the full projection with exact error ordering.
    fn validate_spawn_candidate(
        &self,
        incoming: &BTreeMap<String, EntityDef>,
    ) -> Result<bool, String> {
        if self.entities.len() + incoming.len() > engine_model::MAX_ENTITIES {
            return Ok(false);
        }
        let (present_codecs, mut present) = self.present_codecs_and_names();
        for def in incoming.values() {
            present.extend(def.components.keys().map(String::as_str));
        }
        let live_names = self.registry.model.runtime_validation_components(&present);
        let Some(direct_codecs) = self.direct_live_codecs(&present_codecs, &present, &live_names)
        else {
            return Ok(false);
        };
        let check_incoming_surface_owners = present.contains("engine.surface@1");
        let mut any_incoming_parent = false;
        for (id, def) in incoming {
            if !engine_model::is_canonical_uuid(id)
                || id == &self.scene_id
                || !is_valid_label(&def.label)
                || def.components.len() > engine_model::MAX_COMPONENTS_PER_ENTITY
            {
                return Ok(false);
            }
            if check_incoming_surface_owners
                && def.components.contains_key("engine.surface@1")
                && !world_validation::SURFACE_SUPPORTED_GEOMETRY
                    .iter()
                    .any(|name| def.components.contains_key(*name))
            {
                return Ok(false);
            }
            if let Some(parent) = &def.parent {
                any_incoming_parent = true;
                if !engine_model::is_canonical_uuid(parent)
                    || (!self.entity_index.contains_key(parent) && !incoming.contains_key(parent))
                {
                    return Ok(false);
                }
            }
            let mut asset_components = 0usize;
            for (comp_name, value) in &def.components {
                if self
                    .registry
                    .model
                    .component_has_asset_references(comp_name)
                {
                    asset_components += 1;
                    if asset_components >= 2 {
                        return Ok(false);
                    }
                }
                if !self
                    .registry
                    .model
                    .validate_component(comp_name, value)
                    .is_empty()
                {
                    return Ok(false);
                }
                if self
                    .registry
                    .model
                    .component_requires(comp_name)
                    .iter()
                    .any(|req| !def.components.contains_key(req))
                {
                    return Ok(false);
                }
            }
        }
        if any_incoming_parent {
            let mut seen = Vec::new();
            for (start, def) in incoming {
                if def.parent.is_none() {
                    continue;
                }
                seen.clear();
                let mut current = Some(start.as_str());
                while let Some(id) = current {
                    if seen.contains(&id) {
                        return Ok(false);
                    }
                    seen.push(id);
                    // Once we leave `incoming` into `self.entities`, a cycle cannot
                    // re-enter `incoming` because `validate_direct_live_filtered`
                    // verifies no existing entity has a dangling parent outside `self.entities`.
                    current = incoming.get(id).and_then(|e| e.parent.as_deref());
                }
            }
        }
        Ok(self
            .validate_direct_live_filtered(&direct_codecs, |_| false, None, true)?
            .is_some())
    }
    /// Checked in-place despawn fast path for closed subtrees with no replacements
    /// (e.g., `return_entity_pool`). Skips cloning the entire `EcsWorld` when no
    /// scene validator is active and surviving entities pass direct live validation.
    pub(crate) fn try_despawn_checked_in_place(
        &mut self,
        removed: &BTreeSet<String>,
    ) -> Result<bool, String> {
        let relationship_deletion = self.prepare_relationship_deletion(removed)?;
        let (present_codecs, present) = self.present_codecs_and_names();
        let live_names = self.registry.model.runtime_validation_components(&present);
        let Some(direct_codecs) = self.direct_live_codecs(&present_codecs, &present, &live_names)
        else {
            return Ok(false);
        };
        if self
            .validate_direct_live_filtered(&direct_codecs, |id| removed.contains(id), None, true)?
            .is_none()
        {
            return Ok(false);
        }
        self.check_surviving_references_in_place(removed, &present_codecs)?;
        for id in removed {
            self.record_entity_removed(id);
        }
        self.detach_hierarchy(removed.iter().cloned());
        self.record_despawn(removed);
        for id in removed {
            self.entity_index.remove(id);
            let meta = self.entities.remove(id).unwrap();
            self.ecs.despawn(meta.entity);
        }
        self.commit_relationship_deletion(relationship_deletion);
        self.mark_presentation_structure_change(removed.iter().cloned());
        Ok(true)
    }
    fn check_surviving_references_in_place(
        &self,
        removed: &BTreeSet<String>,
        present_codecs: &[(bevy_ecs::component::ComponentId, &String, &ComponentBinding)],
    ) -> Result<(), String> {
        let ref_codecs: Vec<_> = present_codecs
            .iter()
            .copied()
            .filter(|(_, name, _)| self.registry.model.component_has_entity_references(name))
            .collect();
        if ref_codecs.is_empty() {
            return Ok(());
        }
        let mut arch_ranges: Vec<Option<(usize, usize)>> = vec![None; self.ecs.archetypes().len()];
        let mut arch_codecs = Vec::with_capacity(ref_codecs.len());
        let mut refs = Vec::new();
        for (owner, meta) in &self.entities {
            if removed.contains(owner) {
                continue;
            }
            let entity_ref = self.ecs.entity(meta.entity);
            let archetype = entity_ref.archetype();
            let (start, end) = *arch_ranges[archetype.id().index()].get_or_insert_with(|| {
                let s = arch_codecs.len();
                for (idx, &(comp_id, _, _)) in ref_codecs.iter().enumerate() {
                    if archetype.contains(comp_id) {
                        arch_codecs.push(idx);
                    }
                }
                (s, arch_codecs.len())
            });
            if start == end {
                continue;
            }
            refs.clear();
            let mut budget = 65536usize;
            for &idx in &arch_codecs[start..end] {
                let (_, name, binding) = ref_codecs[idx];
                if let Some(value) = (binding.encode_checked)(&self.ecs, meta.entity, name)? {
                    self.registry
                        .model
                        .component_entity_references_into(name, &value, &mut refs, &mut budget)
                        .map_err(|e| serde_json::to_string(&e).unwrap())?;
                }
            }
            for reference in &refs {
                if removed.contains(&reference.entity_id)
                    && !self
                        .registry
                        .model
                        .retain_entity_reference_on_delete(reference)
                {
                    return Err(format!(
                        "Surviving reference from {owner} component {} at {} to removed entity {}; repair explicitly in the batch",
                        reference.component, reference.pointer, reference.entity_id
                    ));
                }
            }
        }
        Ok(())
    }
    /// Despawn a complete subtree, returning IDs in stable order.
    pub fn despawn(&mut self, id: &str) -> Result<Vec<String>, String> {
        if !self.contains(id) {
            return Err("Unknown entity".into());
        }
        if !self.has_children(id) {
            let relationship_deletion = self.prepare_relationship_deletion_one(id)?;
            self.record_entity_removed(id);
            self.detach_hierarchy_one(id);
            self.record_despawn_one(id);
            self.entity_index.remove(id);
            let meta = self.entities.remove(id).unwrap();
            self.ecs.despawn(meta.entity);
            self.commit_relationship_deletion(relationship_deletion);
            let owned = id.to_owned();
            self.mark_presentation_structure_change([owned.clone()]);
            return Ok(vec![owned]);
        }
        let removed = self.subtree_ids(&BTreeSet::from([id.to_owned()]));
        let relationship_deletion = self.prepare_relationship_deletion(&removed)?;
        for id in &removed {
            self.record_entity_removed(id);
        }
        self.detach_hierarchy(removed.iter().cloned());
        self.record_despawn(&removed);
        for id in &removed {
            self.entity_index.remove(id);
            let meta = self.entities.remove(id).unwrap();
            self.ecs.despawn(meta.entity);
        }
        self.commit_relationship_deletion(relationship_deletion);
        // Presentation versions only cover live ids; the dirty set also keeps despawned ids.
        self.mark_presentation_structure_change(removed.iter().cloned());
        Ok(removed.into_iter().collect())
    }
    /// Reparent while retaining the local transform. Reject dangling references and cycles.
    pub fn set_parent(&mut self, id: &str, parent: Option<&str>) -> Result<(), String> {
        if !self.entity_index.contains_key(id) {
            return Err("Unknown entity".into());
        }
        let fast_valid = {
            let (present_codecs, present) = self.present_codecs_and_names();
            let live_names = self.registry.model.runtime_validation_components(&present);
            if let Some(direct_codecs) =
                self.direct_live_codecs(&present_codecs, &present, &live_names)
            {
                self.validate_direct_live_filtered(
                    &direct_codecs,
                    |_| false,
                    Some((id, parent)),
                    true,
                )?
                .is_some()
            } else {
                false
            }
        };
        if !fast_valid {
            let live_names = self.overlay_live_components(std::iter::empty());
            let (mut candidate, live) = self.project_untouched_entities(
                &BTreeSet::new(),
                &BTreeMap::new(),
                live_names.as_ref(),
            )?;
            candidate
                .entities
                .get_mut(id)
                .ok_or("Unknown entity")?
                .parent = parent.map(str::to_owned);
            let errors = if live.is_empty() {
                candidate.validate_with_registry(&self.registry.model)
            } else {
                candidate.validate_runtime_projection(&self.registry.model, &live)
            };
            if !errors.is_empty() {
                return Err(serde_json::to_string(&errors).unwrap());
            }
        }
        if self.parent(id) != parent {
            self.detach_hierarchy_one(id);
            self.entities.get_mut(id).unwrap().parent = parent.map(str::to_owned);
            self.attach_hierarchy([id.to_owned()]);
            self.record_entity_change(id, change_tracking::ChangeKind::ParentChanged);
            self.invalidate_world_transform(id);
            // An away-and-back reparent in one tick also breaks pose continuity.
            self.mark_presentation_structure_change([id.to_owned()]);
        }
        Ok(())
    }
    pub fn emit(&mut self, kind: &str, entity_id: &str, other_id: Option<&str>, message: &str) {
        if self.events.len() == 256 {
            self.events.remove(0);
        }
        let event = GameEvent {
            tick: self.tick,
            kind: kind.into(),
            entity_id: entity_id.into(),
            other_id: other_id.map(str::to_owned),
            message: message.into(),
        };
        if let Some(observed) = &mut self.trace_events {
            if observed.len() < 256 {
                observed.push(event.clone());
            } else {
                self.trace_events_dropped += 1;
            }
        }
        self.events.push(event);
        self.events_emitted = self.events_emitted.saturating_add(1);
    }
    pub fn events(&self) -> &[GameEvent] {
        &self.events
    }
    pub fn world_matrix(&self, id: &str) -> Result<Mat4, String> {
        self.cached_world_matrix(id)
    }
    /// Decomposed world transform for inspection. Use world_matrix for exact geometry.
    /// These values also appear in serialized presentation, so the workspace
    /// pins glam's scalar/libm path across native and Wasm. Do not normalize or
    /// round the result to hide differences between arithmetic implementations.
    pub fn world_transform(&self, id: &str) -> Result<Transform, String> {
        Self::decompose_world_matrix(id, self.world_matrix(id)?)
    }
    fn decompose_world_matrix(id: &str, matrix: Mat4) -> Result<Transform, String> {
        let (s, r, t) = matrix.to_scale_rotation_translation();
        if !s.is_finite() || !r.is_finite() || !t.is_finite() {
            return Err(format!("Entity {id} has a non-finite world transform"));
        }
        Ok(Transform {
            translation: t.to_array(),
            rotation: r.to_array(),
            scale: s.to_array(),
        })
    }
    /// The complete presentation: every row, then every modifier in name order. Engines
    /// publish the same bytes incrementally (`Engine::presentation_ref`, CONT-5).
    pub fn presentation(&self) -> Result<Vec<RenderEntity>, String> {
        let mut entities = self.base_presentation_rows()?;
        let _ = self.run_presentation_modifiers(&mut entities, |_, _| true)?;
        Ok(entities)
    }
    /// Every row before any modifier, in id order.
    pub(crate) fn base_presentation_rows(&self) -> Result<Vec<RenderEntity>, String> {
        const PARALLEL_PRESENTATION_THRESHOLD: usize = 512;
        const PARALLEL_PRESENTATION_MIN_CHUNK: usize = 64;

        if self.entities.len() >= PARALLEL_PRESENTATION_THRESHOLD && parallel::worker_count() > 1 {
            let entries: Vec<(&String, &EntityMeta)> = self.entities.iter().collect();
            let chunks: Vec<Result<Vec<RenderEntity>, String>> =
                parallel::map_chunks(entries.len(), PARALLEL_PRESENTATION_MIN_CHUNK, |range| {
                    let mut rows = Vec::with_capacity(range.len());
                    for &(id, meta) in &entries[range] {
                        rows.push(self.presentation_row(id, meta)?);
                    }
                    Ok(rows)
                });
            let mut out = Vec::with_capacity(entries.len());
            for chunk in chunks {
                out.extend(chunk?);
            }
            return Ok(out);
        }
        self.entities
            .iter()
            .map(|(id, meta)| self.presentation_row(id, meta))
            .collect()
    }
    /// Root-entity fast path for presentation transform calculation: skips
    /// `Mutex<Hierarchy>`, chain allocation, and `cache.matrices` churn completely,
    /// and skips `to_scale_rotation_translation()` when rotation and scale are identity.
    pub(crate) fn root_presentation_transform(
        &self,
        id: &str,
        entity: Entity,
    ) -> Result<(Transform, [[f32; 4]; 4]), String> {
        let Some(t) = self.ecs.get::<Transform>(entity) else {
            return Ok((Transform::default(), Mat4::IDENTITY.to_cols_array_2d()));
        };
        if t.rotation == [0.0, 0.0, 0.0, 1.0] && t.scale == [1.0, 1.0, 1.0] {
            let [tx, ty, tz] = t.translation;
            if !tx.is_finite() || !ty.is_finite() || !tz.is_finite() {
                return Err(format!("Entity {id} has a non-finite world matrix"));
            }
            // Canonicalize -0.0 to +0.0 to match `Mat4::IDENTITY * Mat4::from_scale_rotation_translation(...)`
            // bit-for-bit on every lane.
            let translation = [
                if tx == 0.0 { 0.0 } else { tx },
                if ty == 0.0 { 0.0 } else { ty },
                if tz == 0.0 { 0.0 } else { tz },
            ];
            let world_matrix = [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [translation[0], translation[1], translation[2], 1.0],
            ];
            return Ok((
                Transform {
                    translation,
                    rotation: [0.0, 0.0, 0.0, 1.0],
                    scale: [1.0, 1.0, 1.0],
                },
                world_matrix,
            ));
        }
        let matrix = Mat4::IDENTITY
            * Mat4::from_scale_rotation_translation(
                Vec3::from_array(t.scale),
                Quat::from_array(t.rotation),
                Vec3::from_array(t.translation),
            );
        if !matrix.is_finite() {
            return Err(format!("Entity {id} has a non-finite world matrix"));
        }
        let transform = Self::decompose_world_matrix(id, matrix)?;
        Ok((transform, matrix.to_cols_array_2d()))
    }
    /// Root-entity fast path that avoids touching cached `RenderEntity` rows on the hot path,
    /// resolving the entity ID string lazily from `RuntimeEntityId` only on error.
    pub(crate) fn root_presentation_transform_entity(
        &self,
        entity: Entity,
    ) -> Result<(Transform, [[f32; 4]; 4]), String> {
        let Some(t) = self.ecs.get::<Transform>(entity) else {
            return Ok((Transform::default(), Mat4::IDENTITY.to_cols_array_2d()));
        };
        if t.rotation == [0.0, 0.0, 0.0, 1.0] && t.scale == [1.0, 1.0, 1.0] {
            let [tx, ty, tz] = t.translation;
            if !tx.is_finite() || !ty.is_finite() || !tz.is_finite() {
                let id = self
                    .ecs
                    .get::<typed_queries::RuntimeEntityId>(entity)
                    .map(|r| r.0.as_ref())
                    .unwrap_or("<unknown>");
                return Err(format!("Entity {id} has a non-finite world matrix"));
            }
            let translation = [
                if tx == 0.0 { 0.0 } else { tx },
                if ty == 0.0 { 0.0 } else { ty },
                if tz == 0.0 { 0.0 } else { tz },
            ];
            let world_matrix = [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [translation[0], translation[1], translation[2], 1.0],
            ];
            return Ok((
                Transform {
                    translation,
                    rotation: [0.0, 0.0, 0.0, 1.0],
                    scale: [1.0, 1.0, 1.0],
                },
                world_matrix,
            ));
        }
        let matrix = Mat4::IDENTITY
            * Mat4::from_scale_rotation_translation(
                Vec3::from_array(t.scale),
                Quat::from_array(t.rotation),
                Vec3::from_array(t.translation),
            );
        if !matrix.is_finite() {
            let id = self
                .ecs
                .get::<typed_queries::RuntimeEntityId>(entity)
                .map(|r| r.0.as_ref())
                .unwrap_or("<unknown>");
            return Err(format!("Entity {id} has a non-finite world matrix"));
        }
        let (s, r, tr) = matrix.to_scale_rotation_translation();
        if !s.is_finite() || !r.is_finite() || !tr.is_finite() {
            let id = self
                .ecs
                .get::<typed_queries::RuntimeEntityId>(entity)
                .map(|r| r.0.as_ref())
                .unwrap_or("<unknown>");
            return Err(format!("Entity {id} has a non-finite world transform"));
        }
        Ok((
            Transform {
                translation: tr.to_array(),
                rotation: r.to_array(),
                scale: s.to_array(),
            },
            matrix.to_cols_array_2d(),
        ))
    }
    /// Compute only the world matrix and decomposed transform for `id`, matching
    /// `presentation_row`'s exact transform calculation without reading or cloning
    /// any non-transform component.
    pub(crate) fn presentation_transform(
        &self,
        id: &str,
        meta: &EntityMeta,
    ) -> Result<(Transform, [[f32; 4]; 4]), String> {
        self.presentation_transform_for(id, meta.entity, meta.parent.is_some())
    }
    pub(crate) fn presentation_transform_for(
        &self,
        id: &str,
        entity: Entity,
        has_parent: bool,
    ) -> Result<(Transform, [[f32; 4]; 4]), String> {
        if !has_parent {
            return self.root_presentation_transform(id, entity);
        }
        let matrix = self.cached_world_matrix_for(id, entity)?;
        let transform = Self::decompose_world_matrix(id, matrix)?;
        Ok((transform, matrix.to_cols_array_2d()))
    }
    #[cfg(test)]
    pub(crate) fn scene_codecs_scratch_metrics(&self) -> [(usize, usize); 2] {
        self.scene_codecs_scratch.lock().unwrap().metrics()
    }
    /// Update an existing `RenderEntity` slot in-place, reusing `String` and `Box<T>`
    /// allocations across steady-state refreshes while producing bit-identical output
    /// to [`Self::presentation_row`].
    pub(crate) fn update_presentation_row_in_place(
        &self,
        id: &str,
        meta: &EntityMeta,
        dst: &mut RenderEntity,
    ) -> Result<(), String> {
        #[inline]
        fn update_opt_box<T: Clone>(slot: &mut Option<Box<T>>, src: Option<&T>) {
            match (slot.as_mut(), src) {
                (Some(existing), Some(val)) => existing.as_mut().clone_from(val),
                (None, Some(val)) => *slot = Some(Box::new(val.clone())),
                (Some(_), None) => *slot = None,
                (None, None) => {}
            }
        }
        #[inline]
        fn update_opt_string(slot: &mut Option<String>, src: Option<&String>) {
            match (slot.as_mut(), src) {
                (Some(existing), Some(val)) => existing.clone_from(val),
                (None, Some(val)) => *slot = Some(val.clone()),
                (Some(_), None) => *slot = None,
                (None, None) => {}
            }
        }
        let entity = self.ecs.entity(meta.entity);
        let (transform, world_matrix) = self.presentation_transform(id, meta)?;
        let skin = skin::presentation(self, id)?;
        let sprite_skin = sprite_skin2d::presentation(self, id)?;
        let shape = entity.get::<Shape>();
        let material = entity.get::<Material>();
        let mesh = entity.get::<Mesh>();

        dst.id.clear();
        dst.id.push_str(id);
        dst.label.clone_from(&meta.label);
        dst.kind.clear();
        dst.kind.push_str(shape.map_or("none", |s| s.kind.as_str()));
        dst.translation = transform.translation;
        dst.rotation = transform.rotation;
        dst.scale = transform.scale;
        dst.color = material
            .map(|m| m.color)
            .or_else(|| shape.map(|s| s.color))
            .unwrap_or([1.0; 3]);
        if let Some(p) = entity.get::<Presentation>() {
            dst.role.clone_from(&p.role);
            dst.active = p.active;
        } else {
            dst.role.clear();
            dst.role.push_str("object");
            dst.active = true;
        }
        update_opt_string(&mut dst.mesh_id, mesh.map(|m| &m.asset));
        update_opt_box(&mut dst.procedural_mesh, entity.get::<ProceduralMesh>());
        update_opt_box(
            &mut dst.instance_set,
            entity.get::<instances::InstanceSet>().map(|v| &v.0),
        );
        update_opt_box(
            &mut dst.instance_burst,
            entity.get::<instances::InstanceBurst>().map(|v| &v.0),
        );
        update_opt_box(
            &mut dst.gpu_particle_emitter,
            entity.get::<GpuParticleEmitter>().map(|v| &v.0),
        );
        update_opt_box(
            &mut dst.gpu_particle_state,
            entity.get::<GpuParticleState>().map(|v| &v.0),
        );
        update_opt_box(&mut dst.terrain, entity.get::<Terrain>().map(|t| &t.0));
        update_opt_box(&mut dst.decal, entity.get::<Decal>().map(|t| &t.0));
        update_opt_box(
            &mut dst.environment_lighting,
            entity.get::<EnvironmentLighting>().map(|t| &t.0),
        );
        update_opt_box(
            &mut dst.reflection_probe,
            entity.get::<ReflectionProbe>().map(|t| &t.0),
        );
        update_opt_box(&mut dst.lightmap, entity.get::<Lightmap>().map(|t| &t.0));
        update_opt_box(&mut dst.debug_draw, entity.get::<DebugDraw>().map(|t| &t.0));
        dst.mesh_node = mesh.and_then(|m| m.node_index);
        dst.skin = skin.map(Box::new);
        dst.sprite_skin = sprite_skin.map(Box::new);
        update_opt_box(&mut dst.morph_weights, entity.get::<MorphWeights>());
        dst.roughness = material.map_or(0.65, |m| m.roughness);
        dst.metallic = material.map_or(0., |m| m.metallic);
        dst.material_override = material.is_some();
        update_opt_string(
            &mut dst.color_texture,
            material.and_then(|m| m.color_texture.as_ref()),
        );
        dst.material_features = material.and_then(Material::features).map(Box::new);
        update_opt_box(&mut dst.surface, entity.get::<Surface>().map(|s| &s.0));
        update_opt_box(
            &mut dst.view_texture,
            entity.get::<ViewTexture>().map(|v| &v.0),
        );
        update_opt_box(
            &mut dst.render_pipeline,
            entity.get::<RenderPipeline>().map(|p| &p.0),
        );
        update_opt_box(&mut dst.light, entity.get::<Light>().map(|l| &l.0));
        update_opt_box(&mut dst.light2d, entity.get::<Light2d>().map(|v| &v.0));
        update_opt_box(
            &mut dst.light2d_environment,
            entity.get::<Light2dEnvironment>().map(|v| &v.0),
        );
        update_opt_box(
            &mut dst.light2d_receiver,
            entity.get::<Light2dReceiver>().map(|v| &v.0),
        );
        dst.light2d_occluder = entity.get::<Light2dOccluder>().map(|v| v.0.clone());
        dst.lod = entity.get::<Lod>().map(|lod| lod.0.clone());
        update_opt_box(&mut dst.mesh_lod, entity.get::<MeshLod>().map(|lod| &lod.0));
        update_opt_box(&mut dst.pixel_snap, entity.get::<PixelSnap>().map(|v| &v.0));
        dst.dither_fade = entity.get::<DitherFade>().map(|v| v.0);
        dst.world_matrix = Some(world_matrix);
        update_opt_box(&mut dst.sprite, entity.get::<Sprite>());
        update_opt_box(&mut dst.tilemap, entity.get::<Tilemap>());
        update_opt_box(&mut dst.camera2d, entity.get::<Camera2d>());
        Ok(())
    }
    /// One entity's row before any modifier: a pure function of its own components, its
    /// world matrix and its skin joints' or sprite bones' world matrices. The full build and
    /// the dirty-row step both call this, so their bytes cannot drift.
    fn presentation_row(&self, id: &str, meta: &EntityMeta) -> Result<RenderEntity, String> {
        // Resolve this immutable entity once. Reuse the exact composed
        // matrix for decomposition and geometry; never round or regroup
        // hierarchy multiplication to manufacture matching snapshots.
        let entity = self.ecs.entity(meta.entity);
        let (transform, world_matrix) = self.presentation_transform(id, meta)?;
        let shape = entity.get::<Shape>();
        let material = entity.get::<Material>();
        let presentation = entity.get::<Presentation>().cloned().unwrap_or_default();
        Ok(RenderEntity {
            id: id.to_owned(),
            label: meta.label.clone(),
            kind: shape
                .map(|s| s.kind.clone())
                .unwrap_or_else(|| "none".into()),
            translation: transform.translation,
            rotation: transform.rotation,
            scale: transform.scale,
            color: material
                .map(|m| m.color)
                .or_else(|| shape.map(|s| s.color))
                .unwrap_or([1.0; 3]),
            role: presentation.role,
            active: presentation.active,
            mesh_id: entity.get::<Mesh>().map(|m| m.asset.clone()),
            procedural_mesh: entity.get::<ProceduralMesh>().map(|v| Box::new(v.clone())),
            instance_set: entity
                .get::<instances::InstanceSet>()
                .map(|v| Box::new(v.0.clone())),
            instance_burst: entity
                .get::<instances::InstanceBurst>()
                .map(|v| Box::new(v.0.clone())),
            gpu_particle_emitter: entity
                .get::<GpuParticleEmitter>()
                .map(|v| Box::new(v.0.clone())),
            gpu_particle_state: entity
                .get::<GpuParticleState>()
                .map(|v| Box::new(v.0.clone())),
            terrain: entity.get::<Terrain>().map(|t| Box::new(t.0.clone())),
            decal: entity.get::<Decal>().map(|t| Box::new(t.0.clone())),
            environment_lighting: entity
                .get::<EnvironmentLighting>()
                .map(|t| Box::new(t.0.clone())),
            reflection_probe: entity
                .get::<ReflectionProbe>()
                .map(|t| Box::new(t.0.clone())),
            lightmap: entity.get::<Lightmap>().map(|t| Box::new(t.0.clone())),
            debug_draw: entity.get::<DebugDraw>().map(|t| Box::new(t.0.clone())),
            mesh_node: entity.get::<Mesh>().and_then(|m| m.node_index),
            skin: skin::presentation(self, id)?.map(Box::new),
            sprite_skin: sprite_skin2d::presentation(self, id)?.map(Box::new),
            morph_weights: entity.get::<MorphWeights>().map(|v| Box::new(v.clone())),
            roughness: material.map_or(0.65, |m| m.roughness),
            metallic: material.map_or(0., |m| m.metallic),
            material_override: material.is_some(),
            color_texture: material.and_then(|m| m.color_texture.clone()),
            material_features: material.and_then(Material::features).map(Box::new),
            surface: entity
                .get::<Surface>()
                .map(|surface| Box::new(surface.0.clone())),
            view_texture: entity
                .get::<ViewTexture>()
                .map(|binding| Box::new(binding.0.clone())),
            render_pipeline: entity
                .get::<RenderPipeline>()
                .map(|pipeline| Box::new(pipeline.0.clone())),
            light: entity.get::<Light>().map(|light| Box::new(light.0.clone())),
            light2d: entity.get::<Light2d>().map(|v| Box::new(v.0.clone())),
            light2d_environment: entity
                .get::<Light2dEnvironment>()
                .map(|v| Box::new(v.0.clone())),
            light2d_receiver: entity
                .get::<Light2dReceiver>()
                .map(|v| Box::new(v.0.clone())),
            light2d_occluder: entity.get::<Light2dOccluder>().map(|v| v.0.clone()),
            lod: entity.get::<Lod>().map(|lod| lod.0.clone()),
            mesh_lod: entity.get::<MeshLod>().map(|lod| Box::new(lod.0.clone())),
            pixel_snap: entity.get::<PixelSnap>().map(|v| Box::new(v.0.clone())),
            dither_fade: entity.get::<DitherFade>().map(|v| v.0),
            world_matrix: Some(world_matrix),
            sprite: entity.get::<Sprite>().map(|v| Box::new(v.clone())),
            tilemap: entity.get::<Tilemap>().map(|v| Box::new(v.clone())),
            camera2d: entity.get::<Camera2d>().map(|v| Box::new(v.clone())),
        })
    }
}

#[cfg(test)]
mod wire_numbers_tests;

#[cfg(test)]
mod runtime_validation_tests;

#[cfg(test)]
#[path = "validation_policy_tests.rs"]
mod validation_policy_tests;

#[cfg(test)]
#[path = "on_demand_presentation_tests.rs"]
mod on_demand_presentation_tests;

#[cfg(test)]
#[cfg(test)]
mod sprite_live_validation_tests;
