use crate::{
    Camera2d, Component, EngineBuilder, EngineWorld, MorphWeights, ProceduralMesh, RenderLight,
    RenderMaterialFeatures, RenderSkin, RenderSpriteSkin2d, Sprite, SystemWatchTrace, Tilemap,
    canonical_hash, processing, validate_wire_numbers,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{any::Any, collections::BTreeMap, sync::Arc};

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
    pub vat_crowd: Option<Box<engine_model::vat_crowd::VatCrowd>>,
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

pub(crate) fn validate_previous_actions(value: &PreviousActions) -> Result<(), String> {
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
        const MAX_INPUT_BYTES: usize = 64 * 1024;
        // Exact JSON-encoded string length (quotes + escape expansion) without allocating.
        #[inline]
        fn json_str_byte_len(s: &str) -> usize {
            let mut len = s.len() + 2;
            for &b in s.as_bytes() {
                if b == b'"' || b == b'\\' {
                    len += 1;
                } else if b < 0x20 {
                    len += match b {
                        b'\x08' | b'\x0c' | b'\n' | b'\r' | b'\t' => 1,
                        _ => 5,
                    };
                }
            }
            len
        }
        if self.messages.len() > 32 {
            return Err("Input admits at most 32 ordered messages per tick".into());
        }
        let mut payload_bytes = 0usize;
        let mut msg_envelope_upper = 0usize;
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
            let item_bytes = canonical_hash::json_byte_len(&message.payload)?;
            payload_bytes += item_bytes;
            if payload_bytes > MAX_INPUT_BYTES {
                return Err("Input message payloads exceed 64 KiB".into());
            }
            // `{"channel":<ch>,"entity":"<36-char-uuid>","payload":<val>},` = 72 fixed bytes.
            msg_envelope_upper += 72 + json_str_byte_len(&message.channel) + item_bytes;
        }
        if self.actions.len() > 128 {
            return Err(
                "Input actions must be finite wire-safe numbers; at most 128 named actions.".into(),
            );
        }
        // Conservative analytical upper bound for `{"actions":{...},"messages":[...]}`:
        // Base `{"actions":{}}` = 14 bytes; optional `,"messages":[]` = 14 bytes;
        // each action entry = key JSON len + `:` (1) + ryu f32 (<= 24) + `,` (1) = key + 26.
        let mut envelope_upper = 14usize;
        if !self.messages.is_empty() {
            envelope_upper += 14 + msg_envelope_upper;
        }
        for (k, v) in &self.actions {
            if k.is_empty() || k.len() > 96 || !v.is_finite() || f64::from(*v).abs() > SAFE {
                return Err(
                    "Input actions must be finite wire-safe numbers; at most 128 named actions."
                        .into(),
                );
            }
            envelope_upper += json_str_byte_len(k) + 26;
        }
        if envelope_upper <= MAX_INPUT_BYTES {
            Ok(())
        } else if canonical_hash::json_byte_len(self)? > MAX_INPUT_BYTES {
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
pub(crate) type ResourceValidator = Arc<dyn Fn(&dyn Any) -> Result<(), String> + Send + Sync>;
pub(crate) type MessageBoundary = fn(&mut EngineWorld) -> Result<(), String>;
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

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct EntityState {
    pub label: String,
    pub parent: Option<String>,
    pub components: BTreeMap<String, Value>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        EngineBuilder, Mesh, Shape, SystemDescriptor, Transform,
        typed_queries::{Read, TypedQuery, Write},
    };
    use serde_json::json;

    #[test]
    fn input_state_validate_analytical_bounds_match_exact_json_size_limit() {
        // Normal empty and populated inputs pass via fast analytical path.
        assert!(InputState::default().validate().is_ok());
        let mut typical = InputState::default();
        for i in 0..16 {
            typical.actions.insert(format!("action_{i}"), 0.5);
        }
        assert!(typical.validate().is_ok());
        assert!(canonical_hash::json_byte_len(&typical).unwrap() <= 64 * 1024);

        // Escaped control-character keys that push total JSON size right onto 64 KiB boundary.
        let mut near_limit = InputState::default();
        for i in 0..113 {
            let mut key = format!("{i:03}");
            key.push_str(&"\u{0001}".repeat(93));
            near_limit.actions.insert(key, 1.0);
        }
        let actual_len = canonical_hash::json_byte_len(&near_limit).unwrap();
        assert_eq!(near_limit.validate().is_ok(), actual_len <= 64 * 1024);

        // Adversarial payload crossing the exact 65536 vs 65537 byte boundary.
        let entity = "a1000000-0000-4000-8000-000000000001".to_owned();
        let make_msg_input = |pad_len: usize| InputState {
            actions: BTreeMap::from([("move".to_owned(), 1.0)]),
            messages: vec![InputMessage {
                channel: "test.channel@1".into(),
                entity: entity.clone(),
                payload: Value::String("x".repeat(pad_len)),
            }],
        };
        let base_len = canonical_hash::json_byte_len(&make_msg_input(0)).unwrap();
        let exact_pad = 64 * 1024 - base_len;
        let exact_ok = make_msg_input(exact_pad);
        assert_eq!(canonical_hash::json_byte_len(&exact_ok).unwrap(), 64 * 1024);
        assert!(exact_ok.validate().is_ok());

        let one_over = make_msg_input(exact_pad + 1);
        assert_eq!(
            canonical_hash::json_byte_len(&one_over).unwrap(),
            64 * 1024 + 1
        );
        assert_eq!(
            one_over.validate().unwrap_err(),
            "Input envelope exceeds 64 KiB"
        );
    }

    #[test]
    fn engine_world_fine_grained_epochs_track_all_mutation_paths() {
        #[derive(Clone, Default, Serialize, Deserialize)]
        struct Score {
            points: u32,
        }

        const E1: &str = "b1000000-0000-4000-8000-000000000001";
        const E2: &str = "b1000000-0000-4000-8000-000000000002";
        let mesh_a = "a".repeat(64);
        let mesh_b = "b".repeat(64);

        let mut builder = EngineBuilder::new();
        builder
            .register_resource("game.score@1", Score::default(), |_| Ok(()))
            .unwrap();
        builder
            .add_system(
                SystemDescriptor::new("move_transform").writes(engine_model::TRANSFORM),
                |world, _| {
                    if let Some(t) = world.get_mut::<Transform>(E1) {
                        t.translation[0] += 0.5;
                    }
                    Ok(())
                },
            )
            .unwrap();
        let scene: engine_model::Scene = serde_json::from_value(json!({
            "schema_version": 1,
            "id": "b1000000-0000-4000-8000-000000000099",
            "label": "Epoch fixture",
            "entities": {
                E1: {
                    "label": "Hero",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {"translation": [0, 0, 0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]},
                        "engine.shape@1": {"kind": "box", "color": [1, 1, 1]},
                        "engine.mesh@1": {"asset": mesh_a}
                    }
                }
            }
        }))
        .unwrap();
        let mut engine = builder.build(scene, 7).unwrap();

        // Stepping a Transform-only system must NOT bump asset_ref, ui, audio, input_map, or persistent epochs.
        let asset_before = engine.world().asset_ref_epoch();
        let ui_before = engine.world().ui_mutation_epoch();
        let audio_before = engine.world().audio_mutation_epoch();
        let input_before = engine.world().input_map_epoch();
        let persistent_before = engine.world().persistent_epoch();
        let pt_before = engine.world().particle_trail_epoch();
        engine.step(InputState::default()).unwrap();
        assert_eq!(engine.world().asset_ref_epoch(), asset_before);
        assert_eq!(engine.world().ui_mutation_epoch(), ui_before);
        assert_eq!(engine.world().audio_mutation_epoch(), audio_before);
        assert_eq!(engine.world().input_map_epoch(), input_before);
        assert_eq!(engine.world().persistent_epoch(), persistent_before);
        assert!(engine.world().particle_trail_epoch() > pt_before);

        // Mutating an asset-ref component via get_mut, get_mut_by_handle, insert, and TypedQuery bumps asset_ref_epoch.
        let mut world = engine.world().clone_live();
        let a0 = world.asset_ref_epoch();
        world.get_mut::<Mesh>(E1).unwrap().asset = mesh_b.clone();
        let a1 = world.asset_ref_epoch();
        assert!(a1 > a0);

        let handle = world.entity_handle(E1).unwrap();
        world.get_mut_by_handle::<Mesh>(handle).unwrap().asset = mesh_a.clone();
        let a2 = world.asset_ref_epoch();
        assert!(a2 > a1);

        world
            .insert(
                E1,
                Mesh {
                    asset: mesh_b.clone(),
                    node_index: None,
                },
            )
            .unwrap();
        let a3 = world.asset_ref_epoch();
        assert!(a3 > a2);

        let mut query = TypedQuery::<(Write<Mesh>, Read<Shape>)>::new();
        query
            .for_each(&mut world, |_, (mesh, _)| {
                mesh.asset = mesh_a.clone();
                Ok(())
            })
            .unwrap();
        let a4 = world.asset_ref_epoch();
        assert!(a4 > a3);

        // Mutating a game resource bumps ui_mutation_epoch without bumping ui_component_epoch.
        let ui_comp_before = world.ui_component_epoch();
        let ui_mut_before = world.ui_mutation_epoch();
        world.resource_mut::<Score>().unwrap().points += 10;
        assert_eq!(world.ui_component_epoch(), ui_comp_before);
        assert!(world.ui_mutation_epoch() > ui_mut_before);

        // Structural spawn/despawn and fast snapshot restore bump all epochs.
        let snap = world.fast_snapshot();
        let topo_before = world.topology_epoch();
        world
            .spawn(
                E2,
                serde_json::from_value(json!({
                    "label": "Spawned",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {"translation": [0, 0, 0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]},
                        "engine.shape@1": {"kind": "box", "color": [0.5, 0.5, 0.5]}
                    }
                }))
                .unwrap(),
            )
            .unwrap();
        assert!(world.topology_epoch() > topo_before);
        let swap_before = world.world_swap_epoch();
        world.fast_restore(&snap).unwrap();
        assert!(world.world_swap_epoch() > swap_before);
    }
}
