//! Generic fixed-tick engine kernel. Game behavior enters exclusively through plugins.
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
pub mod atomic_commands;
pub mod body_controls;
pub mod body_influences;
pub mod body_mass_properties;
pub mod body_motion_settings;
mod canonical_hash;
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FastLiveKind {
    Generic,
    BuiltinTransform,
    BuiltinSprite,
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
    big_numbers: bool,
    host_channels: host_channels::HostChannels,
}
#[derive(Clone)]
struct RegisteredSystem {
    descriptor: SystemDescriptor,
    run: system_access::SystemRunner,
    access: Option<Arc<system_access::AccessIndex>>,
}

/// Source identities explicitly bound by the selected application factory.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct CompiledApplicationIdentities {
    pub simulation: Option<String>,
    pub authoring: Option<String>,
}

#[derive(Clone)]
pub struct EngineBuilder {
    registry: Registry,
    // Authoring admission can change without changing executable simulation.
    // Keep this outside Registry: it must never enter checkpoint identity.
    authoring_identity: Option<String>,
    systems: Vec<RegisteredSystem>,
    startup: Vec<RegisteredSystem>,
    reconcile: Vec<RegisteredSystem>,
    restore_validators: Vec<WorldValidator>,
    restore_validator_names: BTreeMap<usize, &'static str>,
    // Host configuration like the validation policy: never catalog identity (EI-004).
    validation_watermarks: Vec<(String, ValidationWatermark)>,
}
impl Default for EngineBuilder {
    fn default() -> Self {
        Self::new()
    }
}
impl EngineBuilder {
    pub fn new() -> Self {
        let mut out = Self {
            registry: Registry {
                atomic_commands: None,
                runtime_jobs: None,
                value_modifiers: None,
                message_boundaries: vec![],
                scope_message_cancellations: vec![],
                scope_message_references: vec![],
                application_identity: None,
                model: engine_model::builtin_registry(),
                components: BTreeMap::new(),
                resources: BTreeMap::new(),
                component_names_by_type: BTreeMap::new(),
                resource_names_by_type: BTreeMap::new(),
                actions: BTreeMap::new(),
                presentation_modifiers: BTreeMap::new(),
                progress: None,
                durable_sections: vec![],
                component_clocks: BTreeMap::new(),
                resource_clocks: BTreeMap::new(),
                extensions: BTreeMap::new(),
                big_numbers: false,
                host_channels: Default::default(),
                reuse_restore_projection: false,
            },
            authoring_identity: None,
            systems: vec![],
            startup: vec![],
            reconcile: vec![],
            restore_validators: vec![],
            restore_validator_names: BTreeMap::new(),
            validation_watermarks: vec![],
        };
        out.register_resource(
            ENTITY_LIFECYCLE,
            entity_lifecycle::EntityLifecycle::default(),
            entity_lifecycle::EntityLifecycle::validate,
        )
        .expect("builtin lifecycle state");
        out.registry
            .resources
            .get_mut(ENTITY_LIFECYCLE)
            .unwrap()
            .encode_checked = Some(encode_entity_lifecycle_checked);
        out.enable_runtime_resource_hash::<entity_lifecycle::EntityLifecycle>(
            ENTITY_LIFECYCLE,
            |v| v.validate().is_ok(),
        )
        .expect("builtin lifecycle digest");
        out.bind_component::<Transform>("engine.transform3d@1")
            .unwrap();
        out.bind_component::<Shape>("engine.shape@1").unwrap();
        out.bind_component::<Body>("engine.body@1").unwrap();
        out.bind_component::<Mesh>("engine.mesh@1").unwrap();
        out.registry
            .components
            .get_mut(engine_model::TRANSFORM)
            .unwrap()
            .encode_checked = encode_transform_checked;
        out.registry
            .components
            .get_mut(engine_model::SHAPE)
            .unwrap()
            .encode_checked = encode_shape_checked;
        out.registry
            .components
            .get_mut(engine_model::BODY)
            .unwrap()
            .encode_checked = encode_body_checked;
        out.registry
            .components
            .get_mut("engine.mesh@1")
            .unwrap()
            .encode_checked = encode_mesh_checked;
        out.registry
            .model
            .attach_live_component_validator::<Transform>(
                engine_model::TRANSFORM,
                validate_live_transform,
            )
            .expect("builtin live transform validator");
        out.registry
            .model
            .attach_live_component_validator::<Shape>(engine_model::SHAPE, validate_live_shape)
            .expect("builtin live shape validator");
        out.registry
            .model
            .attach_live_component_validator::<Body>(engine_model::BODY, validate_live_body)
            .expect("builtin live body validator");
        out.enable_runtime_component_validation::<Transform>(
            engine_model::TRANSFORM,
            transform_runtime_eligible,
        )
        .expect("builtin runtime transform");
        out.enable_runtime_component_validation::<Shape>(
            engine_model::SHAPE,
            shape_runtime_eligible,
        )
        .expect("builtin runtime shape");
        out.enable_runtime_component_validation::<Body>(engine_model::BODY, body_runtime_eligible)
            .expect("builtin runtime body");
        // Their checked encoders mirror derived serde for every value admitted
        // by the corresponding live adapter. Other values keep the wire checks.
        out.enable_runtime_component_hash::<Transform>(engine_model::TRANSFORM)
            .expect("builtin transform digest");
        if let Some(adapter) = out
            .registry
            .components
            .get_mut(engine_model::TRANSFORM)
            .and_then(|b| b.runtime_eligible.as_mut())
        {
            adapter.hash = canonical_hash::state::ComponentWriter::for_transform();
            adapter.fast_kind = FastLiveKind::BuiltinTransform;
        }
        out.enable_runtime_component_hash::<Shape>(engine_model::SHAPE)
            .expect("builtin shape digest");
        if let Some(adapter) = out
            .registry
            .components
            .get_mut(engine_model::SHAPE)
            .and_then(|b| b.runtime_eligible.as_mut())
        {
            adapter.hash = canonical_hash::state::ComponentWriter::for_shape();
        }
        out.enable_runtime_component_hash::<Body>(engine_model::BODY)
            .expect("builtin body digest");
        if let Some(adapter) = out
            .registry
            .components
            .get_mut(engine_model::BODY)
            .and_then(|b| b.runtime_eligible.as_mut())
        {
            adapter.hash = canonical_hash::state::ComponentWriter::for_body();
        }
        out.bind_component::<Decal>(engine_model::DECAL)
            .expect("builtin decal codec");
        out.bind_component::<Terrain>(engine_model::TERRAIN)
            .unwrap();
        out.bind_component::<EnvironmentLighting>(engine_model::ENVIRONMENT_LIGHTING)
            .unwrap();
        out.bind_component::<ReflectionProbe>(engine_model::REFLECTION_PROBE)
            .unwrap();
        out.bind_component::<Lightmap>(engine_model::LIGHTMAP)
            .unwrap();
        out.bind_component::<DebugDraw>(engine_model::DEBUG_DRAW)
            .unwrap();
        skin::register(&mut out).expect("builtin skin registration");
        sprite_skin2d::register(&mut out).expect("builtin sprite skin registration");
        procedural_geometry::register(&mut out).expect("builtin procedural geometry registration");
        morph::register(&mut out).expect("builtin morph registration");
        out.bind_component::<Material>("engine.material@1").unwrap();
        out.bind_component::<Light>("engine.light@1").unwrap();
        out.bind_component::<Light2d>(engine_model::LIGHT2D)
            .unwrap();
        out.bind_component::<Light2dEnvironment>(engine_model::LIGHT2D_ENVIRONMENT)
            .unwrap();
        out.bind_component::<Light2dReceiver>(engine_model::LIGHT2D_RECEIVER)
            .unwrap();
        out.bind_component::<Light2dOccluder>(engine_model::LIGHT2D_OCCLUDER)
            .unwrap();
        out.bind_component::<Surface>("engine.surface@1").unwrap();
        out.bind_component::<ViewTexture>(engine_model::VIEW_TEXTURE)
            .unwrap();
        out.bind_component::<RenderPipeline>("engine.render_pipeline@1")
            .unwrap();
        out.bind_component::<Lod>("engine.lod@1").unwrap();
        out.bind_component::<MeshLod>("engine.mesh_lod@1").unwrap();
        out.bind_component::<PixelSnap>(engine_model::PIXEL_SNAP)
            .unwrap();
        out.bind_component::<DitherFade>(engine_model::DITHER_FADE)
            .unwrap();
        out.bind_component::<instances::InstanceSet>(engine_model::instances::INSTANCE_SET)
            .unwrap();
        out.bind_component::<instances::InstanceBurst>(engine_model::instances::INSTANCE_BURST)
            .unwrap();
        out.bind_component::<Sprite>("engine.sprite@1").unwrap();
        out.registry
            .components
            .get_mut("engine.sprite@1")
            .unwrap()
            .encode_checked = encode_sprite_checked;
        out.registry
            .model
            .attach_live_component_validator_with_assets::<Sprite>(
                "engine.sprite@1",
                validate_live_sprite,
                validate_live_sprite_assets,
            )
            .expect("builtin live sprite validator");
        out.enable_runtime_component_validation::<Sprite>(
            "engine.sprite@1",
            sprite_runtime_eligible,
        )
        .expect("builtin runtime sprite");
        out.enable_runtime_component_hash::<Sprite>("engine.sprite@1")
            .expect("builtin sprite digest");
        if let Some(adapter) = out
            .registry
            .components
            .get_mut("engine.sprite@1")
            .and_then(|b| b.runtime_eligible.as_mut())
        {
            adapter.hash = canonical_hash::state::ComponentWriter::for_sprite();
            adapter.fast_kind = FastLiveKind::BuiltinSprite;
        }
        out.bind_component::<Tilemap>("engine.tilemap@1").unwrap();
        out.registry
            .components
            .get_mut("engine.tilemap@1")
            .unwrap()
            .encode_checked = encode_tilemap_checked;
        out.registry
            .model
            .replace_live_component_validator::<Tilemap>(
                "engine.tilemap@1",
                validate_live_tilemap,
                Some(validate_live_tilemap_assets),
            )
            .expect("builtin live tilemap validator");
        out.enable_runtime_component_validation::<Tilemap>(
            "engine.tilemap@1",
            tilemap_runtime_eligible,
        )
        .expect("builtin runtime tilemap");
        out.enable_runtime_component_hash::<Tilemap>("engine.tilemap@1")
            .expect("builtin tilemap digest");
        out.bind_component::<Camera2d>("engine.camera2d@1").unwrap();
        out.registry
            .components
            .get_mut("engine.camera2d@1")
            .unwrap()
            .encode_checked = encode_camera2d_checked;
        out.registry
            .model
            .replace_live_component_validator::<Camera2d>(
                "engine.camera2d@1",
                validate_live_camera2d,
                None::<fn(&Camera2d, &mut usize, &mut usize) -> Result<(), engine_model::Diagnostic>>,
            )
            .expect("builtin live camera2d validator");
        out.enable_runtime_component_validation::<Camera2d>(
            "engine.camera2d@1",
            camera2d_runtime_eligible,
        )
        .expect("builtin runtime camera2d");
        out.enable_runtime_component_hash::<Camera2d>("engine.camera2d@1")
            .expect("builtin camera2d digest");
        out.register_component::<Presentation>("engine.presentation@1",json!({"fields":{"active":{"type":"boolean"},"role":{"type":"string","max_length":96}}}),|v|if v.role.len()<=96{Ok(())}else{Err("Presentation role too long".into())}).unwrap();
        out.registry
            .components
            .get_mut("engine.presentation@1")
            .unwrap()
            .encode_checked = encode_presentation_checked;
        out.enable_runtime_component_validation::<Presentation>("engine.presentation@1", |_| true)
            .expect("builtin runtime presentation");
        out.enable_runtime_component_hash::<Presentation>("engine.presentation@1")
            .expect("builtin presentation digest");
        if let Some(adapter) = out
            .registry
            .components
            .get_mut("engine.presentation@1")
            .and_then(|b| b.runtime_eligible.as_mut())
        {
            adapter.hash = canonical_hash::state::ComponentWriter::for_presentation();
            adapter.fast_kind = FastLiveKind::BuiltinPresentation;
        }
        out.registry
            .model
            .declare_builtin_scene_validator_reads(
                morph::MORPH_WEIGHTS,
                &[],
                &[(&[morph::MORPH_WEIGHTS], &["engine.mesh@1"])],
                Some(&[morph::MORPH_WEIGHTS]),
            )
            .expect("morph scene reads");
        out.registry
            .model
            .declare_builtin_scene_validator_reads(
                procedural_geometry::PROCEDURAL_MESH,
                &[],
                &[(
                    &[procedural_geometry::PROCEDURAL_MESH],
                    &[procedural_geometry::PROCEDURAL_MESH],
                )],
                Some(&[procedural_geometry::PROCEDURAL_MESH]),
            )
            .expect("procedural mesh scene reads");
        out.registry
            .model
            .declare_builtin_scene_validator_reads(
                skin::SKIN,
                &[],
                &[(&[skin::SKIN], &[skin::SKIN, "engine.mesh@1"])],
                Some(&[skin::SKIN]),
            )
            .expect("skin scene reads");
        out.registry
            .model
            .declare_builtin_scene_validator_reads(
                sprite_skin2d::SPRITE_SKIN2D,
                &[],
                &[
                    (&["engine.tilemap@1"], &["engine.tilemap@1"]),
                    (
                        &[sprite_skin2d::SPRITE_SKIN2D],
                        &[sprite_skin2d::SPRITE_SKIN2D, engine_model::TRANSFORM],
                    ),
                ],
                Some(&["engine.tilemap@1", sprite_skin2d::SPRITE_SKIN2D]),
            )
            .expect("sprite skin scene reads");
        for binding in out.registry.components.values_mut() {
            binding.trusted_decode = true;
        }
        out
    }
    fn bind_component<T: Component<Mutability = Mutable> + Clone + Serialize + DeserializeOwned>(
        &mut self,
        name: &str,
    ) -> Result<(), String> {
        if self.registry.components.contains_key(name)
            || self
                .registry
                .components
                .values()
                .any(|b| b.ty == TypeId::of::<T>())
        {
            return Err(format!("Duplicate component name or Rust type: {name}"));
        }
        // Never extend the application's codec promise to a later plugin.
        self.registry.reuse_restore_projection = false;
        self.registry.components.insert(
            name.into(),
            ComponentBinding {
                ty: TypeId::of::<T>(),
                read: |world, entity| {
                    world
                        .get::<T>(entity)
                        .map(|value| value as &(dyn Any + Sync))
                },
                read_ref: |entity| entity.get::<T>().map(|value| value as &(dyn Any + Sync)),
                runtime_eligible: None,
                copy: |source, from, destination, to| {
                    destination
                        .entity_mut(to)
                        .insert(source.get::<T>(from).expect("Prepared component").clone());
                },
                normalize: |value| {
                    let value: T = serde_json::from_value(value).map_err(|e| e.to_string())?;
                    serde_json::to_value(value).map_err(|e| e.to_string())
                },
                insert: |world, entity, value| {
                    let v: T = serde_json::from_value(value).map_err(|e| e.to_string())?;
                    world.entity_mut(entity).insert(v);
                    Ok(())
                },
                encode: |world, entity| {
                    world
                        .get::<T>(entity)
                        .map(serde_json::to_value)
                        .transpose()
                        .map_err(|e| e.to_string())
                },
                encode_checked: |world, entity, name| {
                    let Some(value) = world.get::<T>(entity) else {
                        return Ok(None);
                    };
                    let encoded = serde_json::to_value(value).map_err(|e| e.to_string())?;
                    validate_wire_numbers(&encoded)
                        .map_err(|e| format!("Component {name}: {e}"))?;
                    Ok(Some(encoded))
                },
                check_wire: |world, entity, name| {
                    if let Some(value) = world.get::<T>(entity) {
                        canonical_hash::check_projection_wire(value, name)?;
                    }
                    Ok(())
                },
                trusted_decode: false,
            },
        );
        self.registry
            .component_names_by_type
            .insert(TypeId::of::<T>(), name.into());
        Ok(())
    }
    pub fn register_component<
        T: Component<Mutability = Mutable> + Clone + Serialize + DeserializeOwned,
    >(
        &mut self,
        name: &str,
        descriptor: Value,
        validator: fn(&T) -> Result<(), String>,
    ) -> Result<&mut Self, String> {
        if self.registry.components.contains_key(name)
            || self
                .registry
                .components
                .values()
                .any(|b| b.ty == TypeId::of::<T>())
        {
            return Err(format!("Duplicate component registration: {name}"));
        }
        self.registry.model.remove(name);
        self.registry
            .model
            .register::<T>(name, descriptor, validator)?;
        self.bind_component::<T>(name)?;
        Ok(self)
    }

    /// Trusted experimental live-validation adapter for a built-in component.
    /// `eligible` must be pure and prove that JSON serialization/deserialization
    /// preserves the typed value and that every encoded number is wire-safe.
    /// The codecs must be deterministic and have no observable effects; this
    /// opt-in explicitly permits skipping them during validation.
    /// Ineligible values use their original codec at the original ordered slot.
    /// Public scene/snapshot/checkpoint projection remains complete. Removing or
    /// replacing the model registration or adding asset selectors disables
    /// payload omission. An unpaired scene callback also disables omission when
    /// a validation projection is supplied to scene consumers.
    #[doc(hidden)]
    pub fn enable_runtime_component_validation<T: Component>(
        &mut self,
        name: &str,
        eligible: fn(&T) -> bool,
    ) -> Result<&mut Self, String> {
        let binding = self
            .registry
            .components
            .get_mut(name)
            .ok_or_else(|| format!("Unknown component {name}"))?;
        if binding.ty != TypeId::of::<T>() {
            return Err(format!("Component {name} has a different Rust type"));
        }
        self.registry
            .model
            .enable_runtime_component_validation::<T>(name)?;
        binding.runtime_eligible = Some(RuntimeComponentBinding {
            hash: None,
            fast_kind: FastLiveKind::Generic,
            registration: self
                .registry
                .model
                .capture_runtime_component_registration(name)
                .expect("Enabled runtime registration"),
            eligible: Arc::new(move |value| {
                eligible(
                    value
                        .downcast_ref::<T>()
                        .expect("Registered component type"),
                )
            }),
        });
        Ok(self)
    }

    /// Let a pure built-in component write directly into the snapshot digest.
    /// For every eligible value, hashing T directly must succeed and match
    /// hashing the checked encoder's JSON value. This is stricter than a serde
    /// roundtrip. For example, use string map keys and supported number types.
    /// The checked encoder may be skipped. The value and serde output must stay
    /// stable during all component and resource codecs in this immutable read.
    /// Replacing the checked encoder or the validation adapter revokes this.
    #[doc(hidden)]
    pub fn enable_runtime_component_hash<T: Component + Serialize>(
        &mut self,
        name: &str,
    ) -> Result<&mut Self, String> {
        let binding = self
            .registry
            .components
            .get_mut(name)
            .ok_or_else(|| format!("Unknown component {name}"))?;
        let adapter = binding
            .runtime_eligible
            .as_mut()
            .filter(|adapter| {
                binding.ty == TypeId::of::<T>()
                    && self
                        .registry
                        .model
                        .runtime_component_registration_matches(name, &adapter.registration)
            })
            .ok_or_else(|| {
                format!("Component {name} requires a matching live validation adapter")
            })?;
        adapter.hash = canonical_hash::state::ComponentWriter::for_type::<T>();
        Ok(self)
    }

    /// Register a trusted single-pass checked JSON encoder for an already-registered
    /// built-in component type. Output and wire-number errors must match
    /// `serde_json::to_value` followed by `validate_wire_numbers` identically.
    #[doc(hidden)]
    pub fn set_component_encode_checked<T: CheckedComponentEncoder>(
        &mut self,
        name: &str,
    ) -> Result<&mut Self, String> {
        let binding = self
            .registry
            .components
            .get_mut(name)
            .ok_or_else(|| format!("Unknown component {name}"))?;
        if binding.ty != TypeId::of::<T>() {
            return Err(format!("Component {name} has a different Rust type"));
        }
        if !T::matches_serde_hash() {
            binding.trusted_decode = false;
            if let Some(adapter) = &mut binding.runtime_eligible {
                adapter.hash = None;
            }
        }
        binding.encode_checked = |world, entity, comp_name| {
            world
                .get::<T>(entity)
                .map(|value| value.encode_checked(comp_name))
                .transpose()
        };
        Ok(self)
    }

    /// Let a pure registered resource stream directly into `Engine::state_hash()` without
    /// allocating an intermediate JSON DOM or running a roundtrip decode.
    /// `eligible` must be pure and prove that derived `Serialize` output equals the resource's
    /// checked JSON roundtrip (all floats finite, all integers within JS safe range).
    /// Ineligible values fall back to `ResourceBinding::encode_checked`.
    #[doc(hidden)]
    pub fn enable_runtime_resource_hash<T: Serialize + 'static>(
        &mut self,
        name: &str,
        eligible: fn(&T) -> bool,
    ) -> Result<&mut Self, String> {
        let binding = self
            .registry
            .resources
            .get_mut(name)
            .ok_or_else(|| format!("Unknown resource {name}"))?;
        if binding.ty != TypeId::of::<T>() {
            return Err(format!("Resource {name} has a different Rust type"));
        }
        binding.hash = canonical_hash::state::ResourceWriter::for_type::<T>().map(|writer| {
            RuntimeResourceHash {
                eligible: Arc::new(move |value| {
                    eligible(value.downcast_ref::<T>().expect("Registered resource type"))
                }),
                writer,
            }
        });
        Ok(self)
    }
    pub fn register_resource<T: Clone + Serialize + DeserializeOwned + Send + Sync + 'static>(
        &mut self,
        name: &str,
        initial: T,
        validator: fn(&T) -> Result<(), String>,
    ) -> Result<&mut Self, String> {
        self.register_scoped_resource(name, initial, validator, ResourceScope::Scene)
    }

    /// Declare authored component asset fields for shared validation, inspection,
    /// reimport and export. Register the component first; no asset I/O runs here.
    pub fn register_component_asset_references(
        &mut self,
        name: &str,
        declarations: Vec<AssetReferenceDeclaration>,
    ) -> Result<&mut Self, String> {
        self.registry
            .model
            .register_component_asset_references(name, declarations)?;
        Ok(self)
    }

    /// Register portable progression or other domain state for explicit session
    /// transfer. The same typed validator runs on defaults and injected values.
    pub fn register_session_resource<
        T: Clone + Serialize + DeserializeOwned + Send + Sync + 'static,
    >(
        &mut self,
        name: &str,
        initial: T,
        validator: fn(&T) -> Result<(), String>,
    ) -> Result<&mut Self, String> {
        self.register_scoped_resource(name, initial, validator, ResourceScope::Session)
    }

    pub fn resource_scope(&self, name: &str) -> Option<ResourceScope> {
        self.registry
            .resources
            .get(name)
            .map(|binding| binding.scope)
    }

    fn register_scoped_resource<T: Clone + Serialize + DeserializeOwned + Send + Sync + 'static>(
        &mut self,
        name: &str,
        initial: T,
        validator: fn(&T) -> Result<(), String>,
        scope: ResourceScope,
    ) -> Result<&mut Self, String> {
        validator(&initial)?;
        let initial_wire = serde_json::to_value(&initial).map_err(|e| e.to_string())?;
        validate_wire_numbers(&initial_wire)?;
        // A checkpoint must be readable before this resource can enter a world.
        let _: T = T::deserialize(&initial_wire).map_err(|e| e.to_string())?;
        if self.registry.resources.contains_key(name)
            || self
                .registry
                .resources
                .values()
                .any(|b| b.ty == TypeId::of::<T>())
        {
            return Err(format!("Duplicate resource name or type: {name}"));
        }
        let descriptor = json!({"rust_type":std::any::type_name::<T>(),"initial":initial_wire,"checkpointed":true,"scope":scope});
        self.registry.resources.insert(
            name.into(),
            ResourceBinding {
                ty: TypeId::of::<T>(),
                scope,
                descriptor,
                initial: Arc::new(move || Box::new(initial.clone())),
                clone: |v| {
                    Box::new(
                        v.downcast_ref::<T>()
                            .expect("Resource type mismatch")
                            .clone(),
                    )
                },
                decode: |v| Ok(Box::new(T::deserialize(v).map_err(|e| e.to_string())?)),
                encode: |v| {
                    serde_json::to_value(v.downcast_ref::<T>().ok_or("Resource type mismatch")?)
                        .map_err(|e| e.to_string())
                },
                encode_checked: None,
                validate: Arc::new(move |v| {
                    validator(v.downcast_ref::<T>().ok_or("Resource type mismatch")?)
                }),
                hash: None,
            },
        );
        self.registry
            .resource_names_by_type
            .insert(TypeId::of::<T>(), name.into());
        Ok(self)
    }
    /// Registered logical action names in the same order as the action catalog.
    pub fn action_names(&self) -> impl Iterator<Item = &str> {
        self.registry.actions.keys().map(String::as_str)
    }
    /// Register a logical input action with an explicit finite `[minimum, maximum]`
    /// range. Missing actions read as zero.
    pub fn register_action(
        &mut self,
        name: &str,
        description: &str,
        minimum: f32,
        maximum: f32,
    ) -> Result<&mut Self, String> {
        const SAFE: f64 = 9_007_199_254_740_991.0;
        if name.is_empty()
            || name.len() > 96
            || self.registry.actions.contains_key(name)
            || !minimum.is_finite()
            || !maximum.is_finite()
            || f64::from(minimum).abs() > SAFE
            || f64::from(maximum).abs() > SAFE
            || minimum > maximum
        {
            return Err(
                "Action must have a unique bounded name and a finite range with minimum <= maximum"
                    .into(),
            );
        }
        let default = if minimum <= 0. && maximum >= 0. {
            0.
        } else {
            minimum
        };
        self.registry.actions.insert(
            name.into(),
            ActionDescriptor {
                description: description.into(),
                minimum,
                maximum,
                default,
            },
        );
        Ok(self)
    }
    /// Opt into checkpointing previous-tick action values (`engine.previous_actions@1`)
    /// so `EngineWorld::previous_action`, `action_pressed`, and `action_released` continue
    /// identically across save/restore boundaries.
    pub fn enable_action_edges(&mut self) -> Result<&mut Self, String> {
        self.register_resource(
            PREVIOUS_ACTIONS,
            PreviousActions::default(),
            validate_previous_actions,
        )?;
        self.registry
            .resources
            .get_mut(PREVIOUS_ACTIONS)
            .unwrap()
            .encode_checked = Some(encode_previous_actions_checked);
        self.enable_runtime_resource_hash::<PreviousActions>(
            PREVIOUS_ACTIONS,
            previous_actions_hash_eligible,
        )
    }
    /// Opt into the game-owned 2D sprite batch resource (`engine.sprite_batches@1`),
    /// allowing up to `MAX_2D_QUADS` (65,536) batched 2D sprites outside the 4,096-entity cap.
    pub fn enable_sprite_batches(&mut self) -> Result<&mut Self, String> {
        self.register_resource(
            SPRITE_BATCHES2D,
            SpriteBatches2d::default(),
            SpriteBatches2d::validate,
        )?;
        self.registry
            .resources
            .get_mut(SPRITE_BATCHES2D)
            .unwrap()
            .encode_checked = Some(encode_sprite_batches_checked);
        self.enable_runtime_resource_hash::<SpriteBatches2d>(
            SPRITE_BATCHES2D,
            sprite_batches_hash_eligible,
        )
    }
    pub fn add_plugin(&mut self, plugin: impl Plugin) -> Result<&mut Self, String> {
        let before = self.clone();
        if let Err(error) = plugin.build(self) {
            *self = before;
            return Err(error);
        }
        Ok(self)
    }
    /// Whether a tick system has been registered so far, including checked systems.
    /// Plugins can use this to order themselves relative to an optional plugin.
    pub fn has_tick_system(&self, name: &str) -> bool {
        self.systems
            .iter()
            .any(|system| system.descriptor.name == name)
    }

    pub fn add_system(
        &mut self,
        descriptor: SystemDescriptor,
        run: SystemFn,
    ) -> Result<&mut Self, String> {
        if self.has_tick_system(&descriptor.name) {
            return Err(format!("Duplicate system {}", descriptor.name));
        }
        self.systems.push(RegisteredSystem {
            descriptor,
            run: system_access::SystemRunner::Trusted(run),
            access: None,
        });
        Ok(self)
    }
    pub fn add_startup_system(
        &mut self,
        descriptor: SystemDescriptor,
        run: SystemFn,
    ) -> Result<&mut Self, String> {
        if self
            .startup
            .iter()
            .any(|s| s.descriptor.name == descriptor.name)
        {
            return Err(format!("Duplicate startup system {}", descriptor.name));
        }
        self.startup.push(RegisteredSystem {
            descriptor,
            run: system_access::SystemRunner::Trusted(run),
            access: None,
        });
        Ok(self)
    }
    /// Reconcile entity membership after an isolated candidate edit. These
    /// callbacks must preserve retained simulation clocks and never perform a
    /// physics step or gameplay startup. Like systems, they are trusted Rust.
    pub fn add_reconcile_system(
        &mut self,
        descriptor: SystemDescriptor,
        run: SystemFn,
    ) -> Result<&mut Self, String> {
        if self
            .reconcile
            .iter()
            .any(|s| s.descriptor.name == descriptor.name)
        {
            return Err(format!("Duplicate reconcile system {}", descriptor.name));
        }
        self.reconcile.push(RegisteredSystem {
            descriptor,
            run: system_access::SystemRunner::Trusted(run),
            access: None,
        });
        Ok(self)
    }
    /// Register a named, versioned read-only presentation projection. Modifiers run
    /// in name order, including authoring previews and restored candidates. Errors
    /// fail admission or quarantine a stepping engine through its normal path.
    /// Version the name whenever behavior changes in a legacy direct builder.
    ///
    /// This is `add_scoped_presentation_modifier` with
    /// `PresentationModifierScope::World { when_present: None }`: the modifier may read
    /// anything, so every step that runs it re-derives every published row from its
    /// cached base row (CONT-5 dirty rows). Declare a narrower scope where the code allows.
    pub fn add_presentation_modifier(
        &mut self,
        name: &str,
        modifier: PresentationModifier,
    ) -> Result<&mut Self, String> {
        self.add_scoped_presentation_modifier(
            name,
            PresentationModifierScope::World { when_present: None },
            modifier,
        )
    }
    /// Add a complete-world invariant checker. Despite the historical name,
    /// this also runs after startup, each fully validated step (see
    /// `ValidationPolicy`) and candidate edits.
    /// It must be pure, bounded and safe to repeat; never perform I/O or gameplay
    /// effects here. Expensive derived data should be prepared before validation.
    pub fn add_restore_validator(&mut self, validator: WorldValidator) -> &mut Self {
        self.restore_validators.push(validator);
        self
    }
    /// Register the same invariant with a stable name for opt-in diagnostic timings.
    /// Labels are unique within the application and never enter the catalog or a save.
    pub fn add_named_restore_validator(
        &mut self,
        name: &'static str,
        validator: WorldValidator,
    ) -> Result<&mut Self, String> {
        if name.is_empty()
            || name.len() > 128
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        {
            return Err("Invalid restore validator name".into());
        }
        if self
            .restore_validator_names
            .values()
            .any(|registered| *registered == name)
        {
            return Err(format!("Duplicate restore validator name: {name}"));
        }
        self.restore_validator_names
            .insert(self.restore_validators.len(), name);
        Ok(self.add_restore_validator(validator))
    }
    /// Register an outbound-state watermark (at most 4, unique names). Under
    /// `ValidationPolicy::Periodic`, a step on which any watermark differs from its
    /// value at the end of the previous step runs complete-world validation before it
    /// returns, so nothing it made dispatchable leaves an unvalidated world. The read
    /// must be O(1) and must not serialize. Host configuration, not catalog identity.
    pub fn register_validation_watermark(
        &mut self,
        name: &str,
        watermark: ValidationWatermark,
    ) -> Result<&mut Self, String> {
        validation_policy::check_watermark(&self.validation_watermarks, name)?;
        self.validation_watermarks.push((name.into(), watermark));
        Ok(self)
    }
    /// Bind saves and inspection to the source identity compiled into an application.
    pub fn set_application_identity(&mut self, identity: &str) -> Result<&mut Self, String> {
        if identity.len() != 64
            || !identity
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err("Application identity must be a lowercase SHA256 digest".into());
        }
        self.registry.application_identity = Some(identity.to_owned());
        Ok(self)
    }
    /// Bind authoring guards to the compiled validation and authoring behavior.
    ///
    /// This is deliberately separate from `set_application_identity`: changing
    /// authoring tools must invalidate reviewed edits without invalidating an
    /// otherwise identical simulation checkpoint. Build tools must still include
    /// every simulation-affecting dependency in the application identity.
    pub fn set_authoring_identity(&mut self, identity: &str) -> Result<&mut Self, String> {
        if identity.len() != 64
            || !identity
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err("Authoring identity must be a lowercase SHA256 digest".into());
        }
        self.authoring_identity = Some(identity.to_owned());
        Ok(self)
    }
    /// Read both bound identities from this factory invocation without exporting its catalogs.
    pub fn into_compiled_identities(self) -> CompiledApplicationIdentities {
        CompiledApplicationIdentities {
            simulation: self.registry.application_identity,
            authoring: self.authoring_identity,
        }
    }
    /// Registered authored schemas and the optional compiled authoring identity.
    /// Direct legacy builders retain their original catalog when no identity is set.
    pub fn authoring_catalog(&self) -> Value {
        let mut catalog = self.registry.model.catalog();
        extensions::include_catalog(&self.registry, &mut catalog);
        jobs::include_catalog(&self.registry, &mut catalog);
        if let Some(identity) = &self.authoring_identity {
            catalog["authoring_identity"] = json!(identity);
        }
        catalog
    }
    /// Keep the registered data contract but execute no gameplay in an authoring world.
    pub fn for_preview(mut self) -> Self {
        jobs::disable_execution(&mut self.registry);
        self.systems.clear();
        self.startup.clear();
        self.reconcile.clear();
        self.restore_validators.clear();
        self.restore_validator_names.clear();
        self
    }
    pub fn model_registry(&self) -> &ComponentRegistry {
        &self.registry.model
    }
    pub fn model_registry_mut(&mut self) -> &mut ComponentRegistry {
        &mut self.registry.model
    }
    pub fn catalog(&self) -> Value {
        catalog(
            &self.registry,
            &self.systems,
            &self.startup,
            &self.reconcile,
        )
    }
    pub fn build(self, scene: Scene, seed: u64) -> Result<Engine, String> {
        self.build_with_resources(scene, seed, BTreeMap::new())
    }

    /// Construct a world with validated registered resource values before any
    /// startup system executes. Omitted resources use their registered defaults.
    /// Callers decide which resource scopes to transfer; this API also supports
    /// scene-local construction context without changing checkpoint restore rules.
    pub fn build_with_resources(
        self,
        scene: Scene,
        seed: u64,
        initial: BTreeMap<String, Value>,
    ) -> Result<Engine, String> {
        let entities = scene.entities.clone();
        self.build_composed(scene, seed, 0, initial, entities)
    }

    /// Admit complete entity state and an initial clock before startup while
    /// retaining the authored base scene's checkpoint identity. The caller owns
    /// transfer policy; every entity and resource is validated before callbacks.
    pub fn build_composed(
        self,
        scene: Scene,
        seed: u64,
        initial_tick: u64,
        initial: BTreeMap<String, Value>,
        entities: BTreeMap<String, EntityDef>,
    ) -> Result<Engine, String> {
        let (mut engine, startup) = self.prepare_engine(scene, seed)?;
        if initial_tick > MAX_TICK {
            return Err("Initial clock exceeds tick limits".into());
        }
        // The base codecs must pass before composing the new world. Its entities
        // come from the caller, so serializing a second entity map is unnecessary.
        engine.world.check_component_projection()?;
        let composed = Scene {
            schema_version: 1,
            id: engine.world.scene_id.clone(),
            label: engine.world.scene_label.clone(),
            entities,
        };
        engine.world = EngineWorld::from_scene(composed, seed, engine.registry.clone())?;
        engine.world.tick = initial_tick;
        // Decode the complete input set before invoking trusted startup code.
        // A bad later entry must not expose a partially injected world to it.
        for (name, value) in initial {
            let binding = engine
                .registry
                .resources
                .get(&name)
                .ok_or_else(|| format!("Unknown initial resource {name}"))?;
            validate_wire_numbers(&value).map_err(|error| format!("Resource {name}: {error}"))?;
            let resource =
                (binding.decode)(&value).map_err(|error| format!("Resource {name}: {error}"))?;
            (binding.validate)(resource.as_ref())
                .map_err(|error| format!("Resource {name}: {error}"))?;
            engine.world.resources.insert(name, resource);
        }
        let context = TickContext {
            tick: initial_tick,
            dt: 1. / TICK_HZ as f32,
            input: InputState::default(),
        };
        for system in startup {
            system
                .invoke(&mut engine.world, &context)
                .map_err(|e| format!("Startup {}: {e}", system.descriptor.name))?;
        }
        engine.world.validate()?;
        for validate in &engine.restore_validators {
            validate(&engine.world)?;
        }
        engine.presentation = engine
            .presentation
            .rebuilt(&engine.world, FullPresentationReason::Build)?;
        engine
            .validation
            .reset(&engine.world, ForcedValidation::Startup);
        Ok(engine)
    }

    /// Admit a checkpoint against its original authored scene and full ordered
    /// catalog without executing startup callbacks. Restored backend resources
    /// must exist before whole-world validators inspect them. Normal restore
    /// enforces all format, checksum, source, catalog and resource checks.
    pub fn restore_checkpoint(
        self,
        scene: Scene,
        checkpoint: Checkpoint,
    ) -> Result<Engine, String> {
        let (mut engine, _) = self.prepare_engine(scene, checkpoint.seed)?;
        engine.restore(checkpoint)?;
        Ok(engine)
    }

    // Construct the private shell shared by fresh build and restoration. It is
    // never returned to callers until the corresponding admission has completed.
    fn prepare_engine(
        self,
        scene: Scene,
        seed: u64,
    ) -> Result<(Engine, Vec<RegisteredSystem>), String> {
        if seed > u32::MAX as u64 {
            return Err("Seeds must fit u32 for browser interoperability".into());
        }
        let systems = ordered(self.systems)?;
        let startup = ordered(self.startup)?;
        let reconcile = ordered(self.reconcile)?;
        for stage in [&systems, &startup, &reconcile] {
            system_access::validate(&self.registry, stage)?;
        }
        let catalog = catalog(&self.registry, &systems, &startup, &reconcile);
        let fingerprint = hash(&catalog)?;
        let registry = Arc::new(self.registry);
        let world = EngineWorld::from_scene(scene.clone(), seed, registry.clone())?;
        for system in &systems {
            processing::validate_system(&world, &system.descriptor)?;
        }
        let engine = Engine {
            world,
            registry,
            systems,
            reconcile,
            restore_validators: self.restore_validators,
            restore_validator_names: Arc::new(self.restore_validator_names),
            catalog: Arc::new(catalog),
            fingerprint,
            source_revision: scene.revision(),
            source_id: scene.id,
            source_label: scene.label,
            presentation: on_demand_presentation::OnDemandPresentation::default(),
            fault: None,
            validation: validation_policy::ValidationSchedule::new(self.validation_watermarks),
            component_check: ComponentCheck::default(),
            last_step: LastStepRecord::default(),
        };
        Ok((engine, startup))
    }
}
fn catalog(
    registry: &Registry,
    systems: &[RegisteredSystem],
    startup: &[RegisteredSystem],
    reconcile: &[RegisteredSystem],
) -> Value {
    let mut value = json!({
        "engine": CORE_VERSION,
        "application_identity": registry.application_identity,
        "tick_hz": TICK_HZ,
        "execution": "serial",
        "access_declarations": "advisory",
        "actions": registry.actions,
        "presentation_modifiers": registry.presentation_modifiers.keys().collect::<Vec<_>>(),
        "integer_transport": "Integers outside JavaScript safe range must use decimal string serde adapters",
        "asset_reference_limits": asset_reference_limits(),
        "resources": registry.resources.iter()
            .map(|(n, b)| (n.clone(), b.descriptor.clone()))
            .collect::<BTreeMap<_, _>>(),
        "systems": systems.iter().map(system_access::descriptor).collect::<Vec<_>>(),
        "startup": startup.iter().map(system_access::descriptor).collect::<Vec<_>>(),
        "reconcile": reconcile.iter().map(system_access::descriptor).collect::<Vec<_>>()
    });
    let mut model = registry.model.catalog();
    value["components"] = model["components"].take();
    value["scene_validators"] = model["scene_validators"].take();
    if registry
        .resources
        .contains_key(deferred_commands::DEFERRED_COMMANDS)
    {
        value["deferred_commands"] = json!({"version":1,"boundary":"after_pause_admission_before_systems","order":"ticket_ascending","ownership":"entity_generation","scope":"scene"});
    }
    if !registry.component_clocks.is_empty() || !registry.resource_clocks.is_empty() {
        value["dormancy_clocks"] =
            json!({"components":registry.component_clocks,"resources":registry.resource_clocks});
    }

    if let Some(progress) = &registry.progress {
        value["progress"] = progress.descriptor();
    }
    progress::include_sections_catalog(registry, &mut value);
    extensions::include_catalog(registry, &mut value);
    numeric::include_catalog(registry, &mut value);
    host_channels::include_catalog(registry, &mut value);
    jobs::include_catalog(registry, &mut value);
    value_modifiers::include_catalog(registry, &mut value);
    atomic_commands::include_catalog(registry, &mut value);
    system_access::include_catalog(&mut value, systems, startup, reconcile);
    value
}
fn ordered(systems: Vec<RegisteredSystem>) -> Result<Vec<RegisteredSystem>, String> {
    let names: BTreeSet<_> = systems.iter().map(|s| s.descriptor.name.clone()).collect();
    let mut deps: BTreeMap<String, BTreeSet<String>> =
        names.iter().map(|n| (n.clone(), BTreeSet::new())).collect();
    for system in &systems {
        for name in &system.descriptor.after {
            if !names.contains(name) {
                return Err(format!(
                    "{} depends on unknown system {name}",
                    system.descriptor.name
                ));
            }
            deps.get_mut(&system.descriptor.name)
                .unwrap()
                .insert(name.clone());
        }
        for name in &system.descriptor.before {
            if !names.contains(name) {
                return Err(format!(
                    "{} orders before unknown system {name}",
                    system.descriptor.name
                ));
            }
            deps.get_mut(name)
                .unwrap()
                .insert(system.descriptor.name.clone());
        }
    }
    let mut remaining: BTreeMap<_, _> = systems
        .into_iter()
        .map(|s| (s.descriptor.name.clone(), s))
        .collect();
    let mut out = vec![];
    while !remaining.is_empty() {
        let next = remaining
            .keys()
            .find(|name| deps[*name].is_empty())
            .cloned()
            .ok_or("System ordering contains a cycle")?;
        out.push(remaining.remove(&next).unwrap());
        for set in deps.values_mut() {
            set.remove(&next);
        }
    }
    Ok(out)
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
enum ValidationOutput<'a> {
    Discard,
    Complete,
    Restore(&'a mut Option<entity_lifecycle::ProjectedScene>),
}

pub struct EngineWorld {
    pub(crate) derived_identity: Arc<()>,
    hierarchy: std::sync::Mutex<hierarchy::Hierarchy>,
    typed_query_cache: typed_queries::QueryCache,
    restore_projection: entity_lifecycle::RestoreProjection,
    ecs: EcsWorld,
    entities: BTreeMap<String, EntityMeta>,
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
    // Presentation-only discontinuities invalidate host interpolation history.
    presentation_epoch: u64,
    presentation_reset_epoch: u64,
    presentation_entity_versions: BTreeMap<String, u64>,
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
            typed_query_cache: typed_queries::QueryCache::default(),
            restore_projection: Default::default(),
            ecs,
            entities: BTreeMap::new(),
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
            presentation_epoch: 0,
            presentation_reset_epoch: 0,
            presentation_entity_versions: BTreeMap::new(),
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
        Ok(())
    }
    /// Copy selected entities from `self.ecs` into `dst_ecs` / `dst_entities`
    /// using an `ArchetypeId`-indexed table of `ComponentBinding::copy` hooks
    /// (zero JSON encode/decode).
    fn copy_entities_into(
        &self,
        dst_ecs: &mut EcsWorld,
        dst_entities: &mut BTreeMap<String, EntityMeta>,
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
        }
    }
    /// Clone this live world directly in Rust memory without JSON round-trip.
    fn clone_live(&self) -> Self {
        let mut ecs = EcsWorld::new();
        let tick_dirty = tick_dirty::TickDirty::new(&mut ecs);
        let mut entities = BTreeMap::new();
        self.copy_entities_into(&mut ecs, &mut entities, |_| false);
        let resources = self
            .registry
            .resources
            .iter()
            .map(|(name, binding)| (name.clone(), (binding.clone)(self.resources[name].as_ref())))
            .collect();
        let mut cloned = Self {
            derived_identity: Arc::new(()),
            hierarchy: hierarchy::new_hierarchy(),
            typed_query_cache: typed_queries::QueryCache::default(),
            restore_projection: Default::default(),
            ecs,
            entities,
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
            presentation_epoch: self.presentation_epoch.wrapping_add(1),
            presentation_reset_epoch: self.presentation_reset_epoch.wrapping_add(1),
            presentation_entity_versions: BTreeMap::new(),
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
        #[cfg(all(test, not(target_arch = "wasm32")))]
        drop(staging_setup);
        #[cfg(all(test, not(target_arch = "wasm32")))]
        let staging_decode = entity_lifecycle::staging_bench::enter(
            entity_lifecycle::staging_bench::Phase::EntityDecoding,
        );
        self.copy_entities_into(&mut ecs, &mut entities, |id| {
            removed.contains(id) || replace.contains_key(id)
        });
        let mut staged = Self {
            derived_identity: Arc::new(()),
            hierarchy: hierarchy::new_hierarchy(),
            typed_query_cache: typed_queries::QueryCache::default(),
            restore_projection: Default::default(),
            ecs,
            entities,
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
            presentation_epoch: 0,
            presentation_reset_epoch: 0,
            presentation_entity_versions: BTreeMap::new(),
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
    pub fn contains(&self, id: &str) -> bool {
        self.entities.contains_key(id)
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
            .retain(|id, _| self.entities.contains_key(id));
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
    pub fn parent(&self, id: &str) -> Option<&str> {
        self.entities.get(id).and_then(|m| m.parent.as_deref())
    }
    pub fn get<T: Component>(&self, id: &str) -> Option<&T> {
        // Dormant feature types need no UUID lookup. Bevy's membership registry
        // is authoritative across insertion, restoration and entity recycling.
        self.ecs.components().get_id(TypeId::of::<T>())?;
        self.entities
            .get(id)
            .and_then(|m| self.ecs.get::<T>(m.entity))
    }
    pub fn get_mut<T: Component<Mutability = Mutable>>(&mut self, id: &str) -> Option<&mut T> {
        self.ecs.components().get_id(TypeId::of::<T>())?;
        let entity = self.entities.get(id)?.entity;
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
        let meta = self
            .entities
            .get(id)
            .ok_or_else(|| format!("Unknown entity {id}"))?;
        (binding.encode_checked)(&self.ecs, meta.entity, name)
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
                    let meta = self
                        .entities
                        .get(id)
                        .ok_or_else(|| format!("Unknown entity {id}"))?;
                    last_entity = Some((id, meta.entity));
                    meta.entity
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
        let entity = self.entities.get(id).ok_or("Unknown entity")?.entity;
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
        let entity = self.entities.get(id).ok_or("Unknown entity")?.entity;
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
        if entities.keys().any(|id| self.entities.contains_key(id)) {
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
        let mut any_incoming_parent = false;
        for (id, def) in incoming {
            if !engine_model::is_canonical_uuid(id)
                || id == &self.scene_id
                || !is_valid_label(&def.label)
                || def.components.len() > engine_model::MAX_COMPONENTS_PER_ENTITY
            {
                return Ok(false);
            }
            if let Some(parent) = &def.parent {
                any_incoming_parent = true;
                if !engine_model::is_canonical_uuid(parent)
                    || (!self.entities.contains_key(parent) && !incoming.contains_key(parent))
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
        if !self.entities.contains_key(id) {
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
    pub fn scene(&self) -> Result<Scene, String> {
        self.scene_projection::<true>(None)
            .map(|(scene, _)| scene.expect("Materialized scene projection"))
    }

    /// Admit the component serialization that a scene projection would perform,
    /// without constructing a document that no caller will consume. Ordinary
    /// codecs still run exactly once in entity/component order, with their wire
    /// checks at the same positions. Only exact-registration, side-effect-free
    /// live adapters may omit an eligible payload. No scene callbacks consume
    /// this pass, so their payload-read declarations do not constrain omission.
    /// This checks neither semantic validators, assets, resources nor the world.
    #[doc(hidden)]
    pub fn check_component_projection(&self) -> Result<(), String> {
        self.scene_projection::<false>(None).map(|_| ())
    }

    fn scene_projection<const MATERIALIZE: bool>(
        &self,
        live_components: Option<&BTreeSet<String>>,
    ) -> Result<(Option<Scene>, engine_model::RuntimeValidationValues<'_>), String> {
        self.scene_projection_inner::<MATERIALIZE>(live_components, |_| false)
    }

    pub(crate) fn project_untouched_entities(
        &self,
        removed: &BTreeSet<String>,
        replaced: &BTreeMap<String, EntityDef>,
        live_components: Option<&BTreeSet<String>>,
    ) -> Result<(Scene, engine_model::RuntimeValidationValues<'_>), String> {
        let (scene, live) = self.scene_projection_inner::<true>(live_components, |id| {
            removed.contains(id) || replaced.contains_key(id)
        })?;
        Ok((scene.expect("Materialized untouched projection"), live))
    }

    fn scene_projection_inner<const MATERIALIZE: bool>(
        &self,
        live_components: Option<&BTreeSet<String>>,
        skip: impl Fn(&str) -> bool,
    ) -> Result<(Option<Scene>, engine_model::RuntimeValidationValues<'_>), String> {
        const PARALLEL_PROJECTION_THRESHOLD: usize = 512;
        const PARALLEL_PROJECTION_MIN_CHUNK: usize = 64;

        #[cfg(all(test, not(target_arch = "wasm32")))]
        let _staging_phase = entity_lifecycle::staging_bench::enter(
            entity_lifecycle::staging_bench::Phase::SceneEncoding,
        );
        let mut entities = BTreeMap::new();
        let mut live = if MATERIALIZE && live_components.is_some() {
            engine_model::RuntimeValidationValues::with_capacity(
                self.entities.len().saturating_mul(2),
            )
        } else {
            engine_model::RuntimeValidationValues::default()
        };
        let projection = if MATERIALIZE {
            live_components.map_or(Projection::Document, Projection::Validation)
        } else {
            Projection::Discard
        };
        let mut codecs = SceneCodecs::new(self, projection);
        if self.entities.len() >= PARALLEL_PROJECTION_THRESHOLD && parallel::worker_count() > 1 {
            let entries: Vec<(&String, &EntityMeta)> =
                self.entities.iter().filter(|(id, _)| !skip(id)).collect();
            if entries.len() >= PARALLEL_PROJECTION_THRESHOLD {
                codecs.precompute_all_archetypes();
                let ecs = &self.ecs;
                let codecs_ref = &codecs;
                if MATERIALIZE {
                    type ProjectedRow<'w> = (
                        &'w String,
                        EntityDef,
                        Vec<(&'w String, &'w (dyn Any + Sync))>,
                    );
                    let chunks: Vec<Result<Vec<ProjectedRow<'_>>, String>> = parallel::map_chunks(
                        entries.len(),
                        PARALLEL_PROJECTION_MIN_CHUNK,
                        |range| {
                            let mut rows = Vec::with_capacity(range.len());
                            for &(id, meta) in &entries[range] {
                                let mut components = BTreeMap::new();
                                let mut live_slots = Vec::new();
                                for slot in codecs_ref.for_entity_precomputed(meta.entity) {
                                    let name = slot.name;
                                    let binding = slot.binding;
                                    if let Some((_, value)) = slot.live {
                                        components.insert(name.clone(), Value::Null);
                                        live_slots.push((name, value));
                                        continue;
                                    }
                                    if let Some(value) =
                                        (binding.encode_checked)(ecs, meta.entity, name)?
                                    {
                                        components.insert(name.clone(), value);
                                    }
                                }
                                rows.push((
                                    id,
                                    EntityDef {
                                        label: meta.label.clone(),
                                        parent: meta.parent.clone(),
                                        components,
                                    },
                                    live_slots,
                                ));
                            }
                            Ok(rows)
                        },
                    );
                    for chunk in chunks {
                        for (id, entity_def, live_slots) in chunk? {
                            entities.insert(id.clone(), entity_def);
                            for (name, value) in live_slots {
                                live.insert_sync(id, name, value);
                            }
                        }
                    }
                } else {
                    parallel::try_for_each_chunk(
                        entries.len(),
                        PARALLEL_PROJECTION_MIN_CHUNK,
                        |range| -> Result<(), String> {
                            for &(_, meta) in &entries[range] {
                                for slot in codecs_ref.for_entity_precomputed(meta.entity) {
                                    if slot.live.is_some() {
                                        continue;
                                    }
                                    (slot.binding.check_wire)(ecs, meta.entity, slot.name)?;
                                }
                            }
                            Ok(())
                        },
                    )?;
                }
                return Ok((
                    MATERIALIZE.then(|| Scene {
                        schema_version: scene_projection::SCHEMA_VERSION,
                        id: self.scene_id.clone(),
                        label: self.scene_label.clone(),
                        entities,
                    }),
                    live,
                ));
            }
        }
        for (id, meta) in &self.entities {
            if skip(id) {
                continue;
            }
            let mut components = BTreeMap::new();
            for slot in codecs.for_entity(meta.entity) {
                let name = slot.name;
                let binding = slot.binding;
                if let Some((_, value)) = slot.live {
                    if MATERIALIZE {
                        // Membership remains complete. The private projection
                        // records exactly which nulls stand for borrowed values.
                        components.insert(name.clone(), Value::Null);
                        live.insert_sync(id, name, value);
                    }
                    continue;
                }
                if MATERIALIZE {
                    if let Some(value) = (binding.encode_checked)(&self.ecs, meta.entity, name)? {
                        components.insert(name.clone(), value);
                    }
                } else {
                    (binding.check_wire)(&self.ecs, meta.entity, name)?;
                }
            }
            if MATERIALIZE {
                entities.insert(
                    id.clone(),
                    EntityDef {
                        label: meta.label.clone(),
                        parent: meta.parent.clone(),
                        components,
                    },
                );
            }
        }
        Ok((
            MATERIALIZE.then(|| Scene {
                schema_version: scene_projection::SCHEMA_VERSION,
                id: self.scene_id.clone(),
                label: self.scene_label.clone(),
                entities,
            }),
            live,
        ))
    }
    fn validate_world_hierarchy_filtered(
        &self,
        diagnostics: &mut Vec<engine_model::Diagnostic>,
        skip: &impl Fn(&str) -> bool,
        reparent: Option<(&str, Option<&str>)>,
    ) {
        let effective_parent = |id: &str| -> Option<&str> {
            if let Some((target, new_parent)) = reparent
                && id == target
            {
                return new_parent.filter(|parent| !skip(parent));
            }
            self.entities
                .get(id)
                .and_then(|entity| entity.parent.as_deref())
                .filter(|parent| !skip(parent))
        };
        let mut finished = std::collections::HashSet::<&str>::new();
        let mut chain_vec = Vec::<&str>::new();
        let mut chain_set = std::collections::HashSet::<&str>::new();
        for start in self.entities.keys() {
            if skip(start) || effective_parent(start).is_none() {
                continue;
            }
            chain_vec.clear();
            chain_set.clear();
            let mut use_set = false;
            let mut current = Some(start.as_str());
            while let Some(id) = current {
                if finished.contains(id) {
                    break;
                }
                let duplicate = if use_set {
                    !chain_set.insert(id)
                } else if chain_vec.contains(&id) {
                    true
                } else {
                    chain_vec.push(id);
                    if chain_vec.len() == 16 {
                        use_set = true;
                        chain_set.extend(chain_vec.iter().copied());
                    }
                    false
                };
                if duplicate {
                    diagnostics.push(engine_model::Diagnostic::new(
                        "hierarchy_cycle",
                        format!(
                            "/entities/{}/parent",
                            engine_model::pointer_segment_escaped(id)
                        ),
                        "Entity parenting forms a cycle.",
                    ));
                    break;
                }
                current = effective_parent(id);
            }
            if use_set {
                finished.extend(chain_set.drain());
            } else {
                finished.extend(chain_vec.iter().copied());
            }
        }
    }
    /// Zero-Scene direct validation fast path when no scene validator is active
    /// and every present component type has an enabled, matching live validator.
    /// Runs eligibility and semantic validation in a single entity pass, bailing
    /// cleanly to `Ok(None)` on any ineligible value or structural limit violation
    /// so the caller falls back to `scene_projection` with bit-identical
    /// projection-first error ordering.
    fn validate_direct_live(
        &self,
        codecs: &[(
            bevy_ecs::component::ComponentId,
            &String,
            &ComponentBinding,
            &RuntimeComponentBinding,
        )],
    ) -> Result<Option<()>, String> {
        self.validate_direct_live_filtered(codecs, |_| false, None, false)
    }
    fn validate_direct_live_filtered(
        &self,
        codecs: &[(
            bevy_ecs::component::ComponentId,
            &String,
            &ComponentBinding,
            &RuntimeComponentBinding,
        )],
        skip: impl Fn(&str) -> bool + Sync,
        reparent: Option<(&str, Option<&str>)>,
        bail_on_error: bool,
    ) -> Result<Option<()>, String> {
        const PARALLEL_LIVE_VALIDATION_THRESHOLD: usize = 512;
        const PARALLEL_LIVE_VALIDATION_MIN_CHUNK: usize = 64;

        if self.entities.len() > engine_model::MAX_ENTITIES {
            return Ok(None);
        }
        #[cfg(all(test, not(target_arch = "wasm32")))]
        let _staging_phase = entity_lifecycle::staging_bench::enter(
            entity_lifecycle::staging_bench::Phase::ModelValidation,
        );
        let archetype_count = self.ecs.archetypes().len();
        let mut arch_ranges: Vec<Option<(usize, usize, bool)>> = vec![None; archetype_count];
        let mut arch_codecs = Vec::with_capacity(codecs.len().saturating_mul(2));
        let mut missing_requirements = Vec::new();
        // Resolve paths and validators once per component type.
        let mut validators = Vec::with_capacity(codecs.len());
        for (_, name, _, _) in codecs {
            let Some(validator) = self.registry.model.live_component_validator(name) else {
                return Ok(None);
            };
            validators.push((engine_model::pointer_segment_escaped(name), validator));
        }
        let codec_requires: Vec<Vec<(&str, Option<bevy_ecs::component::ComponentId>)>> = codecs
            .iter()
            .map(|(_, name, _, _)| {
                self.registry
                    .model
                    .component_requires(name)
                    .iter()
                    .map(|req| {
                        let req_id = self
                            .registry
                            .components
                            .get(req)
                            .and_then(|b| self.ecs.components().get_id(b.ty));
                        (req.as_str(), req_id)
                    })
                    .collect()
            })
            .collect();

        let mut diagnostics = Vec::new();
        engine_model::validate_id(&self.scene_id, "/id", &mut diagnostics);
        engine_model::validate_label(&self.scene_label, "/label", &mut diagnostics);
        if bail_on_error && !diagnostics.is_empty() {
            return Ok(None);
        }
        let ensure_entity_path = |path: &mut String, id: &str, canonical_uuid: bool| {
            if path.is_empty() {
                path.push_str("/entities/");
                if canonical_uuid {
                    path.push_str(id);
                } else {
                    path.push_str(&engine_model::pointer_segment_escaped(id));
                }
            }
        };

        let mut any_parent = false;
        if self.entities.len() >= PARALLEL_LIVE_VALIDATION_THRESHOLD && parallel::worker_count() > 1
        {
            let entries: Vec<(&String, &EntityMeta)> =
                self.entities.iter().filter(|(id, _)| !skip(id)).collect();
            if entries.len() >= PARALLEL_LIVE_VALIDATION_THRESHOLD {
                for archetype in self.ecs.archetypes().iter() {
                    if archetype.is_empty() {
                        continue;
                    }
                    let arch_idx = archetype.id().index();
                    let s = arch_codecs.len();
                    let mut has_live_assets = false;
                    for (codec_idx, &(comp_id, _, _, _)) in codecs.iter().enumerate() {
                        if archetype.contains(comp_id) {
                            if validators[codec_idx].1.has_live_asset_refs() {
                                has_live_assets = true;
                            }
                            let first = missing_requirements.len();
                            for &(name, id) in &codec_requires[codec_idx] {
                                if !id.is_some_and(|id| archetype.contains(id)) {
                                    missing_requirements.push(name);
                                }
                            }
                            arch_codecs.push((codec_idx, first..missing_requirements.len()));
                        }
                    }
                    arch_ranges[arch_idx] = Some((s, arch_codecs.len(), has_live_assets));
                }

                let ecs = &self.ecs;
                let entities_map = &self.entities;
                let scene_id = &self.scene_id;
                let arch_ranges_ref = &arch_ranges;
                let arch_codecs_ref = &arch_codecs;
                let missing_requirements_ref = &missing_requirements;
                let validators_ref = &validators;
                let skip_ref = &skip;

                let chunks = parallel::map_chunks(
                    entries.len(),
                    PARALLEL_LIVE_VALIDATION_MIN_CHUNK,
                    |range| -> Option<(Vec<engine_model::Diagnostic>, bool)> {
                        let mut chunk_diags = Vec::new();
                        let mut chunk_any_parent = false;
                        let mut path = String::new();
                        let mut last_valid_texture: Option<&str> = None;
                        for &(id, meta) in &entries[range] {
                            path.clear();
                            if !meta.canonical_uuid {
                                ensure_entity_path(&mut path, id, false);
                                engine_model::validate_id(id, &path, &mut chunk_diags);
                            }
                            if id == scene_id {
                                ensure_entity_path(&mut path, id, meta.canonical_uuid);
                                chunk_diags.push(engine_model::Diagnostic::new(
                                    "duplicate_id",
                                    &path,
                                    "The scene and an entity cannot share an ID.",
                                ));
                            }
                            if !meta.label_valid {
                                let before_label = chunk_diags.len();
                                engine_model::validate_label(&meta.label, "", &mut chunk_diags);
                                if chunk_diags.len() > before_label {
                                    ensure_entity_path(&mut path, id, meta.canonical_uuid);
                                    for diag in &mut chunk_diags[before_label..] {
                                        diag.path = format!("{path}/label");
                                    }
                                }
                            }
                            let effective_parent = if let Some((target, new_parent)) = reparent
                                && id == target
                            {
                                new_parent
                            } else {
                                meta.parent.as_deref()
                            };
                            if let Some(parent) = effective_parent {
                                chunk_any_parent = true;
                                let before_parent = chunk_diags.len();
                                engine_model::validate_id(parent, "", &mut chunk_diags);
                                let missing_parent =
                                    !entities_map.contains_key(parent) || skip_ref(parent);
                                if chunk_diags.len() > before_parent || missing_parent {
                                    ensure_entity_path(&mut path, id, meta.canonical_uuid);
                                    let parent_path = format!("{path}/parent");
                                    for diag in &mut chunk_diags[before_parent..] {
                                        diag.path = parent_path.clone();
                                    }
                                    if missing_parent {
                                        chunk_diags.push(engine_model::Diagnostic::new(
                                            "missing_parent",
                                            parent_path,
                                            format!("Parent entity {parent} does not exist."),
                                        ));
                                    }
                                }
                            }
                            if bail_on_error && !chunk_diags.is_empty() {
                                return None;
                            }
                            let entity = ecs.entity(meta.entity);
                            let arch_idx = entity.archetype().id().index();
                            let (start, end, has_live_assets) = arch_ranges_ref[arch_idx]
                                .expect("precomputed archetype covers live entity");
                            let members = &arch_codecs_ref[start..end];
                            if members.len() > engine_model::MAX_COMPONENTS_PER_ENTITY {
                                return None;
                            }
                            let mut visits = 0usize;
                            let mut references = 0usize;
                            let mut asset_error: Option<engine_model::Diagnostic> = None;
                            for &(codec_idx, ref missing) in members {
                                let (_, _, binding, adapter) = codecs[codec_idx];
                                match adapter.fast_kind {
                                    FastLiveKind::BuiltinTransform => {
                                        if let Some(t) = entity.get::<Transform>()
                                            && is_valid_builtin_transform(t)
                                        {
                                            if !missing.is_empty() {
                                                ensure_entity_path(
                                                    &mut path,
                                                    id,
                                                    meta.canonical_uuid,
                                                );
                                                for req_name in
                                                    &missing_requirements_ref[missing.clone()]
                                                {
                                                    chunk_diags.push(engine_model::Diagnostic::new(
                                                        "missing_component",
                                                        format!("{path}/components"),
                                                        format!(
                                                            "This entity requires component {req_name}."
                                                        ),
                                                    ));
                                                }
                                            }
                                            continue;
                                        }
                                    }
                                    FastLiveKind::BuiltinSprite => {
                                        let asset_budget_ok = !has_live_assets
                                            || asset_error.is_some()
                                            || (visits + 2
                                                <= engine_model::MAX_ASSET_REFERENCE_VISITS
                                                && references
                                                    < engine_model::MAX_RESOLVED_ASSET_REFERENCES);
                                        if asset_budget_ok
                                            && let Some(s) = entity.get::<Sprite>()
                                            && is_valid_builtin_sprite(s, &mut last_valid_texture)
                                        {
                                            if !missing.is_empty() {
                                                ensure_entity_path(
                                                    &mut path,
                                                    id,
                                                    meta.canonical_uuid,
                                                );
                                                for req_name in
                                                    &missing_requirements_ref[missing.clone()]
                                                {
                                                    chunk_diags.push(engine_model::Diagnostic::new(
                                                        "missing_component",
                                                        format!("{path}/components"),
                                                        format!(
                                                            "This entity requires component {req_name}."
                                                        ),
                                                    ));
                                                }
                                            }
                                            if has_live_assets && asset_error.is_none() {
                                                visits += 2;
                                                references += 1;
                                            }
                                            continue;
                                        }
                                    }
                                    FastLiveKind::BuiltinPresentation => {
                                        if let Some(p) = entity.get::<Presentation>()
                                            && p.role.len() <= 96
                                        {
                                            if !missing.is_empty() {
                                                ensure_entity_path(
                                                    &mut path,
                                                    id,
                                                    meta.canonical_uuid,
                                                );
                                                for req_name in
                                                    &missing_requirements_ref[missing.clone()]
                                                {
                                                    chunk_diags.push(engine_model::Diagnostic::new(
                                                        "missing_component",
                                                        format!("{path}/components"),
                                                        format!(
                                                            "This entity requires component {req_name}."
                                                        ),
                                                    ));
                                                }
                                            }
                                            continue;
                                        }
                                    }
                                    FastLiveKind::Generic => {}
                                }
                                let (segment, validator) = &validators_ref[codec_idx];
                                let value = (binding.read_ref)(entity)?;
                                if !(adapter.eligible)(value) {
                                    return None;
                                }
                                let live_diags = validator.validate_at(value, "")?;
                                if !live_diags.is_empty() {
                                    ensure_entity_path(&mut path, id, meta.canonical_uuid);
                                    for mut diag in live_diags {
                                        diag.path =
                                            format!("{path}/components/{segment}{}", diag.path);
                                        chunk_diags.push(diag);
                                    }
                                }
                                if !missing.is_empty() {
                                    ensure_entity_path(&mut path, id, meta.canonical_uuid);
                                    for req_name in &missing_requirements_ref[missing.clone()] {
                                        chunk_diags.push(engine_model::Diagnostic::new(
                                            "missing_component",
                                            format!("{path}/components"),
                                            format!("This entity requires component {req_name}."),
                                        ));
                                    }
                                }
                                if has_live_assets
                                    && asset_error.is_none()
                                    && validator.has_live_asset_refs()
                                {
                                    let asset_result = validator.validate_asset_refs(
                                        value,
                                        &mut visits,
                                        &mut references,
                                    )?;
                                    if let Err(mut error) = asset_result {
                                        ensure_entity_path(&mut path, id, meta.canonical_uuid);
                                        error.path =
                                            format!("{path}/components/{segment}{}", error.path);
                                        asset_error = Some(error);
                                    }
                                }
                            }
                            if let Some(error) = asset_error {
                                chunk_diags.push(error);
                            }
                            if bail_on_error && !chunk_diags.is_empty() {
                                return None;
                            }
                        }
                        Some((chunk_diags, chunk_any_parent))
                    },
                );

                for chunk in chunks {
                    let Some((chunk_diags, chunk_any_parent)) = chunk else {
                        return Ok(None);
                    };
                    any_parent |= chunk_any_parent;
                    diagnostics.extend(chunk_diags);
                }
                if any_parent {
                    self.validate_world_hierarchy_filtered(&mut diagnostics, &skip, reparent);
                }
                if !diagnostics.is_empty() {
                    if bail_on_error {
                        return Ok(None);
                    }
                    return Err(serde_json::to_string(&diagnostics).unwrap());
                }
                return Ok(Some(()));
            }
        }

        // Format `/entities/<id>` lazily only when an entity emits a diagnostic, avoiding
        // per-entity and per-component string formatting on valid frames.
        let mut path = String::new();
        let mut last_valid_texture: Option<&str> = None;
        for (id, meta) in &self.entities {
            if skip(id) {
                continue;
            }
            path.clear();
            if !meta.canonical_uuid {
                ensure_entity_path(&mut path, id, false);
                engine_model::validate_id(id, &path, &mut diagnostics);
            }
            if id == &self.scene_id {
                ensure_entity_path(&mut path, id, meta.canonical_uuid);
                diagnostics.push(engine_model::Diagnostic::new(
                    "duplicate_id",
                    &path,
                    "The scene and an entity cannot share an ID.",
                ));
            }
            if !meta.label_valid {
                let before_label = diagnostics.len();
                engine_model::validate_label(&meta.label, "", &mut diagnostics);
                if diagnostics.len() > before_label {
                    ensure_entity_path(&mut path, id, meta.canonical_uuid);
                    for diag in &mut diagnostics[before_label..] {
                        diag.path = format!("{path}/label");
                    }
                }
            }
            let effective_parent = if let Some((target, new_parent)) = reparent
                && id == target
            {
                new_parent
            } else {
                meta.parent.as_deref()
            };
            if let Some(parent) = effective_parent {
                any_parent = true;
                let before_parent = diagnostics.len();
                engine_model::validate_id(parent, "", &mut diagnostics);
                let missing_parent = !self.entities.contains_key(parent) || skip(parent);
                if diagnostics.len() > before_parent || missing_parent {
                    ensure_entity_path(&mut path, id, meta.canonical_uuid);
                    let parent_path = format!("{path}/parent");
                    for diag in &mut diagnostics[before_parent..] {
                        diag.path = parent_path.clone();
                    }
                    if missing_parent {
                        diagnostics.push(engine_model::Diagnostic::new(
                            "missing_parent",
                            parent_path,
                            format!("Parent entity {parent} does not exist."),
                        ));
                    }
                }
            }
            if bail_on_error && !diagnostics.is_empty() {
                return Ok(None);
            }
            let entity = self.ecs.entity(meta.entity);
            let archetype = entity.archetype();
            let arch_idx = archetype.id().index();
            let (start, end, has_live_assets) = *arch_ranges[arch_idx].get_or_insert_with(|| {
                let s = arch_codecs.len();
                let mut has_live_assets = false;
                for (codec_idx, &(comp_id, _, _, _)) in codecs.iter().enumerate() {
                    if archetype.contains(comp_id) {
                        if validators[codec_idx].1.has_live_asset_refs() {
                            has_live_assets = true;
                        }
                        // Record missing siblings per member so their diagnostics
                        // follow that member's own validation errors.
                        let first = missing_requirements.len();
                        for &(name, id) in &codec_requires[codec_idx] {
                            if !id.is_some_and(|id| archetype.contains(id)) {
                                missing_requirements.push(name);
                            }
                        }
                        arch_codecs.push((codec_idx, first..missing_requirements.len()));
                    }
                }
                (s, arch_codecs.len(), has_live_assets)
            });
            let members = &arch_codecs[start..end];
            if members.len() > engine_model::MAX_COMPONENTS_PER_ENTITY {
                return Ok(None);
            }
            let mut visits = 0usize;
            let mut references = 0usize;
            let mut asset_error: Option<engine_model::Diagnostic> = None;
            for &(codec_idx, ref missing) in members {
                let (_, _, binding, adapter) = codecs[codec_idx];
                match adapter.fast_kind {
                    FastLiveKind::BuiltinTransform => {
                        if let Some(t) = entity.get::<Transform>()
                            && is_valid_builtin_transform(t)
                        {
                            if !missing.is_empty() {
                                ensure_entity_path(&mut path, id, meta.canonical_uuid);
                                for req_name in &missing_requirements[missing.clone()] {
                                    diagnostics.push(engine_model::Diagnostic::new(
                                        "missing_component",
                                        format!("{path}/components"),
                                        format!("This entity requires component {req_name}."),
                                    ));
                                }
                            }
                            continue;
                        }
                    }
                    FastLiveKind::BuiltinSprite => {
                        let asset_budget_ok = !has_live_assets
                            || asset_error.is_some()
                            || (visits + 2 <= engine_model::MAX_ASSET_REFERENCE_VISITS
                                && references < engine_model::MAX_RESOLVED_ASSET_REFERENCES);
                        if asset_budget_ok
                            && let Some(s) = entity.get::<Sprite>()
                            && is_valid_builtin_sprite(s, &mut last_valid_texture)
                        {
                            if !missing.is_empty() {
                                ensure_entity_path(&mut path, id, meta.canonical_uuid);
                                for req_name in &missing_requirements[missing.clone()] {
                                    diagnostics.push(engine_model::Diagnostic::new(
                                        "missing_component",
                                        format!("{path}/components"),
                                        format!("This entity requires component {req_name}."),
                                    ));
                                }
                            }
                            if has_live_assets && asset_error.is_none() {
                                visits += 2;
                                references += 1;
                            }
                            continue;
                        }
                    }
                    FastLiveKind::BuiltinPresentation => {
                        if let Some(p) = entity.get::<Presentation>()
                            && p.role.len() <= 96
                        {
                            if !missing.is_empty() {
                                ensure_entity_path(&mut path, id, meta.canonical_uuid);
                                for req_name in &missing_requirements[missing.clone()] {
                                    diagnostics.push(engine_model::Diagnostic::new(
                                        "missing_component",
                                        format!("{path}/components"),
                                        format!("This entity requires component {req_name}."),
                                    ));
                                }
                            }
                            continue;
                        }
                    }
                    FastLiveKind::Generic => {}
                }
                let (segment, validator) = &validators[codec_idx];
                let Some(value) = (binding.read_ref)(entity) else {
                    return Ok(None);
                };
                if !(adapter.eligible)(value) {
                    return Ok(None);
                }
                let Some(live_diags) = validator.validate_at(value, "") else {
                    return Ok(None);
                };
                if !live_diags.is_empty() {
                    ensure_entity_path(&mut path, id, meta.canonical_uuid);
                    for mut diag in live_diags {
                        diag.path = format!("{path}/components/{segment}{}", diag.path);
                        diagnostics.push(diag);
                    }
                }
                if !missing.is_empty() {
                    ensure_entity_path(&mut path, id, meta.canonical_uuid);
                    for req_name in &missing_requirements[missing.clone()] {
                        diagnostics.push(engine_model::Diagnostic::new(
                            "missing_component",
                            format!("{path}/components"),
                            format!("This entity requires component {req_name}."),
                        ));
                    }
                }
                // Shared per-entity asset-reference budget matching `Scene::validate_registry_values`.
                // Deferred until after all component diagnostics on this entity so diagnostic order
                // and ineligible-value fallback remain identical.
                if has_live_assets && asset_error.is_none() && validator.has_live_asset_refs() {
                    let Some(asset_result) =
                        validator.validate_asset_refs(value, &mut visits, &mut references)
                    else {
                        return Ok(None);
                    };
                    if let Err(mut error) = asset_result {
                        ensure_entity_path(&mut path, id, meta.canonical_uuid);
                        error.path = format!("{path}/components/{segment}{}", error.path);
                        asset_error = Some(error);
                    }
                }
            }
            if let Some(error) = asset_error {
                diagnostics.push(error);
            }
            if bail_on_error && !diagnostics.is_empty() {
                return Ok(None);
            }
        }
        if any_parent {
            self.validate_world_hierarchy_filtered(&mut diagnostics, &skip, reparent);
        }
        if !diagnostics.is_empty() {
            if bail_on_error {
                return Ok(None);
            }
            return Err(serde_json::to_string(&diagnostics).unwrap());
        }
        Ok(Some(()))
    }
    pub(crate) fn present_codecs_and_names(
        &self,
    ) -> (
        Vec<(bevy_ecs::component::ComponentId, &String, &ComponentBinding)>,
        BTreeSet<&str>,
    ) {
        let non_empty: Vec<_> = self
            .ecs
            .archetypes()
            .iter()
            .filter(|archetype| !archetype.is_empty())
            .collect();
        if non_empty.is_empty() {
            return (Vec::new(), BTreeSet::new());
        }
        let components = self.ecs.components();
        let mut present_codecs = Vec::new();
        let mut present = BTreeSet::new();
        for (name, binding) in &self.registry.components {
            let Some(id) = components.get_id(binding.ty) else {
                continue;
            };
            if non_empty.iter().any(|archetype| archetype.contains(id)) {
                present.insert(name.as_str());
                present_codecs.push((id, name, binding));
            }
        }
        (present_codecs, present)
    }
    fn direct_live_codecs<'a>(
        &'a self,
        present_codecs: &[(
            bevy_ecs::component::ComponentId,
            &'a String,
            &'a ComponentBinding,
        )],
        present: &BTreeSet<&str>,
        live_names: &BTreeSet<String>,
    ) -> Option<
        Vec<(
            bevy_ecs::component::ComponentId,
            &'a String,
            &'a ComponentBinding,
            &'a RuntimeComponentBinding,
        )>,
    > {
        if self.registry.model.has_active_scene_validators(present)
            || live_names.len() < present_codecs.len()
        {
            return None;
        }
        let mut direct_codecs = Vec::with_capacity(present_codecs.len());
        for &(id, name, binding) in present_codecs {
            if live_names.contains(name)
                && let Some(adapter) = &binding.runtime_eligible
                && (!self.registry.model.component_has_asset_references(name)
                    || self.registry.model.component_has_live_asset_refs(name))
                && self.registry.model.runtime_validation_type(name) == Some(binding.ty)
                && self
                    .registry
                    .model
                    .runtime_component_registration_matches(name, &adapter.registration)
            {
                direct_codecs.push((id, name, binding, adapter));
            } else {
                return None;
            }
        }
        Some(direct_codecs)
    }
    fn validate_world_invariants(&self) -> Result<(), String> {
        self.validate_lifecycle()?;
        jobs::validate_world(self)?;
        spatial_overlaps::validate_world(self)?;
        swept_triggers::validate_world(self)?;
        self.validate_relationships()?;
        self.validate_change_tracking()
    }
    fn all_present_components_trusted_decode(&self) -> bool {
        let (present_codecs, _) = self.present_codecs_and_names();
        present_codecs
            .iter()
            .all(|(_, _, binding)| binding.trusted_decode)
    }
    /// Visit resources in canonical key order. Digest readers can release each
    /// encoded value before allocating the next one.
    fn checked_resources(&self) -> impl ExactSizeIterator<Item = Result<(&str, Value), String>> {
        self.registry.resources.iter().map(|(name, binding)| {
            let value = binding.encode_checked(name, self.resources[name].as_ref())?;
            Ok((name.as_str(), value))
        })
    }
    fn resource_values(&self) -> Result<BTreeMap<String, Value>, String> {
        self.checked_resources()
            .map(|row| row.map(|(name, value)| (name.to_owned(), value)))
            .collect()
    }
    pub fn validate(&self) -> Result<(), String> {
        self.validate_world_inner(None, ValidationOutput::Discard)
            .map(|_| ())
    }

    pub(crate) fn validate_and_scene(&self) -> Result<Scene, String> {
        self.validate_world_inner(None, ValidationOutput::Complete)
            .map(|scene| scene.expect("Materialized validated scene"))
    }

    fn validate_world_inner(
        &self,
        mut profiler: Option<&mut profiling::TickProfiler<'_>>,
        output: ValidationOutput<'_>,
    ) -> Result<Option<Scene>, String> {
        use profiling::observe_world_stage;
        let need_scene = matches!(output, ValidationOutput::Complete);
        observe_world_stage(&mut profiler, "invariants", || {
            self.validate_world_invariants()
        })?;
        let (present_codecs, present) = self.present_codecs_and_names();
        let live_names = self.registry.model.runtime_validation_components(&present);
        let direct_codecs_opt = self.direct_live_codecs(&present_codecs, &present, &live_names);
        let live_components = (!live_names.is_empty()).then_some(&live_names);
        let projected = observe_world_stage(&mut profiler, "projection", || {
            if direct_codecs_opt.is_some() {
                Ok(None)
            } else {
                let (scene, live) = self.scene_projection::<true>(live_components)?;
                Ok(Some((
                    scene.expect("Materialized validation projection"),
                    live,
                )))
            }
        })?;
        let validated_scene = observe_world_stage(&mut profiler, "model", || {
            if let Some(direct_codecs) = direct_codecs_opt.as_deref()
                && self.validate_direct_live(direct_codecs)?.is_some()
            {
                return Ok(None);
            }
            let (scene, live) = match projected {
                Some(pair) => pair,
                None => {
                    let (scene, live) = self.scene_projection::<true>(live_components)?;
                    (scene.expect("Materialized validation projection"), live)
                }
            };
            #[cfg(all(test, not(target_arch = "wasm32")))]
            let _staging_phase = entity_lifecycle::staging_bench::enter(
                entity_lifecycle::staging_bench::Phase::ModelValidation,
            );
            let errors = if live.is_empty() {
                scene.validate_with_registry(&self.registry.model)
            } else {
                scene.validate_runtime_projection(&self.registry.model, &live)
            };
            let had_live = !live.is_empty();
            if errors.is_empty() {
                if let ValidationOutput::Restore(slot) = output {
                    *slot = Some(entity_lifecycle::ProjectedScene::new(scene, &live));
                    return Ok(None);
                }
                Ok(need_scene.then_some((scene, had_live)))
            } else {
                Err(serde_json::to_string(&errors).unwrap())
            }
        })?;
        observe_world_stage(&mut profiler, "resources", || {
            for (name, binding) in &self.registry.resources {
                (binding.validate)(self.resources[name].as_ref())
                    .map_err(|e| format!("Resource {name}: {e}"))?;
            }
            Ok(())
        })?;
        if !need_scene {
            return Ok(None);
        }
        match validated_scene {
            Some((mut scene, had_live)) => {
                if had_live {
                    let live_codecs: Vec<_> = present_codecs
                        .iter()
                        .copied()
                        .filter(|(_, name, _)| live_names.contains(*name))
                        .collect();
                    for (id, entity_def) in &mut scene.entities {
                        let entity = self.entities[id].entity;
                        for &(_, name, binding) in &live_codecs {
                            if let Some(slot) = entity_def.components.get_mut(name)
                                && slot.is_null()
                                && let Some(value) =
                                    (binding.encode_checked)(&self.ecs, entity, name)?
                            {
                                *slot = value;
                            }
                        }
                    }
                }
                Ok(Some(scene))
            }
            None => Ok(Some(self.scene()?)),
        }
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
    /// Compute only the world matrix and decomposed transform for `id`, matching
    /// `presentation_row`'s exact transform calculation without reading or cloning
    /// any non-transform component.
    pub(crate) fn presentation_transform(
        &self,
        id: &str,
        meta: &EntityMeta,
    ) -> Result<(Transform, [[f32; 4]; 4]), String> {
        if meta.parent.is_none() {
            return self.root_presentation_transform(id, meta.entity);
        }
        let matrix = self.cached_world_matrix_for(id, meta.entity)?;
        let transform = Self::decompose_world_matrix(id, matrix)?;
        Ok((transform, matrix.to_cols_array_2d()))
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

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Checkpoint {
    pub format: u32,
    pub engine: String,
    pub catalog_hash: String,
    pub scene_revision: String,
    pub tick: u64,
    pub seed: u64,
    pub scene: Scene,
    pub resources: BTreeMap<String, Value>,
    pub events: Vec<GameEvent>,
    pub checksum: String,
}
impl Checkpoint {
    fn digest(&self) -> Result<String, String> {
        hash(&(
            self.format,
            &self.engine,
            &self.catalog_hash,
            &self.scene_revision,
            self.tick,
            self.seed,
            &self.scene,
            &self.resources,
            &self.events,
        ))
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Snapshot {
    pub tick: u64,
    pub seed: u64,
    pub scene_revision: String,
    pub state_hash: String,
    pub scene: Scene,
    pub resources: BTreeMap<String, Value>,
    pub entities: Vec<RenderEntity>,
    pub events: Vec<GameEvent>,
    pub fault: Option<String>,
}
/// Deterministic read-only summary of mutations recorded during the most recent `Engine::step`.
/// Diagnostics/observation only; never enters checkpoints, snapshots, or `state_hash`.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct StepDelta {
    pub tick: u64,
    pub changed_entities: Vec<String>,
    pub touched_resources: Vec<String>,
    pub event_count: usize,
}

#[derive(Clone, Default)]
struct LastStepRecord {
    has_stepped: bool,
    tick: u64,
    boundary: u32,
    this_run: u32,
    world_swapped: bool,
    structural: Vec<String>,
    touched_resource_indices: Vec<usize>,
    event_count: usize,
}

impl LastStepRecord {
    fn record(
        &mut self,
        world: &EngineWorld,
        boundary: bevy_ecs::change_detection::Tick,
        this_run: bevy_ecs::change_detection::Tick,
        world_swapped: bool,
        event_count: usize,
    ) {
        self.has_stepped = true;
        self.tick = world.tick;
        self.boundary = boundary.get();
        self.this_run = this_run.get();
        self.world_swapped = world_swapped;
        self.event_count = event_count;
        self.structural.clear();
        self.structural
            .extend(world.structural_changes().map(str::to_owned));
        self.touched_resource_indices.clear();
        if !world_swapped {
            let mut touched_iter = world.touched_resources().peekable();
            for (idx, name) in world.registry.resources.keys().enumerate() {
                if touched_iter.peek() == Some(&name.as_str()) {
                    self.touched_resource_indices.push(idx);
                    touched_iter.next();
                }
            }
        }
    }

    fn materialize(&self, world: &EngineWorld) -> StepDelta {
        if !self.has_stepped {
            return StepDelta {
                tick: world.tick,
                ..StepDelta::default()
            };
        }
        let mut changed_entities: Vec<String> = if self.world_swapped {
            world.entities.keys().cloned().collect()
        } else {
            let boundary = bevy_ecs::change_detection::Tick::new(self.boundary);
            let this_run = bevy_ecs::change_detection::Tick::new(self.this_run);
            let codecs: Vec<bevy_ecs::component::ComponentId> = world
                .registry
                .components
                .values()
                .filter_map(|binding| world.ecs.components().get_id(binding.ty))
                .collect();
            let mut out = Vec::new();
            for (id, meta) in &world.entities {
                let entity_ref = world.ecs.entity(meta.entity);
                let archetype = entity_ref.archetype();
                let changed = codecs.iter().any(|&comp_id| {
                    archetype.contains(comp_id)
                        && entity_ref
                            .get_change_ticks_by_id(comp_id)
                            .is_some_and(|ticks| ticks.is_changed(boundary, this_run))
                });
                if changed {
                    out.push(id.clone());
                }
            }
            out
        };
        if !self.structural.is_empty() {
            changed_entities.extend(self.structural.iter().cloned());
            changed_entities.sort_unstable();
            changed_entities.dedup();
        }
        let touched_resources: Vec<String> = if self.world_swapped {
            world.registry.resources.keys().cloned().collect()
        } else {
            let mut out = Vec::with_capacity(self.touched_resource_indices.len());
            let mut idx_iter = self.touched_resource_indices.iter().copied().peekable();
            for (idx, name) in world.registry.resources.keys().enumerate() {
                if idx_iter.peek() == Some(&idx) {
                    out.push(name.clone());
                    idx_iter.next();
                }
            }
            out
        };
        StepDelta {
            tick: self.tick,
            changed_entities,
            touched_resources,
            event_count: self.event_count,
        }
    }
}

pub struct Engine {
    world: EngineWorld,
    registry: Arc<Registry>,
    systems: Vec<RegisteredSystem>,
    reconcile: Vec<RegisteredSystem>,
    restore_validators: Vec<WorldValidator>,
    restore_validator_names: Arc<BTreeMap<usize, &'static str>>,
    catalog: Arc<Value>,
    fingerprint: String,
    source_revision: String,
    source_id: String,
    source_label: String,
    // The published rows and the dirty-row cache behind them (CONT-5).
    presentation: on_demand_presentation::OnDemandPresentation,
    fault: Option<String>,
    validation: validation_policy::ValidationSchedule,
    component_check: ComponentCheck,
    last_step: LastStepRecord,
}
impl Engine {
    pub fn world(&self) -> &EngineWorld {
        &self.world
    }
    pub fn tick(&self) -> u64 {
        self.world.tick
    }
    /// Borrow the opt-in `engine.sprite_batches@1` resource if registered.
    pub fn sprite_batches(&self) -> Option<&SpriteBatches2d> {
        self.world.sprite_batches()
    }
    pub fn seed(&self) -> u64 {
        self.world.seed
    }
    pub fn scene_revision(&self) -> &str {
        &self.source_revision
    }
    pub fn catalog(&self) -> Value {
        self.catalog.as_ref().clone()
    }
    /// Read-only component contracts for this exact runtime, including types
    /// installed by runtime plugins that are absent from authoring-only builds.
    pub fn model_registry(&self) -> &ComponentRegistry {
        &self.registry.model
    }
    pub fn catalog_hash(&self) -> &str {
        &self.fingerprint
    }
    pub fn application_identity(&self) -> Option<&str> {
        self.registry.application_identity.as_deref()
    }

    /// Number of callbacks in this engine's ordered complete-world restore
    /// validation pass. Indices are local to this exact constructed engine.
    #[doc(hidden)]
    pub fn restore_validator_count(&self) -> usize {
        self.restore_validators.len()
    }

    /// Run one actual registered restore callback for read-only diagnostics.
    /// This partial check does not run startup, step, ordinary world validation,
    /// or any other restore callback. Its success does not establish that the
    /// complete world or a checkpoint is valid. Normal validation is unchanged.
    #[doc(hidden)]
    pub fn validate_restore_validator(&self, index: usize) -> Result<(), String> {
        let validate = self.restore_validators.get(index).ok_or_else(|| {
            format!(
                "Restore validator index {index} is out of range for {} callbacks",
                self.restore_validators.len()
            )
        })?;
        validate(&self.world)
    }
    pub fn presentation(&self) -> Vec<RenderEntity> {
        self.presentation.published().to_vec()
    }
    /// The rows the latest successful step (or build, restore or edit) published, equal
    /// byte for byte to `EngineWorld::presentation` at that point. `engine_core` maintains
    /// them by dirty rows at each step (`PresentationMode`): reading this is free, so hosts
    /// read it every drawn frame and must not cache or rebuild presentation themselves. A
    /// presentation error quarantines the step that caused it and leaves the last good
    /// rows here.
    pub fn presentation_ref(&self) -> &[RenderEntity] {
        self.presentation.published()
    }
    /// Choose how steps maintain `presentation_ref`. Host configuration, never catalog
    /// identity or state, inherited by every engine built from this one. `DirtyRows` (the
    /// default) and `PerTick` publish identical bytes; `PerTick` is the pre-CONT-5 full
    /// rebuild, kept as a reference and kill switch.
    pub fn set_presentation_mode(&mut self, mode: PresentationMode) {
        self.presentation.set_mode(mode);
    }
    pub fn presentation_mode(&self) -> PresentationMode {
        self.presentation.mode()
    }
    /// Rows, dirty rows of the latest step, full passes and the latest full pass's reason.
    /// Deterministic summary of mutations recorded during the latest completed `step()`.
    /// Computed lazily on read with zero overhead when never queried.
    pub fn last_step_delta(&self) -> StepDelta {
        self.last_step.materialize(&self.world)
    }
    pub fn presentation_receipt(&self) -> PresentationReceipt {
        self.presentation.receipt()
    }

    /// Edit an independent checkpoint-restored candidate without stepping or
    /// startup. Failed edits leave the source untouched. The callback is trusted
    /// Rust like ordinary systems and must keep external side effects out.
    pub fn edited_candidate(
        &self,
        edit: impl FnOnce(&mut EngineWorld) -> Result<(), String>,
    ) -> Result<Self, String> {
        self.edited_candidate_with_resources(BTreeMap::new(), edit)
    }

    /// Admit coordinated entity/resource edits on a private restored candidate.
    /// All resources decode before edits; whole-world checks run after both.
    pub fn edited_candidate_with_resources(
        &self,
        replacements: BTreeMap<String, Value>,
        edit: impl FnOnce(&mut EngineWorld) -> Result<(), String>,
    ) -> Result<Self, String> {
        if self.fault.is_some() {
            return Err("Cannot checkpoint a faulted world".into());
        }
        self.world.validate()?;
        for validate in &self.restore_validators {
            validate(&self.world)?;
        }
        for system in &self.systems {
            processing::validate_system(&self.world, &system.descriptor)?;
        }
        let mut candidate_world = self.world.clone_live();
        for (name, value) in replacements {
            let binding = self
                .registry
                .resources
                .get(&name)
                .ok_or_else(|| format!("Unknown replacement resource {name}"))?;
            validate_wire_numbers(&value)?;
            let resource = (binding.decode)(&value)?;
            (binding.validate)(resource.as_ref())?;
            candidate_world.resources.insert(name.clone(), resource);
            candidate_world.record_resource_change(&name);
        }
        edit(&mut candidate_world)?;
        candidate_world.validate()?;
        let context = TickContext {
            tick: candidate_world.tick,
            dt: 0.,
            input: InputState::default(),
        };
        if !self.reconcile.is_empty() {
            for system in &self.reconcile {
                system
                    .invoke(&mut candidate_world, &context)
                    .map_err(|e| format!("Reconcile {}: {e}", system.descriptor.name))?;
            }
            candidate_world.validate()?;
        }
        for validate in &self.restore_validators {
            validate(&candidate_world)?;
        }
        let presentation = self
            .presentation
            .rebuilt(&candidate_world, FullPresentationReason::Edit)?;
        candidate_world.presentation_epoch = self.world.presentation_epoch;
        candidate_world.presentation_reset_epoch = self.world.presentation_reset_epoch;
        candidate_world.mark_presentation_discontinuity();
        let validation = self.validation.inherit(&candidate_world);
        Ok(Self {
            world: candidate_world,
            registry: self.registry.clone(),
            systems: self.systems.clone(),
            reconcile: self.reconcile.clone(),
            restore_validators: self.restore_validators.clone(),
            restore_validator_names: self.restore_validator_names.clone(),
            catalog: self.catalog.clone(),
            fingerprint: self.fingerprint.clone(),
            source_revision: self.source_revision.clone(),
            source_id: self.source_id.clone(),
            source_label: self.source_label.clone(),
            presentation,
            fault: None,
            validation,
            component_check: ComponentCheck::default(),
            last_step: LastStepRecord::default(),
        })
    }

    /// Atomically replace named registered resources without exposing mutable
    /// world access. Decode first, then check whole-world invariants and rebuild
    /// presentation. Returned validation errors restore every previous resource.
    /// As with other plugin callbacks, validators are trusted Rust code.
    pub fn replace_resources(
        &mut self,
        replacements: BTreeMap<String, Value>,
    ) -> Result<(), String> {
        if self.fault.is_some() {
            return Err("Cannot replace resources in a faulted world".into());
        }
        let mut decoded = BTreeMap::new();
        for (name, value) in replacements {
            let binding = self
                .registry
                .resources
                .get(&name)
                .ok_or_else(|| format!("Unknown replacement resource {name}"))?;
            validate_wire_numbers(&value).map_err(|error| format!("Resource {name}: {error}"))?;
            let resource =
                (binding.decode)(&value).map_err(|error| format!("Resource {name}: {error}"))?;
            (binding.validate)(resource.as_ref())
                .map_err(|error| format!("Resource {name}: {error}"))?;
            decoded.insert(name, resource);
        }
        let previous: BTreeMap<_, _> = decoded
            .into_iter()
            .map(|(name, value)| {
                let old = self
                    .world
                    .resources
                    .insert(name.clone(), value)
                    .expect("Replacement resource was registered and initialized");
                (name, old)
            })
            .collect();
        let validated = (|| {
            self.world.validate()?;
            for validate in &self.restore_validators {
                validate(&self.world)?;
            }
            self.presentation
                .rebuilt(&self.world, FullPresentationReason::ReplaceResources)
        })();
        match validated {
            Ok(presentation) => {
                for name in previous.keys() {
                    self.world.record_resource_change(name);
                }
                // A valid replacement can rewind journal history or change live
                // incarnations without a component mutation. External derived
                // observations must establish a new baseline after publication.
                if previous.contains_key(change_tracking::CHANGE_TRACKING)
                    || previous.contains_key(ENTITY_LIFECYCLE)
                {
                    self.world.mark_presentation_discontinuity();
                }
                self.presentation = presentation;
                self.validation
                    .reset(&self.world, ForcedValidation::Restore);
                Ok(())
            }
            Err(error) => {
                self.world.resources.extend(previous);
                Err(error)
            }
        }
    }
    pub fn step(&mut self, input: InputState) -> Result<(), String> {
        self.step_inner(input, None, None, None)
    }
    /// Run the same simulation schedule while collecting bounded event provenance.
    /// Observation does not change state hashes. On failure the trace includes the failing system.
    pub fn step_traced(&mut self, input: InputState) -> (Result<(), String>, Vec<SystemTrace>) {
        let mut trace = Vec::new();
        let result = self.step_inner(input, Some(&mut trace), None, None);
        (result, trace)
    }
    /// Observe selected registered values immediately around actual callbacks.
    /// This cannot see writes reverted within one callback or establish causality.
    /// Invalid selectors are rejected before any input or boundary work occurs.
    pub fn step_watched(
        &mut self,
        input: InputState,
        config: &SystemWatchConfig,
    ) -> (Result<(), String>, Vec<SystemTrace>) {
        if let Err(error) = self.validate_system_watch(config) {
            return (Err(error), Vec::new());
        }
        let mut trace = Vec::new();
        let result = self.step_inner(input, Some(&mut trace), None, Some(config));
        (result, trace)
    }
    /// Measure the identical schedule with a host-supplied monotonic clock.
    /// The report includes attempted work on failure and is never checkpointed.
    pub fn step_profiled(
        &mut self,
        input: InputState,
        now_ms: &mut dyn FnMut() -> f64,
    ) -> (Result<(), String>, TickProfile) {
        self.step_profiled_with_options(input, now_ms, ProfileOptions::default())
    }

    /// Profile a single step with optional child timings on the same host clock.
    pub fn step_profiled_with_options(
        &mut self,
        input: InputState,
        now_ms: &mut dyn FnMut() -> f64,
        options: ProfileOptions,
    ) -> (Result<(), String>, TickProfile) {
        let mut profiler = profiling::TickProfiler::new(self.tick(), now_ms, options);
        let result = self.step_inner(input, None, Some(&mut profiler), None);
        let report = profiler.finish(self.tick(), &result);
        (result, report)
    }
    fn step_inner(
        &mut self,
        mut input: InputState,
        mut trace: Option<&mut Vec<SystemTrace>>,
        mut profiler: Option<&mut profiling::TickProfiler<'_>>,
        watch: Option<&SystemWatchConfig>,
    ) -> Result<(), String> {
        let mut watch_budget = watch.map(system_watch::TraceBudget::new);
        profiling::observe_phase(&mut profiler, "input_admission", || {
            input.validate()?;
            for (name, value) in &input.actions {
                let action = self
                    .registry
                    .actions
                    .get(name)
                    .ok_or_else(|| format!("Unknown input action: {name}"))?;
                if *value < action.minimum || *value > action.maximum {
                    return Err(format!(
                        "Input action {name} is outside its registered range"
                    ));
                }
            }
            host_channels::check_admission(&self.registry.host_channels, &input)?;
            if let Some(fault) = &self.fault {
                return Err(format!("Session is faulted: {fault}"));
            }
            if self.world.tick >= MAX_TICK {
                return Err("Tick limit reached".into());
            }
            Ok(())
        })?;
        // F3: computed before the partition consumes the host-channel messages.
        let events_before = self.world.events_emitted;
        let host_message = self.validation.is_periodic() && !input.messages.is_empty() && {
            let channels = self.host_channels();
            input
                .messages
                .iter()
                .any(|message| channels.contains(&message.channel.as_str()))
        };
        let gameplay_admitted = self
            .admit_player_input(&mut input)
            .inspect_err(|error| self.fault = Some(error.clone()))?;
        host_channels::partition_and_dispatch(
            &mut self.world,
            &self.registry.host_channels,
            &mut input,
            gameplay_admitted,
        )
        .inspect_err(|error| self.fault = Some(error.clone()))?;
        scopes::expire(&mut self.world);
        value_modifiers::expire(&mut self.world);
        let domain_before = time::clock_samples(&self.world);
        if gameplay_admitted
            && self
                .world
                .resource::<deferred_commands::DeferredCommands>()
                .is_some()
        {
            profiling::observe_phase(&mut profiler, "deferred_commands", || {
                deferred_commands::flush(&mut self.world)
            })
            .inspect_err(|error| self.fault = Some(error.clone()))?;
        }
        // Deferred destruction must close action lifetimes before any job,
        // subscription or independent timer can publish at this boundary.
        scopes::expire(&mut self.world);
        value_modifiers::expire(&mut self.world);
        reservations::advance(&mut self.world);
        if gameplay_admitted && jobs::execution_enabled(&self.registry) {
            profiling::observe_phase(&mut profiler, "runtime_jobs", || {
                jobs::advance(&mut self.world)
            })
            .inspect_err(|error| self.fault = Some(error.clone()))?;
        }
        for boundary in &self.registry.message_boundaries {
            boundary(&mut self.world).inspect_err(|error| self.fault = Some(error.clone()))?;
        }
        if self.world.resource::<time::TimeState>().is_some() {
            profiling::observe_phase(&mut profiler, "time_domains", || {
                time::advance(&mut self.world, !gameplay_admitted)
            })
            .inspect_err(|error| self.fault = Some(error.clone()))?;
        }
        input_contexts::advance(&mut self.world, &mut input, gameplay_admitted)
            .inspect_err(|error| self.fault = Some(error.clone()))?;
        let gameplay_context = TickContext {
            tick: self.world.tick(),
            dt: 1. / TICK_HZ as f32,
            input,
        };
        for system in &self.systems {
            if system.descriptor.input_context.is_some()
                || system.descriptor.processing.is_some()
                || system.descriptor.owner.is_some()
            {
                processing::validate_system(&self.world, &system.descriptor)
                    .inspect_err(|error| self.fault = Some(error.clone()))?;
            }
            let Some(context) = processing::sample(
                &system.descriptor,
                &self.world,
                gameplay_admitted,
                &domain_before,
                &gameplay_context,
            ) else {
                continue;
            };
            let sampling = watch_budget.as_ref().is_none_or(|budget| budget.sampling());
            if trace.is_some() && sampling {
                self.world.trace_events = Some(Vec::new());
                self.world.trace_events_dropped = 0;
            }
            let before = watch
                .filter(|_| sampling)
                .map(|config| system_watch::sample(&self.world, config));
            let result = profiling::observe_system(&mut profiler, &system.descriptor.name, || {
                system.invoke(&mut self.world, &context)
            });
            if let Some(trace) = &mut trace {
                let watched = before.map(|before| {
                    system_watch::differences(
                        before,
                        system_watch::sample(&self.world, watch.unwrap()),
                    )
                });
                let record = SystemTrace {
                    system: system.descriptor.name.clone(),
                    tick: context.tick,
                    events: self.world.trace_events.take().unwrap_or_default(),
                    events_dropped: self.world.trace_events_dropped,
                    declared_reads: system.descriptor.reads.clone(),
                    declared_writes: system.descriptor.writes.clone(),
                    fault: result.as_ref().err().cloned(),
                    watched: watch.map(|_| watched.unwrap_or_default()),
                };
                if let Some(budget) = &mut watch_budget {
                    budget.push(trace, record);
                } else {
                    trace.push(record);
                }
            }
            if let Err(error) = result {
                self.fault = Some(format!("{}: {error}", system.descriptor.name));
                return Err(self.fault.clone().unwrap());
            }
        }
        if gameplay_admitted {
            self.world
                .record_previous_actions(&gameplay_context.input.actions);
        }
        // Validation policy (docs/validation-policy.md): complete-world validation at
        // every forced point, component-local checks of this step's writes otherwise.
        self.validation.read_marks_into_scratch(&self.world);
        let tick_after = self.world.tick + u64::from(gameplay_admitted);
        let periodic = self.validation.is_periodic();
        let full =
            self.validation
                .decide_from_scratch(self.world.tick, gameplay_admitted, host_message);
        let full = full.map(|reason| self.validation.begin_full(reason, tick_after));
        let mut projection = None;
        if full.is_some() {
            if periodic {
                profiling::skip_phase(&mut profiler, "component_validation");
            }
            let output = if self.world.registry.reuse_restore_projection {
                ValidationOutput::Restore(&mut projection)
            } else {
                ValidationOutput::Discard
            };
            if let Err(error) =
                profiling::observe_world_validation(&mut profiler, &self.world, output)
            {
                self.fault = Some(error.clone());
                return Err(error);
            }
        } else {
            self.validation.begin_partial();
            let check = &mut self.component_check;
            let world = &mut self.world;
            if let Err(error) =
                profiling::observe_phase(&mut profiler, "component_validation", || {
                    world.validate_changed(check)
                })
            {
                self.fault = Some(error.clone());
                return Err(error);
            }
            profiling::skip_phase(&mut profiler, "world_validation");
        }
        if gameplay_admitted {
            self.world.tick += 1;
        }
        if full.is_some() {
            let restored = self.world.restore_projection.with_scene(projection, || {
                profiling::observe_restore_validation(
                    &mut profiler,
                    &self.restore_validators,
                    &self.restore_validator_names,
                    &self.world,
                )
            });
            if let Err(error) = restored {
                self.fault = Some(error.clone());
                return Err(error);
            }
            // Clamp old bevy change ticks so a wrap can never hide a change.
            self.world.ecs.check_change_ticks();
        } else {
            profiling::skip_phase(&mut profiler, "restore_validation");
        }
        self.validation.finish_step();
        // Dirty rows (CONT-5): recompute the rows this step can have changed, commit only
        // when every row and modifier succeeded, so a fault keeps the last good list.
        let (world, presentation) = (&mut self.world, &mut self.presentation);
        profiling::observe_phase(&mut profiler, "presentation", || presentation.step(world))
            .inspect_err(|e| self.fault = Some(e.clone()))?;
        let step_end = self.world.ecs.read_change_tick();
        let step_boundary = bevy_ecs::change_detection::Tick::new(step_end.get().wrapping_sub(1));
        let event_count = (self.world.events_emitted - events_before) as usize;
        self.last_step.record(
            &self.world,
            step_boundary,
            step_end,
            self.world.world_swapped(),
            event_count,
        );
        self.world.finish_tick_dirty();
        Ok(())
    }

    /// Choose the release validation policy. Host configuration: never catalog
    /// identity, never checkpointed, inherited by every engine built from this one.
    /// `Full` is the default; only a release host sets `ValidationPolicy::for_build()`.
    pub fn set_validation_policy(&mut self, policy: ValidationPolicy) -> Result<(), String> {
        policy.check()?;
        self.validation.set_policy(policy, &self.world);
        Ok(())
    }
    pub fn validation_policy(&self) -> ValidationPolicy {
        self.validation.policy()
    }
    /// The schedule so far: policy, last Full tick, Full and partial step counts, step
    /// calls since the last Full step and why the last Full validation ran.
    pub fn validation_receipt(&self) -> ValidationReceipt {
        self.validation.receipt()
    }
    /// Complete-world validation now (F7), before a host writes a save. Unlike
    /// `checkpoint`, a failure quarantines the session exactly as a faulting step does.
    pub fn validate_full(&mut self) -> Result<ValidationReceipt, String> {
        if let Some(fault) = &self.fault {
            return Err(format!("Session is faulted: {fault}"));
        }
        let validated = (|| -> Result<(), String> {
            self.world.validate()?;
            for validate in &self.restore_validators {
                validate(&self.world)?;
            }
            Ok(())
        })();
        if let Err(error) = validated {
            self.fault = Some(error.clone());
            return Err(error);
        }
        self.validation.explicit(self.world.tick);
        Ok(self.validation.receipt())
    }
    /// What the latest component-local pass checked (O1 measurements). Diagnostics only.
    #[doc(hidden)]
    pub fn last_component_check(&self) -> &ComponentCheck {
        &self.component_check
    }
    pub fn advance(&mut self, ticks: u32, mut input: InputState) -> Result<(), String> {
        if ticks > MAX_ADVANCE_TICKS
            || self
                .tick()
                .checked_add(ticks as u64)
                .is_none_or(|t| t > MAX_TICK)
        {
            return Err("Advance exceeds tick limits".into());
        }
        input.validate()?;
        for (name, value) in &input.actions {
            let action = self
                .registry
                .actions
                .get(name)
                .ok_or_else(|| format!("Unknown input action: {name}"))?;
            if *value < action.minimum || *value > action.maximum {
                return Err(format!(
                    "Input action {name} is outside its registered range"
                ));
            }
        }
        for _ in 0..ticks {
            self.step(input.clone())?;
            input.messages.clear();
        }
        Ok(())
    }
    pub fn checkpoint(&self) -> Result<Checkpoint, String> {
        if self.fault.is_some() {
            return Err("Cannot checkpoint a faulted world".into());
        }
        let scene = self.world.validate_and_scene()?;
        for validate in &self.restore_validators {
            validate(&self.world)?;
        }
        let mut cp = Checkpoint {
            format: 1,
            engine: CORE_VERSION.into(),
            catalog_hash: self.fingerprint.clone(),
            scene_revision: self.source_revision.clone(),
            tick: self.tick(),
            seed: self.seed(),
            scene,
            resources: self.world.resource_values()?,
            events: self.world.events.clone(),
            checksum: String::new(),
        };
        cp.checksum = canonical_hash::state::checkpoint_hash(self, &cp.scene, &cp.resources)?;
        Ok(cp)
    }
    pub fn restore(&mut self, cp: Checkpoint) -> Result<(), String> {
        *self = self.restored_candidate(cp)?;
        Ok(())
    }

    /// Admit an independent checkpoint candidate against this immutable source
    /// and catalog. Startup never executes and the current world is untouched on
    /// both success and failure, so hosts may admit device assets before swapping.
    pub fn restored_candidate(&self, cp: Checkpoint) -> Result<Self, String> {
        if cp.format != 1
            || cp.engine != CORE_VERSION
            || cp.catalog_hash != self.fingerprint
            || cp.scene_revision != self.source_revision
            || cp.scene.id != self.source_id
            || cp.scene.label != self.source_label
        {
            return Err("Checkpoint scene or registration/schedule fingerprint mismatch".into());
        }
        if cp.tick > MAX_TICK
            || cp.seed > u32::MAX as u64
            || cp.events.len() > 256
            || cp.checksum != cp.digest()?
        {
            return Err("Invalid checkpoint bounds or checksum".into());
        }
        if cp.resources.keys().ne(self.registry.resources.keys()) {
            return Err("Checkpoint resource catalog mismatch".into());
        }
        let mut candidate = EngineWorld::from_scene(cp.scene, cp.seed, self.registry.clone())?;
        candidate.tick = cp.tick;
        candidate.events = cp.events;
        for (name, value) in cp.resources {
            let b = &self.registry.resources[&name];
            let resource = (b.decode)(&value)?;
            (b.validate)(resource.as_ref())?;
            candidate.resources.insert(name, resource);
        }
        // `from_scene` already validated `cp.scene` against the model registry and
        // every resource was validated above; skip redundant full-scene re-validation
        // when all present components use trusted built-in decoders.
        if candidate.all_present_components_trusted_decode() {
            candidate.validate_world_invariants()?;
        } else {
            candidate.validate()?;
        }
        for validate in &self.restore_validators {
            validate(&candidate)?;
        }
        for system in &self.systems {
            processing::validate_system(&candidate, &system.descriptor)?;
        }
        // Every replacement engine keeps the host's presentation mode and rebuilds every row.
        let presentation = self
            .presentation
            .rebuilt(&candidate, FullPresentationReason::Restore)?;
        candidate.presentation_epoch = self.world.presentation_epoch.wrapping_add(1);
        candidate.presentation_reset_epoch = self.world.presentation_reset_epoch.wrapping_add(1);
        // Every replacement engine (restore, saves, edits, pause toggles) keeps the
        // host's policy and watermarks; only the schedule state restarts here.
        let validation = self.validation.inherit(&candidate);
        Ok(Self {
            world: candidate,
            registry: self.registry.clone(),
            systems: self.systems.clone(),
            reconcile: self.reconcile.clone(),
            restore_validators: self.restore_validators.clone(),
            restore_validator_names: self.restore_validator_names.clone(),
            catalog: self.catalog.clone(),
            fingerprint: self.fingerprint.clone(),
            source_revision: self.source_revision.clone(),
            source_id: self.source_id.clone(),
            source_label: self.source_label.clone(),
            presentation,
            fault: None,
            validation,
            component_check: ComponentCheck::default(),
            last_step: LastStepRecord::default(),
        })
    }
    /// The authoritative digest from `snapshot()`, without projecting render entities.
    /// Reads the same wire-checked scene and resources, including fallible codecs.
    pub fn state_hash(&self) -> Result<String, String> {
        canonical_hash::state::hash(self)
    }

    fn hash_snapshot_state(
        &self,
        scene: &Scene,
        resources: &BTreeMap<String, Value>,
    ) -> Result<String, String> {
        hash(&(
            &self.source_revision,
            self.tick(),
            self.seed(),
            scene,
            resources,
            self.world.events(),
        ))
    }

    /// Does not validate (O3): a snapshot reads whatever the latest step left. Under
    /// `ValidationPolicy::Periodic` that world passed only the component-local checks
    /// unless `validation_receipt().skipped_since_full` is 0.
    pub fn snapshot(&self) -> Result<Snapshot, String> {
        let scene = self.world.scene()?;
        let resources = self.world.resource_values()?;
        let events = self.world.events.clone();
        let state_hash = self.hash_snapshot_state(&scene, &resources)?;
        Ok(Snapshot {
            tick: self.tick(),
            seed: self.seed(),
            scene_revision: self.source_revision.clone(),
            state_hash,
            scene,
            resources,
            entities: self.presentation(),
            events,
            fault: self.fault.clone(),
        })
    }
}
fn hash(value: &impl Serialize) -> Result<String, String> {
    canonical_hash(value)
}

/// Hash the semantic JSON value shared by native tools and JavaScript.
///
/// Object keys are sorted. Finite numbers use exact IEEE754 binary64 bits, so
/// integer 1 and floating 1.0 are equal, and signed zero is normalized because
/// JSON.stringify(-0) produces 0. No other floating-point bits are rounded.
/// Integers outside the JavaScript safe range must use decimal-string adapters.
/// This versioned encoding is a digest format, not JSON text serialization.
pub fn canonical_hash(value: &impl Serialize) -> Result<String, String> {
    canonical_hash::hash_streaming(value)
}

/// JSON is parsed by native tools and JavaScript. Large integers need explicit
/// decimal-string serde adapters instead of silently losing bits in browsers.
fn validate_wire_numbers(value: &Value) -> Result<(), String> {
    match value {
        Value::Number(number) => {
            const SAFE: u64 = 9_007_199_254_740_991;
            if number.as_u64().is_some_and(|v| v > SAFE)
                || number.as_i64().is_some_and(|v| v < -(SAFE as i64))
                || number.as_f64().is_some_and(|v| v.abs() > SAFE as f64)
            {
                return Err(
                    "Integer exceeds JavaScript safe range; use a decimal-string serde adapter"
                        .into(),
                );
            }
        }
        Value::Array(values) => {
            for value in values {
                validate_wire_numbers(value)?;
            }
        }
        Value::Object(values) => {
            for value in values.values() {
                validate_wire_numbers(value)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn transform_runtime_eligible(t: &Transform) -> bool {
    const SAFE: f64 = 9_007_199_254_740_991.0;
    t.translation
        .iter()
        .chain(&t.rotation)
        .chain(&t.scale)
        .all(|v| v.is_finite() && f64::from(*v).abs() <= SAFE)
}

fn validate_live_transform(t: &Transform, path: &str) -> Option<Vec<engine_model::Diagnostic>> {
    if !transform_runtime_eligible(t) {
        return None;
    }
    let mut diagnostics = Vec::new();
    engine_model::validate_transform_fields(
        [
            f64::from(t.translation[0]),
            f64::from(t.translation[1]),
            f64::from(t.translation[2]),
        ],
        [
            f64::from(t.rotation[0]),
            f64::from(t.rotation[1]),
            f64::from(t.rotation[2]),
            f64::from(t.rotation[3]),
        ],
        [
            f64::from(t.scale[0]),
            f64::from(t.scale[1]),
            f64::from(t.scale[2]),
        ],
        path,
        &mut diagnostics,
    );
    Some(diagnostics)
}

fn shape_runtime_eligible(s: &Shape) -> bool {
    const SAFE: f64 = 9_007_199_254_740_991.0;
    matches!(
        s.kind.as_str(),
        "box" | "sphere" | "capsule" | "cylinder" | "ring"
    ) && s
        .color
        .iter()
        .all(|v| v.is_finite() && f64::from(*v).abs() <= SAFE)
}

fn validate_live_shape(s: &Shape, path: &str) -> Option<Vec<engine_model::Diagnostic>> {
    if !shape_runtime_eligible(s) {
        return None;
    }
    let mut diagnostics = Vec::new();
    engine_model::validate_shape_color(
        [
            f64::from(s.color[0]),
            f64::from(s.color[1]),
            f64::from(s.color[2]),
        ],
        path,
        &mut diagnostics,
    );
    Some(diagnostics)
}

fn body_runtime_eligible(b: &Body) -> bool {
    matches!(b.kind.as_str(), "static" | "dynamic")
}

fn validate_live_body(b: &Body, _path: &str) -> Option<Vec<engine_model::Diagnostic>> {
    body_runtime_eligible(b).then(Vec::new)
}

fn sprite_runtime_eligible(s: &Sprite) -> bool {
    const SAFE: f64 = 9_007_199_254_740_991.0;
    let Sprite {
        texture: _,
        size,
        anchor,
        uv_rect,
        flip_x: _,
        flip_y: _,
        tint,
        layer: _,
        filter: _,
        orientation: _,
        pixel_scale: _,
        depth: _,
        alpha: _,
        outline_ids: _,
        blend: _,
    } = s;
    size.iter()
        .chain(anchor)
        .chain(uv_rect)
        .chain(tint)
        .all(|v| v.is_finite() && f64::from(*v).abs() <= SAFE)
}

fn validate_live_sprite(s: &Sprite, path: &str) -> Option<Vec<engine_model::Diagnostic>> {
    if !sprite_runtime_eligible(s) {
        return None;
    }
    Some(
        engine_model::validate_sprite_fields(
            &s.texture,
            &s.tint,
            s.layer,
            &s.filter,
            s.pixel_scale,
            &s.size,
            &s.anchor,
            &s.uv_rect,
        )
        .err()
        .map(|error| {
            vec![engine_model::Diagnostic::new(
                "invalid_component",
                path,
                error,
            )]
        })
        .unwrap_or_default(),
    )
}

fn validate_live_sprite_assets(
    s: &Sprite,
    visits: &mut usize,
    references: &mut usize,
) -> Result<(), engine_model::Diagnostic> {
    engine_model::validate_sprite_texture_asset_ref(&s.texture, visits, references)
}

fn tilemap_runtime_eligible(t: &Tilemap) -> bool {
    const SAFE: f64 = 9_007_199_254_740_991.0;
    t.tint
        .iter()
        .chain(t.tile_size.iter())
        .all(|v| v.is_finite() && f64::from(*v).abs() <= SAFE)
}

fn validate_live_tilemap(t: &Tilemap, path: &str) -> Option<Vec<engine_model::Diagnostic>> {
    if !tilemap_runtime_eligible(t) {
        return None;
    }
    Some(
        engine_model::validate_tilemap_fields(
            &t.texture,
            &t.tint,
            t.layer,
            &t.filter,
            &t.tile_size,
            t.atlas_columns,
            t.atlas_rows,
            t.columns,
            &t.tiles,
        )
        .err()
        .map(|error| {
            vec![engine_model::Diagnostic::new(
                "invalid_component",
                path,
                error,
            )]
        })
        .unwrap_or_default(),
    )
}

fn validate_live_tilemap_assets(
    t: &Tilemap,
    visits: &mut usize,
    references: &mut usize,
) -> Result<(), engine_model::Diagnostic> {
    engine_model::validate_sprite_texture_asset_ref(&t.texture, visits, references)
}

fn camera2d_runtime_eligible(c: &Camera2d) -> bool {
    const SAFE: f64 = 9_007_199_254_740_991.0;
    std::iter::once(&c.height)
        .chain(std::iter::once(&c.minimum_width))
        .chain(c.viewport_insets.iter())
        .chain(c.offset.iter())
        .all(|v| v.is_finite() && f64::from(*v).abs() <= SAFE)
}

fn validate_live_camera2d(c: &Camera2d, path: &str) -> Option<Vec<engine_model::Diagnostic>> {
    if !camera2d_runtime_eligible(c) {
        return None;
    }
    Some(
        engine_model::validate_camera2d_fields(
            c.height,
            c.minimum_width,
            &c.viewport_insets,
            &c.offset,
        )
        .err()
        .map(|error| {
            vec![engine_model::Diagnostic::new(
                "invalid_component",
                path,
                error,
            )]
        })
        .unwrap_or_default(),
    )
}

fn previous_actions_hash_eligible(value: &PreviousActions) -> bool {
    const SAFE: f64 = 9_007_199_254_740_991.0;
    value
        .actions
        .values()
        .all(|v| v.is_finite() && f64::from(*v).abs() <= SAFE)
}

fn sprite_batches_hash_eligible(value: &SpriteBatches2d) -> bool {
    const SAFE: f64 = 9_007_199_254_740_991.0;
    value.batches.iter().all(|batch| {
        batch.instances.iter().all(|inst| {
            inst.position
                .iter()
                .chain(std::iter::once(&inst.rotation))
                .chain(inst.size.iter())
                .chain(inst.anchor.iter())
                .chain(inst.uv_rect.iter())
                .chain(inst.tint.iter())
                .all(|v| v.is_finite() && f64::from(*v).abs() <= SAFE)
        })
    })
}

#[doc(hidden)]
#[inline]
pub fn f32_to_json_checked(v: f32, name: &str) -> Result<Value, String> {
    let f = f64::from(v);
    if let Some(n) = serde_json::Number::from_f64(f) {
        if f.abs() > 9_007_199_254_740_991.0 {
            return Err(format!(
                "Component {name}: Integer exceeds JavaScript safe range; use a decimal-string serde adapter"
            ));
        }
        Ok(Value::Number(n))
    } else {
        Ok(Value::Null)
    }
}

#[doc(hidden)]
#[inline]
pub fn u64_to_json_checked(v: u64, name: &str) -> Result<Value, String> {
    if v > 9_007_199_254_740_991 {
        return Err(format!(
            "Component {name}: Integer exceeds JavaScript safe range; use a decimal-string serde adapter"
        ));
    }
    Ok(Value::Number(v.into()))
}

fn encode_transform_checked(
    world: &EcsWorld,
    entity: Entity,
    name: &str,
) -> Result<Option<Value>, String> {
    let Some(t) = world.get::<Transform>(entity) else {
        return Ok(None);
    };
    let mut map = serde_json::Map::new();
    map.insert(
        "translation".into(),
        Value::Array(vec![
            f32_to_json_checked(t.translation[0], name)?,
            f32_to_json_checked(t.translation[1], name)?,
            f32_to_json_checked(t.translation[2], name)?,
        ]),
    );
    map.insert(
        "rotation".into(),
        Value::Array(vec![
            f32_to_json_checked(t.rotation[0], name)?,
            f32_to_json_checked(t.rotation[1], name)?,
            f32_to_json_checked(t.rotation[2], name)?,
            f32_to_json_checked(t.rotation[3], name)?,
        ]),
    );
    map.insert(
        "scale".into(),
        Value::Array(vec![
            f32_to_json_checked(t.scale[0], name)?,
            f32_to_json_checked(t.scale[1], name)?,
            f32_to_json_checked(t.scale[2], name)?,
        ]),
    );
    Ok(Some(Value::Object(map)))
}

fn encode_shape_checked(
    world: &EcsWorld,
    entity: Entity,
    name: &str,
) -> Result<Option<Value>, String> {
    let Some(s) = world.get::<Shape>(entity) else {
        return Ok(None);
    };
    let mut map = serde_json::Map::new();
    map.insert("kind".into(), Value::String(s.kind.clone()));
    map.insert(
        "color".into(),
        Value::Array(vec![
            f32_to_json_checked(s.color[0], name)?,
            f32_to_json_checked(s.color[1], name)?,
            f32_to_json_checked(s.color[2], name)?,
        ]),
    );
    Ok(Some(Value::Object(map)))
}

fn encode_body_checked(
    world: &EcsWorld,
    entity: Entity,
    _name: &str,
) -> Result<Option<Value>, String> {
    let Some(b) = world.get::<Body>(entity) else {
        return Ok(None);
    };
    let mut map = serde_json::Map::new();
    map.insert("kind".into(), Value::String(b.kind.clone()));
    map.insert("solid".into(), Value::Bool(b.solid));
    Ok(Some(Value::Object(map)))
}

fn encode_presentation_checked(
    world: &EcsWorld,
    entity: Entity,
    _name: &str,
) -> Result<Option<Value>, String> {
    let Some(p) = world.get::<Presentation>(entity) else {
        return Ok(None);
    };
    let mut map = serde_json::Map::new();
    map.insert("active".into(), Value::Bool(p.active));
    map.insert("role".into(), Value::String(p.role.clone()));
    Ok(Some(Value::Object(map)))
}

fn encode_mesh_checked(
    world: &EcsWorld,
    entity: Entity,
    _name: &str,
) -> Result<Option<Value>, String> {
    let Some(m) = world.get::<Mesh>(entity) else {
        return Ok(None);
    };
    let mut map = serde_json::Map::new();
    map.insert("asset".into(), Value::String(m.asset.clone()));
    if let Some(node_index) = m.node_index {
        map.insert("node_index".into(), Value::Number(node_index.into()));
    }
    Ok(Some(Value::Object(map)))
}

fn encode_sprite_checked(
    world: &EcsWorld,
    entity: Entity,
    name: &str,
) -> Result<Option<Value>, String> {
    let Some(s) = world.get::<Sprite>(entity) else {
        return Ok(None);
    };
    let mut map = serde_json::Map::new();
    map.insert("texture".into(), Value::String(s.texture.clone()));
    map.insert(
        "size".into(),
        Value::Array(vec![
            f32_to_json_checked(s.size[0], name)?,
            f32_to_json_checked(s.size[1], name)?,
        ]),
    );
    map.insert(
        "anchor".into(),
        Value::Array(vec![
            f32_to_json_checked(s.anchor[0], name)?,
            f32_to_json_checked(s.anchor[1], name)?,
        ]),
    );
    map.insert(
        "uv_rect".into(),
        Value::Array(vec![
            f32_to_json_checked(s.uv_rect[0], name)?,
            f32_to_json_checked(s.uv_rect[1], name)?,
            f32_to_json_checked(s.uv_rect[2], name)?,
            f32_to_json_checked(s.uv_rect[3], name)?,
        ]),
    );
    map.insert("flip_x".into(), Value::Bool(s.flip_x));
    map.insert("flip_y".into(), Value::Bool(s.flip_y));
    map.insert(
        "tint".into(),
        Value::Array(vec![
            f32_to_json_checked(s.tint[0], name)?,
            f32_to_json_checked(s.tint[1], name)?,
            f32_to_json_checked(s.tint[2], name)?,
            f32_to_json_checked(s.tint[3], name)?,
        ]),
    );
    map.insert("layer".into(), Value::Number(s.layer.into()));
    map.insert("filter".into(), Value::String(s.filter.clone()));
    if !s.orientation.is_default() {
        map.insert("orientation".into(), Value::String("camera_plane".into()));
    }
    if s.pixel_scale {
        map.insert("pixel_scale".into(), Value::Bool(true));
    }
    if !s.depth.is_default() {
        map.insert("depth".into(), Value::String("pivot".into()));
    }
    if !s.alpha.is_default() {
        map.insert("alpha".into(), Value::String("cutout".into()));
    }
    if !s.outline_ids {
        map.insert("outline_ids".into(), Value::Bool(false));
    }
    if !s.blend.is_default() {
        map.insert("blend".into(), Value::String("additive".into()));
    }
    Ok(Some(Value::Object(map)))
}

fn encode_tilemap_checked(
    world: &EcsWorld,
    entity: Entity,
    name: &str,
) -> Result<Option<Value>, String> {
    let Some(t) = world.get::<Tilemap>(entity) else {
        return Ok(None);
    };
    let mut map = serde_json::Map::new();
    map.insert("texture".into(), Value::String(t.texture.clone()));
    map.insert(
        "tile_size".into(),
        Value::Array(vec![
            f32_to_json_checked(t.tile_size[0], name)?,
            f32_to_json_checked(t.tile_size[1], name)?,
        ]),
    );
    map.insert(
        "atlas_columns".into(),
        Value::Number(t.atlas_columns.into()),
    );
    map.insert("atlas_rows".into(), Value::Number(t.atlas_rows.into()));
    map.insert("columns".into(), Value::Number(t.columns.into()));
    let mut tiles = Vec::with_capacity(t.tiles.len());
    for &cell in &t.tiles {
        tiles.push(match cell {
            Some(index) => Value::Number(index.into()),
            None => Value::Null,
        });
    }
    map.insert("tiles".into(), Value::Array(tiles));
    map.insert(
        "tint".into(),
        Value::Array(vec![
            f32_to_json_checked(t.tint[0], name)?,
            f32_to_json_checked(t.tint[1], name)?,
            f32_to_json_checked(t.tint[2], name)?,
            f32_to_json_checked(t.tint[3], name)?,
        ]),
    );
    map.insert("layer".into(), Value::Number(t.layer.into()));
    map.insert("filter".into(), Value::String(t.filter.clone()));
    Ok(Some(Value::Object(map)))
}

fn encode_camera2d_checked(
    world: &EcsWorld,
    entity: Entity,
    name: &str,
) -> Result<Option<Value>, String> {
    let Some(c) = world.get::<Camera2d>(entity) else {
        return Ok(None);
    };
    let mut map = serde_json::Map::new();
    map.insert("height".into(), f32_to_json_checked(c.height, name)?);
    map.insert(
        "minimum_width".into(),
        f32_to_json_checked(c.minimum_width, name)?,
    );
    map.insert(
        "viewport_insets".into(),
        Value::Array(vec![
            f32_to_json_checked(c.viewport_insets[0], name)?,
            f32_to_json_checked(c.viewport_insets[1], name)?,
            f32_to_json_checked(c.viewport_insets[2], name)?,
            f32_to_json_checked(c.viewport_insets[3], name)?,
        ]),
    );
    if c.offset[0] != 0. || c.offset[1] != 0. {
        map.insert(
            "offset".into(),
            Value::Array(vec![
                f32_to_json_checked(c.offset[0], name)?,
                f32_to_json_checked(c.offset[1], name)?,
            ]),
        );
    }
    Ok(Some(Value::Object(map)))
}

#[inline]
fn resource_f32_to_json_checked(v: f32, name: &str) -> Result<Value, String> {
    let f = f64::from(v);
    let Some(n) = serde_json::Number::from_f64(f) else {
        return Err(format!("Resource {name}: non-finite floating-point value"));
    };
    if f.abs() > 9_007_199_254_740_991.0 {
        return Err(format!(
            "Resource {name}: Integer exceeds JavaScript safe range; use a decimal-string serde adapter"
        ));
    }
    Ok(Value::Number(n))
}

#[inline]
fn resource_u64_to_json_checked(v: u64, name: &str) -> Result<Value, String> {
    if v > 9_007_199_254_740_991 {
        return Err(format!(
            "Resource {name}: Integer exceeds JavaScript safe range; use a decimal-string serde adapter"
        ));
    }
    Ok(Value::Number(v.into()))
}

fn encode_entity_lifecycle_checked(resource: &dyn Any, name: &str) -> Result<Value, String> {
    let lifecycle = resource
        .downcast_ref::<entity_lifecycle::EntityLifecycle>()
        .ok_or("Resource type mismatch")?;
    let mut map = serde_json::Map::new();
    map.insert(
        "serial".into(),
        resource_u64_to_json_checked(lifecycle.serial, name)?,
    );
    let mut gens = serde_json::Map::new();
    for (id, &generation) in &lifecycle.generations {
        gens.insert(id.clone(), resource_u64_to_json_checked(generation, name)?);
    }
    map.insert("generations".into(), Value::Object(gens));
    Ok(Value::Object(map))
}

fn encode_previous_actions_checked(resource: &dyn Any, name: &str) -> Result<Value, String> {
    let prev = resource
        .downcast_ref::<PreviousActions>()
        .ok_or("Resource type mismatch")?;
    let mut map = serde_json::Map::new();
    if !prev.actions.is_empty() {
        let mut actions = serde_json::Map::new();
        for (action, &value) in &prev.actions {
            actions.insert(action.clone(), resource_f32_to_json_checked(value, name)?);
        }
        map.insert("actions".into(), Value::Object(actions));
    }
    Ok(Value::Object(map))
}

fn encode_sprite_batches_checked(resource: &dyn Any, name: &str) -> Result<Value, String> {
    let batches = resource
        .downcast_ref::<SpriteBatches2d>()
        .ok_or("Resource type mismatch")?;
    let mut root = serde_json::Map::new();
    if !batches.batches.is_empty() {
        let mut out_batches = Vec::with_capacity(batches.batches.len());
        for batch in &batches.batches {
            let mut bmap = serde_json::Map::new();
            bmap.insert("texture".into(), Value::String(batch.texture.clone()));
            bmap.insert("filter".into(), Value::String(batch.filter.clone()));
            bmap.insert("layer".into(), Value::Number(batch.layer.into()));
            if !batch.blend.is_default() {
                bmap.insert("blend".into(), Value::String("additive".into()));
            }
            let mut out_instances = Vec::with_capacity(batch.instances.len());
            for inst in &batch.instances {
                let mut imap = serde_json::Map::new();
                if inst.id != 0 {
                    imap.insert("id".into(), Value::Number(inst.id.into()));
                }
                imap.insert(
                    "position".into(),
                    Value::Array(vec![
                        resource_f32_to_json_checked(inst.position[0], name)?,
                        resource_f32_to_json_checked(inst.position[1], name)?,
                        resource_f32_to_json_checked(inst.position[2], name)?,
                    ]),
                );
                if inst.rotation != 0. {
                    imap.insert(
                        "rotation".into(),
                        resource_f32_to_json_checked(inst.rotation, name)?,
                    );
                }
                imap.insert(
                    "size".into(),
                    Value::Array(vec![
                        resource_f32_to_json_checked(inst.size[0], name)?,
                        resource_f32_to_json_checked(inst.size[1], name)?,
                    ]),
                );
                imap.insert(
                    "anchor".into(),
                    Value::Array(vec![
                        resource_f32_to_json_checked(inst.anchor[0], name)?,
                        resource_f32_to_json_checked(inst.anchor[1], name)?,
                    ]),
                );
                imap.insert(
                    "uv_rect".into(),
                    Value::Array(vec![
                        resource_f32_to_json_checked(inst.uv_rect[0], name)?,
                        resource_f32_to_json_checked(inst.uv_rect[1], name)?,
                        resource_f32_to_json_checked(inst.uv_rect[2], name)?,
                        resource_f32_to_json_checked(inst.uv_rect[3], name)?,
                    ]),
                );
                imap.insert(
                    "tint".into(),
                    Value::Array(vec![
                        resource_f32_to_json_checked(inst.tint[0], name)?,
                        resource_f32_to_json_checked(inst.tint[1], name)?,
                        resource_f32_to_json_checked(inst.tint[2], name)?,
                        resource_f32_to_json_checked(inst.tint[3], name)?,
                    ]),
                );
                if inst.flip_x {
                    imap.insert("flip_x".into(), Value::Bool(true));
                }
                if inst.flip_y {
                    imap.insert("flip_y".into(), Value::Bool(true));
                }
                out_instances.push(Value::Object(imap));
            }
            bmap.insert("instances".into(), Value::Array(out_instances));
            out_batches.push(Value::Object(bmap));
        }
        root.insert("batches".into(), Value::Array(out_batches));
    }
    Ok(Value::Object(root))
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
mod sprite_live_validation_tests {
    use super::*;

    #[test]
    fn sprite_is_withheld_and_preserves_asset_reference_diagnostics() {
        let builder = EngineBuilder::new();
        let present = BTreeSet::from(["engine.transform3d@1", "engine.sprite@1"]);
        let withheld = builder
            .model_registry()
            .runtime_validation_components(&present);
        assert!(withheld.contains("engine.sprite@1"));

        // When light2d_receiver is present, presentation2d inspects sprite.orientation,
        // so engine.sprite@1 must stay materialized in JSON.
        let lit_present = BTreeSet::from([
            "engine.transform3d@1",
            "engine.sprite@1",
            engine_model::LIGHT2D_RECEIVER,
        ]);
        let lit_withheld = builder
            .model_registry()
            .runtime_validation_components(&lit_present);
        assert!(!lit_withheld.contains("engine.sprite@1"));

        // Invalid Sprite texture on a live world must emit both invalid_component and
        // invalid_asset_id with identical paths/messages to JSON validation.
        let id = "10000000-0000-4000-8000-000000000001";
        let scene = Scene {
            schema_version: 1,
            id: "10000000-0000-4000-8000-000000000000".into(),
            label: "Sprite live".into(),
            entities: BTreeMap::from([(
                id.into(),
                EntityDef {
                    label: "Actor".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (engine_model::TRANSFORM.into(), json!(Transform::default())),
                        (
                            "engine.sprite@1".into(),
                            json!(Sprite {
                                texture: "a".repeat(64),
                                ..Default::default()
                            }),
                        ),
                    ]),
                },
            )]),
        };
        let mut engine = builder.clone().build(scene, 0).unwrap();
        assert!(engine.world().validate().is_ok());

        // Mutate sprite texture in place to bypass insert validation and test world.validate().
        engine.world.get_mut::<Sprite>(id).unwrap().texture = "not-a-sha".into();
        let live_err = engine.world().validate().unwrap_err();
        let json_scene = engine.world().scene().unwrap();
        let json_diags = json_scene.validate_with_registry(builder.model_registry());
        let json_err = serde_json::to_string(&json_diags).unwrap();
        assert_eq!(live_err, json_err);
        assert!(live_err.contains("invalid_asset_id"), "{live_err}");
        assert!(
            live_err.contains("/components/engine.sprite@1/texture"),
            "{live_err}"
        );

        // Mixed-entity archetype (Sprite + Material, 2 asset-ref components) falls back
        // to JSON asset_references validation with exact diagnostic parity.
        let mixed_scene = Scene {
            schema_version: 1,
            id: "10000000-0000-4000-8000-000000000000".into(),
            label: "Mixed asset refs".into(),
            entities: BTreeMap::from([(
                id.into(),
                EntityDef {
                    label: "Mixed".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (engine_model::TRANSFORM.into(), json!(Transform::default())),
                        (
                            "engine.sprite@1".into(),
                            json!(Sprite {
                                texture: "a".repeat(64),
                                ..Default::default()
                            }),
                        ),
                        (
                            "engine.material@1".into(),
                            json!({
                                "color": [1.0, 1.0, 1.0],
                                "roughness": 0.5,
                                "metallic": 0.0,
                                "color_texture": "b".repeat(64)
                            }),
                        ),
                    ]),
                },
            )]),
        };
        let mut mixed_engine = builder.clone().build(mixed_scene, 0).unwrap();
        assert!(mixed_engine.world().validate().is_ok());
        mixed_engine.world.get_mut::<Sprite>(id).unwrap().texture = "bad-sprite-tex".into();
        let mixed_live_err = mixed_engine.world().validate().unwrap_err();
        let mixed_json_err = serde_json::to_string(
            &mixed_engine
                .world()
                .scene()
                .unwrap()
                .validate_with_registry(builder.model_registry()),
        )
        .unwrap();
        assert_eq!(mixed_live_err, mixed_json_err);
    }

    #[test]
    fn transform_only_dirty_rows_patch_in_place_with_exact_parity() {
        const ROOT: &str = "15200000-0000-4000-8000-000000000001";
        const CHILD: &str = "15200000-0000-4000-8000-000000000002";
        const LONE: &str = "15200000-0000-4000-8000-000000000003";

        let mut builder = EngineBuilder::new();
        builder
            .register_action("mode", "Step action mode", 0., 10.)
            .unwrap();
        builder
            .add_system(SystemDescriptor::new("move_entities"), |world, ctx| {
                let mode = ctx.input.action("mode") as u32;
                match mode {
                    1 => {
                        // Transform-only edit on root + lone; child moves via parent.
                        world.get_mut::<Transform>(ROOT).unwrap().translation[0] += 1.5;
                        world.get_mut::<Transform>(LONE).unwrap().translation[1] -= 0.75;
                    }
                    2 => {
                        // Non-transform edit on LONE + transform edit on ROOT.
                        world.get_mut::<Transform>(ROOT).unwrap().scale = [1.25, 1.25, 1.0];
                        world.get_mut::<Sprite>(LONE).unwrap().flip_x = true;
                    }
                    _ => {}
                }
                Ok(())
            })
            .unwrap();

        let scene = Scene {
            schema_version: 1,
            id: "15200000-0000-4000-8000-000000000000".into(),
            label: "Transform patch test".into(),
            entities: BTreeMap::from([
                (
                    ROOT.into(),
                    EntityDef {
                        label: "Root".into(),
                        parent: None,
                        components: BTreeMap::from([
                            (engine_model::TRANSFORM.into(), json!(Transform::default())),
                            (
                                "engine.sprite@1".into(),
                                json!(Sprite {
                                    texture: "a".repeat(64),
                                    ..Default::default()
                                }),
                            ),
                        ]),
                    },
                ),
                (
                    CHILD.into(),
                    EntityDef {
                        label: "Child".into(),
                        parent: Some(ROOT.into()),
                        components: BTreeMap::from([
                            (
                                engine_model::TRANSFORM.into(),
                                json!(Transform {
                                    translation: [2.0, 0.0, 0.0],
                                    ..Default::default()
                                }),
                            ),
                            (
                                "engine.sprite@1".into(),
                                json!(Sprite {
                                    texture: "b".repeat(64),
                                    ..Default::default()
                                }),
                            ),
                        ]),
                    },
                ),
                (
                    LONE.into(),
                    EntityDef {
                        label: "Lone".into(),
                        parent: None,
                        components: BTreeMap::from([
                            (engine_model::TRANSFORM.into(), json!(Transform::default())),
                            (
                                "engine.sprite@1".into(),
                                json!(Sprite {
                                    texture: "c".repeat(64),
                                    ..Default::default()
                                }),
                            ),
                        ]),
                    },
                ),
            ]),
        };

        let mut dirty = builder.clone().build(scene.clone(), 1).unwrap();
        let mut per_tick = builder.build(scene, 1).unwrap();
        per_tick.set_presentation_mode(PresentationMode::PerTick);

        // Step 0 closes the initial world_swapped boundary so subsequent steps run incrementally.
        dirty.step(InputState::default()).unwrap();
        per_tick.step(InputState::default()).unwrap();
        let baseline_full_passes = dirty.presentation_receipt().full_passes;

        // Step 1: transform-only on ROOT (+ propagated CHILD) and LONE -> all 3 transform-patched!
        let step1 = InputState {
            actions: BTreeMap::from([("mode".into(), 1.0)]),
            messages: Vec::new(),
        };
        dirty.step(step1.clone()).unwrap();
        per_tick.step(step1).unwrap();
        assert_eq!(
            dirty.presentation_receipt().full_passes,
            baseline_full_passes
        );
        assert_eq!(dirty.presentation.transform_patched_last_step, 3);
        assert_eq!(dirty.presentation_ref(), per_tick.presentation_ref());
        assert_eq!(
            dirty.presentation_ref(),
            dirty.world().presentation().unwrap().as_slice()
        );

        // Step 2: ROOT (+ propagated CHILD) transform-only, LONE sprite changed -> 2 patched, 1 full.
        let step2 = InputState {
            actions: BTreeMap::from([("mode".into(), 2.0)]),
            messages: Vec::new(),
        };
        dirty.step(step2.clone()).unwrap();
        per_tick.step(step2).unwrap();
        assert_eq!(
            dirty.presentation_receipt().full_passes,
            baseline_full_passes
        );
        assert_eq!(dirty.presentation.transform_patched_last_step, 2);
        assert_eq!(dirty.presentation_ref(), per_tick.presentation_ref());
    }

    #[test]
    fn root_presentation_transform_matches_cached_world_matrix_bit_for_bit() {
        let cases: &[(&str, Option<Transform>)] = &[
            ("default", Some(Transform::default())),
            (
                "pure_translation",
                Some(Transform {
                    translation: [3.5, -2.25, 0.125],
                    rotation: [0.0, 0.0, 0.0, 1.0],
                    scale: [1.0, 1.0, 1.0],
                }),
            ),
            (
                "neg_zero_translation_and_rot",
                Some(Transform {
                    translation: [-0.0, -0.0, -0.0],
                    rotation: [-0.0, 0.0, 0.0, 1.0],
                    scale: [1.0, 1.0, 1.0],
                }),
            ),
            (
                "rotated_and_scaled",
                Some(Transform {
                    translation: [1.5, -4.0, 2.25],
                    rotation: Quat::from_rotation_z(0.75).to_array(),
                    scale: [2.0, 0.5, 3.0],
                }),
            ),
            (
                "negative_scale",
                Some(Transform {
                    translation: [-1.0, 2.0, -3.0],
                    rotation: Quat::from_rotation_y(-1.1).to_array(),
                    scale: [-1.0, 2.0, 1.0],
                }),
            ),
            ("missing_transform", None),
        ];
        let mut entities = BTreeMap::new();
        for (idx, (_, tr)) in cases.iter().enumerate() {
            let id = format!("f0000000-0000-4000-8000-{:012x}", idx + 1);
            let mut components = BTreeMap::new();
            if tr.is_some() {
                components.insert(engine_model::TRANSFORM.into(), json!(Transform::default()));
            }
            entities.insert(
                id,
                EntityDef {
                    label: format!("Case {idx}"),
                    parent: None,
                    components,
                },
            );
        }
        let scene = Scene {
            schema_version: 1,
            id: "f0000000-0000-4000-8000-000000000000".into(),
            label: "Root transform parity".into(),
            entities,
        };
        let mut engine = EngineBuilder::new().build(scene, 1).unwrap();
        let world = &mut engine.world;
        for (idx, (label, tr)) in cases.iter().enumerate() {
            let id = format!("f0000000-0000-4000-8000-{:012x}", idx + 1);
            if let Some(tr) = tr {
                *world.get_mut::<Transform>(&id).unwrap() = tr.clone();
            }
            let entity = world.entities[&id].entity;
            let (fast_tr, fast_mat) = world.root_presentation_transform(&id, entity).unwrap();
            let oracle_mat = world.cached_world_matrix_for(&id, entity).unwrap();
            let oracle_tr = EngineWorld::decompose_world_matrix(&id, oracle_mat).unwrap();
            let oracle_mat = oracle_mat.to_cols_array_2d();
            assert_eq!(
                fast_tr.translation.map(f32::to_bits),
                oracle_tr.translation.map(f32::to_bits),
                "translation bits mismatch for {label}"
            );
            assert_eq!(
                fast_tr.rotation.map(f32::to_bits),
                oracle_tr.rotation.map(f32::to_bits),
                "rotation bits mismatch for {label}"
            );
            assert_eq!(
                fast_tr.scale.map(f32::to_bits),
                oracle_tr.scale.map(f32::to_bits),
                "scale bits mismatch for {label}"
            );
            for col in 0..4 {
                assert_eq!(
                    fast_mat[col].map(f32::to_bits),
                    oracle_mat[col].map(f32::to_bits),
                    "matrix col {col} bits mismatch for {label}"
                );
            }
        }
        // Non-finite pure translation must produce the exact same error as cached_world_matrix_for.
        let id = "f0000000-0000-4000-8000-000000000001";
        world.get_mut::<Transform>(id).unwrap().translation[0] = f32::NAN;
        let entity = world.entities[id].entity;
        let fast_err = world.root_presentation_transform(id, entity).unwrap_err();
        let oracle_err = world.cached_world_matrix_for(id, entity).unwrap_err();
        assert_eq!(fast_err, oracle_err);
    }

    #[test]
    fn deep_hierarchy_exceeding_stack_chain_spills_cleanly() {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(activation::ActivationPlugin).unwrap();
        let mut entities = BTreeMap::new();
        let depth = 24usize;
        for i in 0..depth {
            let id = format!("e0000000-0000-4000-8000-{:012x}", i + 1);
            let parent = (i > 0).then(|| format!("e0000000-0000-4000-8000-{:012x}", i));
            let components = BTreeMap::from([(
                engine_model::TRANSFORM.into(),
                json!(Transform {
                    translation: [1.0, 0.0, 0.0],
                    ..Default::default()
                }),
            )]);
            entities.insert(
                id,
                EntityDef {
                    label: format!("Node {i}"),
                    parent,
                    components,
                },
            );
        }
        let scene = Scene {
            schema_version: 1,
            id: "e0000000-0000-4000-8000-000000000000".into(),
            label: "Deep chain".into(),
            entities,
        };
        let engine = builder.build(scene, 1).unwrap();
        let leaf = format!("e0000000-0000-4000-8000-{:012x}", depth);
        let mat = engine.world().world_matrix(&leaf).unwrap();
        assert_eq!(mat.w_axis.x, depth as f32);
        assert!(engine.world().is_entity_active(&leaf));
        let pres = engine.world().presentation().unwrap();
        assert_eq!(pres.last().unwrap().translation[0], depth as f32);
    }

    #[test]
    fn render_entity_size_budget_and_json_wire_parity() {
        let size = std::mem::size_of::<RenderEntity>();
        assert!(
            size <= 640,
            "RenderEntity grew past 640-byte budget (got {size} bytes; pre-boxing baseline was 2928 bytes)"
        );
        // Minimal RenderEntity omits every None optional field on the wire.
        let minimal_json = json!({
            "id": "f0000000-0000-4000-8000-000000000001",
            "label": "Minimal",
            "kind": "box",
            "translation": [1.0, 2.0, 3.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [0.5, 0.25, 0.75],
            "role": "object",
            "active": true,
            "roughness": 0.5,
            "metallic": 0.0,
            "material_override": false
        });
        let minimal: RenderEntity = serde_json::from_value(minimal_json.clone()).unwrap();
        let minimal_out = serde_json::to_value(&minimal).unwrap();
        assert_eq!(minimal_out, minimal_json);
        assert_eq!(
            canonical_hash(&minimal).unwrap(),
            canonical_hash(&minimal_out).unwrap()
        );

        // Populated boxed optional fields serialize identically to their unboxed wire payloads.
        let hash64 = "a".repeat(64);
        let mut populated = minimal.clone();
        populated.sprite = Some(Box::new(Sprite {
            texture: hash64.clone(),
            ..Default::default()
        }));
        populated.tilemap = Some(Box::new(Tilemap {
            texture: hash64.clone(),
            columns: 2,
            tiles: vec![Some(0), None],
            ..Default::default()
        }));
        populated.camera2d = Some(Box::new(
            serde_json::from_value(json!({"height": 10.0})).unwrap(),
        ));
        populated.surface = Some(Box::new(engine_model::SurfaceDefinition {
            program: hash64.clone(),
            parameters: BTreeMap::new(),
        }));
        populated.render_pipeline = Some(Box::new(engine_model::RenderPipeline::default()));
        populated.material_features = Some(Box::new(RenderMaterialFeatures::default()));
        populated.light2d = Some(Box::new(engine_model::Light2dDefinition::default()));
        populated.light2d_environment = Some(Box::new(engine_model::Light2dEnvironment::default()));
        populated.light2d_receiver = Some(Box::new(engine_model::Light2dReceiver::default()));
        populated.pixel_snap = Some(Box::new(engine_model::PixelSnap::default()));
        populated.debug_draw = Some(Box::new(engine_model::DebugDraw::default()));
        populated.morph_weights = Some(Box::new(MorphWeights {
            weights: vec![0.25, 0.75],
        }));

        let populated_json = serde_json::to_value(&populated).unwrap();
        assert_eq!(
            populated_json["sprite"],
            serde_json::to_value(populated.sprite.as_deref().unwrap()).unwrap()
        );
        assert_eq!(
            populated_json["tilemap"],
            serde_json::to_value(populated.tilemap.as_deref().unwrap()).unwrap()
        );
        assert_eq!(
            populated_json["render_pipeline"],
            serde_json::to_value(populated.render_pipeline.as_deref().unwrap()).unwrap()
        );
        assert_eq!(
            populated_json["material_features"],
            serde_json::to_value(populated.material_features.as_deref().unwrap()).unwrap()
        );
        let round_trip: RenderEntity = serde_json::from_value(populated_json.clone()).unwrap();
        assert_eq!(round_trip, populated);
        assert_eq!(
            canonical_hash(&populated).unwrap(),
            canonical_hash(&populated_json).unwrap()
        );
    }

    #[test]
    fn fast_checked_component_and_resource_encoders_match_serde() {
        let mut ecs = EcsWorld::new();
        let hash64 = "c".repeat(64);
        let tilemap = Tilemap {
            texture: hash64.clone(),
            tile_size: [1.5, 2.0],
            atlas_columns: 4,
            atlas_rows: 2,
            columns: 3,
            tiles: vec![Some(0), None, Some(7)],
            tint: [1.0, 0.5, 0.25, 0.75],
            layer: -3,
            filter: "linear".into(),
        };
        let cam_default = Camera2d {
            height: 12.0,
            minimum_width: 8.0,
            viewport_insets: [1.0, 2.0, 3.0, 4.0],
            offset: [0.0, 0.0],
        };
        let cam_offset = Camera2d {
            offset: [0.25, -0.5],
            ..cam_default.clone()
        };
        let e1 = ecs.spawn((tilemap.clone(), cam_default.clone())).id();
        let e2 = ecs.spawn(cam_offset.clone()).id();
        assert_eq!(
            encode_tilemap_checked(&ecs, e1, "engine.tilemap@1")
                .unwrap()
                .unwrap(),
            serde_json::to_value(&tilemap).unwrap()
        );
        assert_eq!(
            encode_camera2d_checked(&ecs, e1, "engine.camera2d@1")
                .unwrap()
                .unwrap(),
            serde_json::to_value(&cam_default).unwrap()
        );
        assert_eq!(
            encode_camera2d_checked(&ecs, e2, "engine.camera2d@1")
                .unwrap()
                .unwrap(),
            serde_json::to_value(&cam_offset).unwrap()
        );

        let lifecycle = entity_lifecycle::EntityLifecycle {
            serial: 7,
            generations: BTreeMap::from([("00000000-0000-4000-8000-000000000001".into(), 3)]),
        };
        assert_eq!(
            encode_entity_lifecycle_checked(&lifecycle, ENTITY_LIFECYCLE).unwrap(),
            serde_json::to_value(&lifecycle).unwrap()
        );

        let prev_empty = PreviousActions::default();
        assert_eq!(
            encode_previous_actions_checked(&prev_empty, PREVIOUS_ACTIONS).unwrap(),
            serde_json::to_value(&prev_empty).unwrap()
        );
        let prev_nonempty = PreviousActions {
            actions: BTreeMap::from([("jump".into(), 1.0_f32), ("move_x".into(), -0.5_f32)]),
        };
        assert_eq!(
            encode_previous_actions_checked(&prev_nonempty, PREVIOUS_ACTIONS).unwrap(),
            serde_json::to_value(&prev_nonempty).unwrap()
        );

        let batches_empty = SpriteBatches2d::default();
        assert_eq!(
            encode_sprite_batches_checked(&batches_empty, SPRITE_BATCHES2D).unwrap(),
            serde_json::to_value(&batches_empty).unwrap()
        );
        let mut batches = SpriteBatches2d::default();
        batches.push_instance(
            &hash64,
            "nearest",
            2,
            engine_model::SpriteBlend::Alpha,
            engine_model::SpriteInstance2d::default(),
        );
        batches.push_instance(
            &hash64,
            "linear",
            -1,
            engine_model::SpriteBlend::Additive,
            engine_model::SpriteInstance2d {
                id: 42,
                position: [1.0, 2.0, 3.0],
                rotation: 0.5,
                size: [2.0, 4.0],
                anchor: [0.25, 0.75],
                uv_rect: [0.0, 0.0, 0.5, 0.5],
                tint: [1.0, 0.5, 0.25, 0.5],
                flip_x: true,
                flip_y: true,
            },
        );
        assert_eq!(
            encode_sprite_batches_checked(&batches, SPRITE_BATCHES2D).unwrap(),
            serde_json::to_value(&batches).unwrap()
        );

        let bad_prev = PreviousActions {
            actions: BTreeMap::from([("nan".into(), f32::NAN)]),
        };
        assert!(encode_previous_actions_checked(&bad_prev, PREVIOUS_ACTIONS).is_err());
    }

    #[test]
    fn parallel_direct_live_and_projected_validation_match_sequential_at_scale() {
        let mut entities = BTreeMap::new();
        for i in 0..640usize {
            entities.insert(
                format!("c1000000-0000-4000-8000-{i:012}"),
                EntityDef {
                    label: format!("Unit {i}"),
                    parent: None,
                    components: BTreeMap::from([
                        ("engine.transform3d@1".into(), json!(Transform::default())),
                        (
                            "engine.shape@1".into(),
                            json!({"kind":"box","color":[0.25,0.5,0.75]}),
                        ),
                        (
                            "engine.presentation@1".into(),
                            json!({"active":true,"role":"unit"}),
                        ),
                    ]),
                },
            );
        }
        let scene = Scene {
            schema_version: 1,
            id: "c0000000-0000-4000-8000-000000000000".into(),
            label: "Parallel direct-live validation parity".into(),
            entities,
        };
        let mut engine = EngineBuilder::new().build(scene.clone(), 11).unwrap();
        engine.step(InputState::default()).unwrap();

        // Inject invalid transforms in both early and late chunks and verify exact
        // diagnostic ordering matches full scene validation.
        let world = &mut engine.world;
        world
            .get_mut::<Transform>("c1000000-0000-4000-8000-000000000012")
            .unwrap()
            .scale = [0.0, 1.0, 1.0];
        world
            .get_mut::<Transform>("c1000000-0000-4000-8000-000000000610")
            .unwrap()
            .scale = [0.0, 1.0, 1.0];

        let direct_err = world.validate().unwrap_err();
        let projected_scene = world.scene().unwrap();
        let model_diags = projected_scene.validate_with_registry(&world.registry.model);
        let model_err = serde_json::to_string(&model_diags).unwrap();
        assert_eq!(direct_err, model_err);
        assert_eq!(model_diags.len(), 2);

        // Inject an ineligible NaN transform in the last chunk: direct-live must bail
        // cleanly so scene_projection produces the exact wire-number error.
        world
            .get_mut::<Transform>("c1000000-0000-4000-8000-000000000639")
            .unwrap()
            .translation[0] = f32::NAN;
        let nan_err = world.validate().unwrap_err();
        assert!(
            nan_err.contains("finite") || nan_err.contains("NaN") || nan_err.contains("wire"),
            "unexpected NaN error: {nan_err}"
        );
    }
}
