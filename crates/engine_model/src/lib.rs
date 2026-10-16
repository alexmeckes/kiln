//! Validated, versioned authoring data shared by the runtime and developer tools.
//!
//! The component catalog describes the engine's supported authoring subset. It is
//! deliberately not advertised as a full JSON Schema implementation.

use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
mod asset_references;
mod entity_references;
pub use entity_references::EntityReference;
mod convex2d;
mod tile_collision;
pub use asset_references::{
    AssetKind, AssetPathSegment, AssetReferenceDeclaration, MAX_ASSET_REFERENCE_COLLECTION,
    MAX_ASSET_REFERENCE_DECLARATIONS, MAX_ASSET_REFERENCE_DEPTH, MAX_ASSET_REFERENCE_POINTER_BYTES,
    MAX_ASSET_REFERENCE_VISITS, MAX_RESOLVED_ASSET_REFERENCES, ResolvedAssetReference,
    asset_reference_limits,
};
pub use convex2d::validate_convex_polygon2d;
pub use tile_collision::{TileCollisionShape, validate_tile_collision_shape};
mod lighting2d;
mod material;
pub use lighting2d::{
    LIGHT2D, LIGHT2D_ENVIRONMENT, LIGHT2D_OCCLUDER, LIGHT2D_RECEIVER, Light2dDefinition,
    Light2dEnvironment, Light2dOccluder, Light2dReceiver, MAX_LIGHTS2D, MAX_OCCLUDER_EDGES2D,
    MAX_OCCLUDERS2D, lighting2d_occluder_vertices, validate_lighting2d_matrix,
    validate_lighting2d_scene,
};
mod presentation2d;
pub use material::{
    AlphaMode, LightDefinition, LightKind, MaterialFeatures, MaterialTextureTransforms,
    TextureTransform,
};
mod decals;
mod environment;
pub use decals::{DECAL, DecalDefinition, MAX_DECALS};
pub use environment::{
    ENVIRONMENT_LIGHTING, EnvironmentLighting, LIGHTMAP, Lightmap, MAX_REFLECTION_PROBES,
    REFLECTION_PROBE, ReflectionProbe,
};
mod terrain;
pub use terrain::{
    MAX_TERRAIN_SAMPLES, MAX_TERRAINS, TERRAIN, TerrainBrush, TerrainDefinition, TerrainLayer,
    TerrainMesh, TerrainProjection, TerrainTexture, TerrainVertex,
};
mod render_detail;
mod render_extension_validation;
pub use render_detail::{LodDefinition, MeshLevel, MeshLodDefinition};
mod render_pipeline;
pub use render_pipeline::{
    BloomSettings, HdrMode, MAX_RENDER_VIEW_PIXELS, MAX_RENDER_VIEWS, MAX_SURFACE_PARAMETERS,
    PostProcessSettings, RenderPipeline, RenderView, RenderViewCamera, SurfaceDefinition,
    TransparencyMode, ViewProjection,
};
mod validation;
pub use presentation2d::{Camera2d, MAX_2D_QUADS, Sprite, Tilemap};
pub use validation::ValidationContext;

pub const TRANSFORM: &str = "engine.transform3d@1";
pub const SHAPE: &str = "engine.shape@1";
pub const BODY: &str = "engine.body@1";
pub const PLAYER: &str = "game.player@1";
pub const PICKUP: &str = "game.pickup@1";
pub const ENEMY: &str = "game.enemy@1";
pub const MAX_ENTITIES: usize = 4096;
pub const MAX_LABEL_CHARS: usize = 96;
pub const MAX_JSON_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_COMPONENTS_PER_ENTITY: usize = 64;

/// Parse bounded structured source without silently overwriting duplicate keys.
/// Composite documents use this before decoding their individual validated scenes.
pub fn parse_unique_json(source: &str, maximum_bytes: usize) -> Result<Value, String> {
    if source.len() > maximum_bytes {
        return Err(format!("JSON source exceeds {maximum_bytes} bytes"));
    }
    serde_json::from_str::<UniqueJson>(source)
        .map(|value| value.0)
        .map_err(|error| error.to_string())
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Scene {
    pub schema_version: u32,
    pub id: String,
    pub label: String,
    pub entities: BTreeMap<String, EntityDef>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct EntityDef {
    pub label: String,
    pub parent: Option<String>,
    pub components: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Diagnostic {
    pub code: String,
    pub path: String,
    pub message: String,
}

impl Diagnostic {
    pub fn new(code: &str, path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            path: path.into(),
            message: message.into(),
        }
    }
}

impl Scene {
    /// Parses strict JSON, rejecting duplicate object keys before deserialization
    /// can overwrite them, then validates all supported authoring invariants.
    pub fn from_json(source: &str) -> Result<Self, Vec<Diagnostic>> {
        if source.len() > MAX_JSON_BYTES {
            return Err(vec![Diagnostic::new(
                "input_too_large",
                "",
                format!("Scene JSON may contain at most {MAX_JSON_BYTES} bytes."),
            )]);
        }
        let unique: UniqueJson = serde_json::from_str(source)
            .map_err(|error| vec![Diagnostic::new("invalid_json", "", error.to_string())])?;
        let scene: Self = serde_json::from_value(unique.0)
            .map_err(|error| vec![Diagnostic::new("invalid_scene", "", error.to_string())])?;
        let diagnostics = scene.validate();
        if diagnostics.is_empty() {
            Ok(scene)
        } else {
            Err(diagnostics)
        }
    }

    pub fn validate(&self) -> Vec<Diagnostic> {
        self.validate_with_registry(&default_registry())
    }

    pub fn from_json_with_registry(
        source: &str,
        registry: &ComponentRegistry,
    ) -> Result<Self, Vec<Diagnostic>> {
        if source.len() > MAX_JSON_BYTES {
            return Err(vec![Diagnostic::new(
                "input_too_large",
                "",
                "Scene exceeds the 8 MiB input limit.",
            )]);
        }
        let unique: UniqueJson = serde_json::from_str(source)
            .map_err(|e| vec![Diagnostic::new("invalid_json", "", e.to_string())])?;
        let scene: Self = serde_json::from_value(unique.0)
            .map_err(|e| vec![Diagnostic::new("invalid_scene", "", e.to_string())])?;
        let diagnostics = scene.validate_with_registry(registry);
        if diagnostics.is_empty() {
            Ok(scene)
        } else {
            Err(diagnostics)
        }
    }

    pub fn validate_with_registry(&self, registry: &ComponentRegistry) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();
        if self.schema_version != 1 {
            diagnostics.push(Diagnostic::new(
                "unsupported_schema",
                "/schema_version",
                "Only scene schema version 1 is supported.",
            ));
        }
        validate_id(&self.id, "/id", &mut diagnostics);
        validate_label(&self.label, "/label", &mut diagnostics);
        if self.entities.len() > MAX_ENTITIES {
            diagnostics.push(Diagnostic::new(
                "entity_limit",
                "/entities",
                format!("A scene may contain at most {MAX_ENTITIES} entities."),
            ));
            return diagnostics;
        }
        let context = ValidationContext::new(self);
        for (id, entity) in &self.entities {
            let path = format!("/entities/{}", pointer_segment(id));
            validate_id(id, &path, &mut diagnostics);
            if id == &self.id {
                diagnostics.push(Diagnostic::new(
                    "duplicate_id",
                    &path,
                    "The scene and an entity cannot share an ID.",
                ));
            }
            validate_label(&entity.label, &format!("{path}/label"), &mut diagnostics);
            if let Some(parent) = &entity.parent {
                validate_id(parent, &format!("{path}/parent"), &mut diagnostics);
                if !self.entities.contains_key(parent) {
                    diagnostics.push(Diagnostic::new(
                        "missing_parent",
                        format!("{path}/parent"),
                        format!("Parent entity {parent} does not exist."),
                    ));
                }
            }
            if entity.components.len() > MAX_COMPONENTS_PER_ENTITY {
                diagnostics.push(Diagnostic::new(
                    "component_limit",
                    format!("{path}/components"),
                    format!("At most {MAX_COMPONENTS_PER_ENTITY} components are allowed."),
                ));
                continue;
            }
            for (kind, value) in &entity.components {
                let component_path = format!("{path}/components/{}", pointer_segment(kind));
                match registry.components.get(kind) {
                    Some(spec) => {
                        if spec.cache_decode {
                            let typed = spec
                                .typed
                                .as_ref()
                                .expect("Only typed components can opt in");
                            diagnostics.extend((typed.validate)(
                                &context,
                                id,
                                kind,
                                &component_path,
                            ));
                        } else {
                            diagnostics.extend((spec.validate)(value, &component_path));
                        }
                        if let Some(requires) =
                            spec.descriptor.get("requires").and_then(Value::as_array)
                        {
                            for required in requires.iter().filter_map(Value::as_str) {
                                require_component(entity, required, &path, &mut diagnostics);
                            }
                        }
                    }
                    None => diagnostics.push(Diagnostic::new(
                        "unknown_component",
                        component_path,
                        format!("Component {kind} is not registered."),
                    )),
                }
            }
            // One shared budget covers all component selectors on this entity.
            // Unknown components already have precise diagnostics above.
            if entity.components.keys().all(|name| registry.contains(name))
                && let Err(errors) = registry.entity_asset_references(entity)
            {
                diagnostics.extend(errors.into_iter().map(|mut error| {
                    error.path = format!("{path}{}", error.path);
                    error
                }));
            }
        }
        self.validate_hierarchy(&mut diagnostics);
        for validator in registry.scene_validators.values() {
            diagnostics.extend(match validator {
                RegisteredSceneValidator::Raw(validate) => validate(self),
                RegisteredSceneValidator::Context(validate) => validate(&context),
            });
        }
        diagnostics
    }

    /// Revision is a SHA-256 digest of canonical, recursively key-sorted JSON.
    /// Exact integral numbers in the JavaScript-safe range use integer tokens;
    /// signed zero becomes zero. Other finite floating-point bits are preserved.
    /// It identifies source content, not a proof that the scene is valid.
    pub fn revision(&self) -> String {
        let value = serde_json::to_value(self).expect("Scene contains only JSON-compatible values");
        let canonical = canonical_value(value);
        let bytes = serde_json::to_vec(&canonical).expect("Canonical scene is JSON-compatible");
        format!("{:x}", Sha256::digest(bytes))
    }

    pub fn to_pretty_json(&self) -> Result<String, serde_json::Error> {
        let value = canonical_value(serde_json::to_value(self)?);
        let mut output = serde_json::to_string_pretty(&value)?;
        output.push('\n');
        Ok(output)
    }

    fn validate_hierarchy(&self, diagnostics: &mut Vec<Diagnostic>) {
        // Iterative traversal avoids stack overflow even for a malformed deep scene.
        let mut finished = BTreeSet::<&str>::new();
        for start in self.entities.keys() {
            let mut chain = BTreeSet::<&str>::new();
            let mut current = Some(start.as_str());
            while let Some(id) = current {
                if finished.contains(id) {
                    break;
                }
                if !chain.insert(id) {
                    diagnostics.push(Diagnostic::new(
                        "hierarchy_cycle",
                        format!("/entities/{}/parent", pointer_segment(id)),
                        "Entity parenting forms a cycle.",
                    ));
                    break;
                }
                current = self
                    .entities
                    .get(id)
                    .and_then(|entity| entity.parent.as_deref());
            }
            finished.extend(chain);
        }
    }
}

fn pointer_segment(segment: &str) -> String {
    segment.replace('~', "~0").replace('/', "~1")
}

fn validate_id(id: &str, path: &str, diagnostics: &mut Vec<Diagnostic>) {
    let valid = uuid::Uuid::parse_str(id).is_ok_and(|uuid| uuid.hyphenated().to_string() == id);
    if !valid {
        diagnostics.push(Diagnostic::new(
            "invalid_id",
            path,
            "IDs must be lowercase, hyphenated UUID strings.",
        ));
    }
}

fn validate_label(label: &str, path: &str, diagnostics: &mut Vec<Diagnostic>) {
    if label.trim().is_empty()
        || label.chars().count() > MAX_LABEL_CHARS
        || label.chars().any(char::is_control)
    {
        diagnostics.push(Diagnostic::new("invalid_label", path, format!("Labels must contain 1–{MAX_LABEL_CHARS} characters, non-whitespace content, and no control characters.")));
    }
}

fn check_number(
    value: f64,
    min: f64,
    max: f64,
    path: std::fmt::Arguments<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    if !value.is_finite() || value < min || value > max {
        diagnostics.push(Diagnostic::new(
            "number_out_of_range",
            path.to_string(),
            format!("Expected a finite number in [{min}, {max}]."),
        ));
    }
}

fn check_integer(
    value: u32,
    min: u32,
    max: u32,
    path: std::fmt::Arguments<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    if value < min || value > max {
        diagnostics.push(Diagnostic::new(
            "integer_out_of_range",
            path.to_string(),
            format!("Expected an integer in [{min}, {max}]."),
        ));
    }
}

fn require_component(
    entity: &EntityDef,
    required: &str,
    path: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    if !entity.components.contains_key(required) {
        diagnostics.push(Diagnostic::new(
            "missing_component",
            format!("{path}/components"),
            format!("This entity requires component {required}."),
        ));
    }
}

fn parse_component<T: serde::de::DeserializeOwned>(
    value: &Value,
    path: &str,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<T> {
    match T::deserialize(value) {
        Ok(component) => Some(component),
        Err(error) => {
            diagnostics.push(Diagnostic::new(
                "invalid_component",
                path,
                error.to_string(),
            ));
            None
        }
    }
}

fn canonical_value(value: Value) -> Value {
    match value {
        Value::Object(object) => {
            let sorted: BTreeMap<_, _> = object.into_iter().collect();
            Value::Object(
                sorted
                    .into_iter()
                    .map(|(key, value)| (key, canonical_value(value)))
                    .collect(),
            )
        }
        Value::Array(array) => Value::Array(array.into_iter().map(canonical_value).collect()),
        Value::Number(number) => {
            // JSON.stringify changes 1.0 to 1 and -0 to 0. Normalize only exact,
            // safely representable integers; never decimal-round fractional values.
            if let Some(value) = number.as_f64()
                && value.is_finite()
                && value.abs() <= 9_007_199_254_740_991.0
                && value.fract() == 0.0
            {
                Value::Number(if value >= 0.0 {
                    serde_json::Number::from(value as u64)
                } else {
                    serde_json::Number::from(value as i64)
                })
            } else {
                Value::Number(number)
            }
        }
        scalar => scalar,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Transform {
    translation: [f64; 3],
    rotation: [f64; 4],
    scale: [f64; 3],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Shape {
    #[serde(rename = "kind")]
    _kind: ShapeKind,
    color: [f64; 3],
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum ShapeKind {
    Box,
    Sphere,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    #[serde(rename = "kind")]
    _kind: BodyKind,
    #[serde(rename = "solid")]
    _solid: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum BodyKind {
    Static,
    Dynamic,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Player {
    speed: f64,
    dash_speed: f64,
    dash_ticks: u32,
    cooldown_ticks: u32,
    health: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pickup {
    amount: u32,
    respawn_ticks: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Enemy {
    speed: f64,
    damage: u32,
}

/// Catalog metadata mirrors the validator above. It is descriptive structured
/// documentation, not a claim to accept arbitrary JSON Schema dialects.
fn legacy_catalog() -> Value {
    json!({
        "format": "engine-component-catalog",
        "version": 1,
        "scene_schema_version": 1,
        "unknown_fields": "reject",
        "component_fields_required": true,
        "max_json_bytes": MAX_JSON_BYTES,
        "max_components_per_entity": MAX_COMPONENTS_PER_ENTITY,
        "scene": {
            "id": "lowercase hyphenated UUID; distinct from entity IDs",
            "label": {"type":"string", "min_length":1, "max_length":96, "non_whitespace":true, "control_characters":false},
            "entities": {"type":"map", "key":"lowercase hyphenated UUID", "max_entries":4096},
            "parent": "null or an existing entity UUID; no cycles",
            "max_players": 1,
            "runtime_players_required": 1
        },
        "components": {
            TRANSFORM: {
                "description":"Transform in meters; right-handed, Y up, negative Z forward.",
                "fields": {
                    "translation":{"type":"number_array", "length":3, "minimum":-100000, "maximum":100000, "finite":true, "units":"meters"},
                    "rotation":{"type":"number_array", "length":4, "finite":true, "order":"XYZW", "squared_norm":1, "squared_norm_tolerance":0.001},
                    "scale":{"type":"number_array", "length":3, "minimum":0.001, "maximum":1000, "finite":true}
                }
            },
            SHAPE: {
                "description":"Primitive visual geometry; scale supplies its dimensions.",
                "requires":[TRANSFORM],
                "fields": {
                    "kind":{"type":"string", "enum":["box", "sphere"]},
                    "color":{"type":"number_array", "length":3, "minimum":0, "maximum":1, "finite":true, "order":"RGB"}
                }
            },
            BODY: {
                "description":"Collision and movement classification.",
                "requires":[TRANSFORM,SHAPE],
                "fields": {
                    "kind":{"type":"string", "enum":["static","dynamic"]},
                    "solid":{"type":"boolean"}
                }
            },
            PLAYER: {
                "description":"Controllable player with tick-based dash and cooldown.",
                "requires":[TRANSFORM,SHAPE,BODY], "body_kind":"dynamic",
                "exclusive_with":[PICKUP,ENEMY],
                "constraints":["dash_speed >= speed", "cooldown_ticks >= dash_ticks"],
                "fields": {
                    "speed":{"type":"number", "minimum":0.001, "maximum":100, "finite":true, "units":"meters/second"},
                    "dash_speed":{"type":"number", "minimum":0.001, "maximum":100, "finite":true, "units":"meters/second"},
                    "dash_ticks":{"type":"integer", "minimum":1, "maximum":600},
                    "cooldown_ticks":{"type":"integer", "minimum":1, "maximum":36000},
                    "health":{"type":"integer", "minimum":1, "maximum":10000}
                }
            },
            PICKUP: {
                "description":"Collectible reward; zero respawn_ticks means no respawn.",
                "requires":[TRANSFORM,SHAPE,BODY], "body_kind":"dynamic",
                "exclusive_with":[PLAYER,ENEMY],
                "fields": {
                    "amount":{"type":"integer", "minimum":1, "maximum":10000},
                    "respawn_ticks":{"type":"integer", "minimum":0, "maximum":36000}
                }
            },
            ENEMY: {
                "description":"Moving enemy; contact damage is a positive integer.",
                "requires":[TRANSFORM,SHAPE,BODY], "body_kind":"dynamic",
                "exclusive_with":[PLAYER,PICKUP],
                "fields": {
                    "speed":{"type":"number", "minimum":0.001, "maximum":100, "finite":true, "units":"meters/second"},
                    "damage":{"type":"integer", "minimum":1, "maximum":10000}
                }
            }
        }
    })
}

type ComponentValidator = std::sync::Arc<dyn Fn(&Value, &str) -> Vec<Diagnostic> + Send + Sync>;
type SceneValidator = std::sync::Arc<dyn Fn(&Scene) -> Vec<Diagnostic> + Send + Sync>;
type ContextSceneValidator =
    std::sync::Arc<dyn Fn(&ValidationContext<'_>) -> Vec<Diagnostic> + Send + Sync>;
type ContextComponentValidator = std::sync::Arc<
    dyn Fn(&ValidationContext<'_>, &str, &str, &str) -> Vec<Diagnostic> + Send + Sync,
>;

#[derive(Clone)]
struct TypedComponentValidation {
    type_id: std::any::TypeId,
    validate: ContextComponentValidator,
}

#[derive(Clone)]
enum RegisteredSceneValidator {
    Raw(SceneValidator),
    Context(ContextSceneValidator),
}

#[derive(Clone)]
struct ComponentSpec {
    descriptor: Value,
    validate: ComponentValidator,
    typed: Option<TypedComponentValidation>,
    cache_decode: bool,
    asset_references: Option<Vec<AssetReferenceDeclaration>>,
}

/// Explicit registration is the authority for both parsing and discovery.
#[derive(Clone, Default)]
pub struct ComponentRegistry {
    components: BTreeMap<String, ComponentSpec>,
    scene_validators: BTreeMap<String, RegisteredSceneValidator>,
}
impl ComponentRegistry {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn contains(&self, name: &str) -> bool {
        self.components.contains_key(name)
    }
    pub fn remove(&mut self, name: &str) {
        self.components.remove(name);
    }
    pub fn register_raw(
        &mut self,
        name: &str,
        descriptor: Value,
        validate: impl Fn(&Value, &str) -> Vec<Diagnostic> + Send + Sync + 'static,
    ) -> Result<(), String> {
        if name.is_empty() || !name.contains('@') {
            return Err("Component names require an explicit @version.".into());
        }
        if self.components.contains_key(name) {
            return Err(format!("Component {name} is already registered."));
        }
        if descriptor.get("asset_references").is_some() {
            return Err("asset_references is reserved registry metadata; use register_component_asset_references.".into());
        }
        self.components.insert(
            name.into(),
            ComponentSpec {
                descriptor,
                validate: std::sync::Arc::new(validate),
                typed: None,
                cache_decode: false,
                asset_references: None,
            },
        );
        Ok(())
    }
    pub fn register<T: serde::de::DeserializeOwned + 'static>(
        &mut self,
        name: &str,
        descriptor: Value,
        validate: fn(&T) -> Result<(), String>,
    ) -> Result<(), String> {
        self.register_raw(name, descriptor, move |value, path| {
            match T::deserialize(value) {
                Ok(component) => validate(&component)
                    .err()
                    .map(|error| vec![Diagnostic::new("invalid_component", path, error)])
                    .unwrap_or_default(),
                Err(error) => vec![Diagnostic::new(
                    "invalid_component",
                    path,
                    error.to_string(),
                )],
            }
        })?;
        self.components.get_mut(name).unwrap().typed = Some(TypedComponentValidation {
            type_id: std::any::TypeId::of::<T>(),
            validate: std::sync::Arc::new(move |context, entity, name, path| {
                match context.decode::<T>(entity, name) {
                    Ok(Some(component)) => validate(&component)
                        .err()
                        .map(|error| vec![Diagnostic::new("invalid_component", path, error)])
                        .unwrap_or_default(),
                    Ok(None) => unreachable!("Component validation visits existing values"),
                    Err(error) => vec![Diagnostic::new("invalid_component", path, error)],
                }
            }),
        });
        Ok(())
    }

    /// Reuse this typed decode during one scene validation. Semantic validation
    /// still runs at its original position and standalone component validation is
    /// unchanged. Raw or differently typed registrations cannot opt in.
    pub fn cache_component_decode<T: 'static>(&mut self, name: &str) -> Result<(), String> {
        let spec = self
            .components
            .get_mut(name)
            .ok_or_else(|| format!("Component {name} is not registered."))?;
        if !spec
            .typed
            .as_ref()
            .is_some_and(|typed| typed.type_id == std::any::TypeId::of::<T>())
        {
            return Err(format!(
                "Component {name} is not registered with the requested Rust type."
            ));
        }
        spec.cache_decode = true;
        Ok(())
    }
    pub fn register_scene_validator(
        &mut self,
        name: &str,
        validate: impl Fn(&Scene) -> Vec<Diagnostic> + Send + Sync + 'static,
    ) -> Result<(), String> {
        if self.scene_validators.contains_key(name) {
            return Err(format!("Scene validator {name} already exists."));
        }
        self.scene_validators.insert(
            name.into(),
            RegisteredSceneValidator::Raw(std::sync::Arc::new(validate)),
        );
        Ok(())
    }

    /// Opt-in scene validation with typed decode reuse. Ordering remains the
    /// same lexical registration-name order as ordinary scene validators.
    pub fn register_context_scene_validator(
        &mut self,
        name: &str,
        validate: impl Fn(&ValidationContext<'_>) -> Vec<Diagnostic> + Send + Sync + 'static,
    ) -> Result<(), String> {
        if self.scene_validators.contains_key(name) {
            return Err(format!("Scene validator {name} already exists."));
        }
        self.scene_validators.insert(
            name.into(),
            RegisteredSceneValidator::Context(std::sync::Arc::new(validate)),
        );
        Ok(())
    }
    pub fn validate_component(&self, name: &str, value: &Value) -> Vec<Diagnostic> {
        let Some(spec) = self.components.get(name) else {
            return vec![Diagnostic::new(
                "unknown_component",
                "",
                format!("Component {name} is not registered."),
            )];
        };
        let mut diagnostics = (spec.validate)(value, "");
        if let Err(errors) = self.component_asset_references(name, value) {
            diagnostics.extend(errors);
        }
        diagnostics
    }
    pub fn catalog(&self) -> Value {
        let components: BTreeMap<_, _> = self
            .components
            .iter()
            .map(|(name, spec)| {
                let mut descriptor = spec.descriptor.clone();
                if let Some(object) = descriptor.as_object_mut() {
                    object.insert(
                        "asset_references".into(),
                        json!(spec.asset_references.as_deref().unwrap_or_default()),
                    );
                }
                (name.clone(), descriptor)
            })
            .collect();
        json!({"format":"engine-component-catalog","version":3,"scene_schema_version":1,"scene_unknown_fields":"reject","component_unknown_fields":"registered serde/validator contract","component_fields_required":"registered serde/validator contract","max_json_bytes":MAX_JSON_BYTES,"max_components_per_entity":MAX_COMPONENTS_PER_ENTITY,"max_entities":MAX_ENTITIES,"asset_reference_limits":asset_reference_limits(),"components":components,"scene_validators":self.scene_validators.keys().collect::<Vec<_>>()})
    }
}

fn validate_legacy_component(
    kind: &str,
    value: &Value,
    path: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    match kind {
        TRANSFORM => {
            if let Some(component) = parse_component::<Transform>(value, path, diagnostics) {
                for (index, v) in component.translation.iter().enumerate() {
                    check_number(
                        *v,
                        -100_000.0,
                        100_000.0,
                        format_args!("{path}/translation/{index}"),
                        diagnostics,
                    );
                }
                for (index, v) in component.scale.iter().enumerate() {
                    check_number(
                        *v,
                        0.001,
                        1000.0,
                        format_args!("{path}/scale/{index}"),
                        diagnostics,
                    );
                }
                let norm_squared: f64 = component.rotation.iter().map(|v| v.powi(2)).sum();
                if component.rotation.iter().any(|v| !v.is_finite())
                    || (norm_squared - 1.0).abs() > 0.001
                {
                    diagnostics.push(Diagnostic::new("invalid_rotation", format!("{path}/rotation"), "Rotation must be a finite, normalized XYZW quaternion (squared norm within 0.001 of 1)."));
                }
            }
        }
        SHAPE => {
            if let Some(component) = parse_component::<Shape>(value, path, diagnostics) {
                for (index, v) in component.color.iter().enumerate() {
                    check_number(
                        *v,
                        0.0,
                        1.0,
                        format_args!("{path}/color/{index}"),
                        diagnostics,
                    );
                }
            }
        }
        BODY => {
            let _ = parse_component::<Body>(value, path, diagnostics);
        }
        PLAYER => {
            if let Some(component) = parse_component::<Player>(value, path, diagnostics) {
                check_number(
                    component.speed,
                    0.001,
                    100.0,
                    format_args!("{path}/speed"),
                    diagnostics,
                );
                check_number(
                    component.dash_speed,
                    0.001,
                    100.0,
                    format_args!("{path}/dash_speed"),
                    diagnostics,
                );
                if component.dash_speed < component.speed {
                    diagnostics.push(Diagnostic::new(
                        "invalid_dash_speed",
                        format!("{path}/dash_speed"),
                        "Dash speed must be at least movement speed.",
                    ));
                }
                check_integer(
                    component.dash_ticks,
                    1,
                    600,
                    format_args!("{path}/dash_ticks"),
                    diagnostics,
                );
                check_integer(
                    component.cooldown_ticks,
                    1,
                    36_000,
                    format_args!("{path}/cooldown_ticks"),
                    diagnostics,
                );
                check_integer(
                    component.health,
                    1,
                    10_000,
                    format_args!("{path}/health"),
                    diagnostics,
                );
                if component.cooldown_ticks < component.dash_ticks {
                    diagnostics.push(Diagnostic::new(
                        "invalid_cooldown",
                        format!("{path}/cooldown_ticks"),
                        "Cooldown must be at least the dash duration.",
                    ));
                }
            }
        }
        PICKUP => {
            if let Some(component) = parse_component::<Pickup>(value, path, diagnostics) {
                check_integer(
                    component.amount,
                    1,
                    10_000,
                    format_args!("{path}/amount"),
                    diagnostics,
                );
                check_integer(
                    component.respawn_ticks,
                    0,
                    36_000,
                    format_args!("{path}/respawn_ticks"),
                    diagnostics,
                );
            }
        }
        ENEMY => {
            if let Some(component) = parse_component::<Enemy>(value, path, diagnostics) {
                check_number(
                    component.speed,
                    0.001,
                    100.0,
                    format_args!("{path}/speed"),
                    diagnostics,
                );
                check_integer(
                    component.damage,
                    1,
                    10_000,
                    format_args!("{path}/damage"),
                    diagnostics,
                );
            }
        }
        _ => diagnostics.push(Diagnostic::new(
            "unknown_component",
            path,
            format!("Component {kind} is not registered in catalog version 1."),
        )),
    }
}

/// Engine-only authoring types. There is no required player or game rule here.
pub fn builtin_registry() -> ComponentRegistry {
    let mut registry = ComponentRegistry::new();
    let catalog = legacy_catalog();
    for kind in [TRANSFORM, SHAPE, BODY] {
        registry
            .register_raw(
                kind,
                catalog["components"][kind].clone(),
                move |value, path| {
                    let mut diagnostics = Vec::new();
                    validate_legacy_component(kind, value, path, &mut diagnostics);
                    diagnostics
                },
            )
            .expect("unique builtin registration");
    }
    registry
        .register_raw(
            "engine.mesh@1",
            json!({"requires":[TRANSFORM],"fields":{"asset":{"type":"string","format":"sha256"},"node_index":{"type":"integer_or_null","minimum":0,"maximum":2047,"optional":true}}}),
            |value, path| {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Mesh {
                    asset: String,
                    #[serde(default)]
                    node_index: Option<u32>,
                }
                match serde_json::from_value::<Mesh>(value.clone()) {
                    Ok(mesh)
                        if mesh.node_index.is_none_or(|index| index < 2048)
                            && mesh.asset.len() == 64
                            && mesh
                                .asset
                                .bytes()
                                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) =>
                    {
                        Vec::new()
                    }
                    _ => vec![Diagnostic::new(
                        "invalid_component",
                        path,
                        "Mesh asset must be a 64-character lowercase SHA-256 content ID.",
                    )],
                }
            },
        )
        .unwrap();
    material::register(&mut registry);
    render_detail::register(&mut registry);
    render_detail::register_mesh_lod(&mut registry);
    terrain::register(&mut registry);
    environment::register(&mut registry);
    decals::register(&mut registry);
    render_pipeline::register(&mut registry);
    render_extension_validation::register(&mut registry);
    presentation2d::register(&mut registry);
    lighting2d::register(&mut registry);
    for (component, kind, field) in [
        ("engine.mesh@1", AssetKind::Mesh, "asset"),
        ("engine.surface@1", AssetKind::MaterialProgram, "program"),
        ("engine.sprite@1", AssetKind::Texture, "texture"),
        ("engine.tilemap@1", AssetKind::Texture, "texture"),
    ] {
        registry
            .register_component_asset_references(
                component,
                vec![AssetReferenceDeclaration::new(
                    kind,
                    [AssetPathSegment::field(field)],
                )],
            )
            .expect("builtin asset declaration");
    }
    registry
        .register_component_asset_references(
            "engine.light2d_receiver@1",
            vec![AssetReferenceDeclaration::new(
                AssetKind::Texture,
                [AssetPathSegment::optional_field("normal_texture")],
            )],
        )
        .expect("builtin2D normal asset");
    registry
        .register_component_asset_references(
            "engine.material@1",
            [
                "color_texture",
                "normal_texture",
                "metallic_roughness_texture",
                "emissive_texture",
                "occlusion_texture",
            ]
            .into_iter()
            .map(|field| {
                AssetReferenceDeclaration::new(
                    AssetKind::Texture,
                    [AssetPathSegment::optional_field(field)],
                )
            })
            .collect(),
        )
        .expect("builtin material assets");
    registry
}

/// Compatibility catalog for the bundled arena and existing scene tools.
/// EngineBuilder uses builtin_registry and plugins register additional types.
pub fn default_registry() -> ComponentRegistry {
    let mut registry = builtin_registry();
    let catalog = legacy_catalog();
    for kind in [PLAYER, PICKUP, ENEMY] {
        registry
            .register_raw(
                kind,
                catalog["components"][kind].clone(),
                move |value, path| {
                    let mut diagnostics = Vec::new();
                    validate_legacy_component(kind, value, path, &mut diagnostics);
                    diagnostics
                },
            )
            .unwrap();
    }
    registry
        .register_scene_validator("game.arena.rules@1", arena_scene_rules)
        .unwrap();
    register_physics_authoring(&mut registry);
    registry
}

fn register_physics_authoring(registry: &mut ComponentRegistry) {
    registry.register_raw("engine.rigid_body@1",json!({"requires":[TRANSFORM,"engine.collider@1"],"fields":{"kind":{"type":"string","enum":["dynamic","fixed","kinematic"]},"mass":{"type":"number","minimum":0.001,"maximum":100000},"restitution":{"type":"number","minimum":0,"maximum":1},"friction":{"type":"number","minimum":0,"maximum":10},"velocity":{"type":"number_array","length":3,"minimum":-1000,"maximum":1000},"gravity_scale":{"type":"number","minimum":-10,"maximum":10}}}),|value,path| {
        #[derive(Deserialize)] #[serde(deny_unknown_fields)] struct Rigid {kind:String,mass:f64,restitution:f64,friction:f64,velocity:[f64;3],gravity_scale:f64}
        let mut diagnostics=Vec::new();
        if let Some(v)=parse_component::<Rigid>(value,path,&mut diagnostics) {
            if !["dynamic","fixed","kinematic"].contains(&v.kind.as_str()){diagnostics.push(Diagnostic::new("invalid_component",format!("{path}/kind"),"Expected dynamic, fixed, or kinematic."));}
            check_number(v.mass,0.001,100000.,format_args!("{path}/mass"),&mut diagnostics);
            check_number(v.restitution,0.,1.,format_args!("{path}/restitution"),&mut diagnostics);
            check_number(v.friction,0.,10.,format_args!("{path}/friction"),&mut diagnostics);
            check_number(v.gravity_scale,-10.,10.,format_args!("{path}/gravity_scale"),&mut diagnostics);
            for(i,speed)in v.velocity.iter().enumerate(){check_number(*speed,-1000.,1000.,format_args!("{path}/velocity/{i}"),&mut diagnostics);}
        } diagnostics
    }).unwrap();
    registry.register_raw("engine.collider@1",json!({"requires":[TRANSFORM,"engine.rigid_body@1"],"fields":{"shape":{"type":"string","enum":["box","sphere"]},"sensor":{"type":"boolean"}}}),|value,path| {
        #[derive(Deserialize)] #[serde(deny_unknown_fields)] struct Collider {shape:String,#[serde(rename="sensor")]_sensor:bool}
        match serde_json::from_value::<Collider>(value.clone()) {Ok(v) if ["box","sphere"].contains(&v.shape.as_str())=>Vec::new(),_=>vec![Diagnostic::new("invalid_component",path,"Collider requires box/sphere shape and boolean sensor.")]}
    }).unwrap();
    registry
        .register_scene_validator("engine.physics.authoring@1", |scene| {
            let mut diagnostics = Vec::new();
            let mut count = 0;
            for (id, entity) in &scene.entities {
                if entity.components.contains_key("engine.rigid_body@1") {
                    count += 1;
                    if entity.components.contains_key(BODY) {
                        diagnostics.push(Diagnostic::new("physics_authority_conflict", format!("/entities/{id}/components"), "An entity cannot use both engine.body@1 and engine.rigid_body@1 simulation authorities."));
                    }
                    let mut current = entity.parent.as_deref();
                    let mut visited = BTreeSet::new();
                    while let Some(parent) = current {
                        if !visited.insert(parent) { break; }
                        let Some(ancestor) = scene.entities.get(parent) else { break; };
                        if ancestor.components.contains_key("engine.rigid_body@1") {
                            diagnostics.push(Diagnostic::new("invalid_physics_parent", format!("/entities/{id}/parent"), "Rigid bodies may have nonphysical parents but cannot be descendants of another rigid body."));
                            break;
                        }
                        current = ancestor.parent.as_deref();
                    }
                }
            }
            if count > 2048 {
                diagnostics.push(Diagnostic::new(
                    "physics_body_limit",
                    "/entities",
                    "At most2048 rigid bodies are supported.",
                ));
            }
            diagnostics
        })
        .unwrap();
}

pub fn arena_scene_rules(scene: &Scene) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let mut players = 0;
    for (id, entity) in &scene.entities {
        let markers = [PLAYER, PICKUP, ENEMY]
            .iter()
            .filter(|kind| entity.components.contains_key(**kind))
            .count();
        let path = format!("/entities/{}/components", pointer_segment(id));
        if entity.components.contains_key(PLAYER) {
            players += 1;
        }
        if markers > 1 {
            diagnostics.push(Diagnostic::new(
                "conflicting_markers",
                &path,
                "Only one arena gameplay marker is permitted per entity.",
            ));
        }
        if markers > 0
            && entity
                .components
                .get(BODY)
                .is_some_and(|body| body["kind"] != "dynamic")
        {
            diagnostics.push(Diagnostic::new(
                "dynamic_body_required",
                format!("{path}/{BODY}/kind"),
                "Arena actors require dynamic bodies.",
            ));
        }
    }
    if players > 1 {
        diagnostics.push(Diagnostic::new(
            "multiple_players",
            "/entities",
            "At most one arena player is supported.",
        ));
    }
    diagnostics
}

pub fn schema_catalog() -> Value {
    default_registry().catalog()
}

pub fn sample_scene() -> Scene {
    Scene::from_json(include_str!("../../../examples/arena.scene.json"))
        .expect("The bundled arena fixture must pass engine_model validation")
}

struct UniqueJson(Value);

impl<'de> Deserialize<'de> for UniqueJson {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct UniqueVisitor;
        impl<'de> Visitor<'de> for UniqueVisitor {
            type Value = UniqueJson;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("JSON without duplicate object keys")
            }
            fn visit_bool<E: de::Error>(self, value: bool) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::Bool(value)))
            }
            fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
                Ok(UniqueJson(value.into()))
            }
            fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
                Ok(UniqueJson(value.into()))
            }
            fn visit_f64<E: de::Error>(self, value: f64) -> Result<Self::Value, E> {
                serde_json::Number::from_f64(value)
                    .map(|number| UniqueJson(Value::Number(number)))
                    .ok_or_else(|| E::custom("JSON numbers must be finite"))
            }
            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::String(value.into())))
            }
            fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::String(value)))
            }
            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::Null))
            }
            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::Null))
            }
            fn visit_seq<A: SeqAccess<'de>>(
                self,
                mut sequence: A,
            ) -> Result<Self::Value, A::Error> {
                let mut array = Vec::new();
                while let Some(value) = sequence.next_element::<UniqueJson>()? {
                    array.push(value.0);
                }
                Ok(UniqueJson(Value::Array(array)))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut object = serde_json::Map::new();
                while let Some(key) = map.next_key::<String>()? {
                    if object.contains_key(&key) {
                        return Err(de::Error::custom(format!("duplicate object key: {key}")));
                    }
                    let value: UniqueJson = map.next_value()?;
                    object.insert(key, value.0);
                }
                Ok(UniqueJson(Value::Object(object)))
            }
        }
        deserializer.deserialize_any(UniqueVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has_code(scene: &Scene, code: &str) -> bool {
        scene
            .validate()
            .iter()
            .any(|diagnostic| diagnostic.code == code)
    }

    fn player_mut(scene: &mut Scene) -> &mut EntityDef {
        scene
            .entities
            .values_mut()
            .find(|entity| entity.components.contains_key(PLAYER))
            .unwrap()
    }

    #[test]
    fn bundled_arena_is_valid_and_survives_canonical_roundtrip() {
        let scene = sample_scene();
        assert!(scene.validate().is_empty());
        let decoded = Scene::from_json(&scene.to_pretty_json().unwrap()).unwrap();
        assert_eq!(
            scene.to_pretty_json().unwrap(),
            decoded.to_pretty_json().unwrap()
        );
        assert_eq!(scene.revision(), decoded.revision());
        assert_eq!(scene.revision().len(), 64);
        assert_eq!(
            scene
                .entities
                .values()
                .filter(|entity| entity.components.contains_key(PICKUP))
                .count(),
            5
        );
        assert_eq!(
            scene
                .entities
                .values()
                .filter(|entity| entity.components.contains_key(ENEMY))
                .count(),
            4
        );
    }

    #[test]
    fn hierarchy_rejects_missing_parent_self_cycle_and_longer_cycle() {
        let mut scene = sample_scene();
        let ids: Vec<_> = scene.entities.keys().take(2).cloned().collect();
        scene.entities.get_mut(&ids[0]).unwrap().parent =
            Some("00000000-0000-4000-8000-000000000999".into());
        assert!(has_code(&scene, "missing_parent"));
        scene.entities.get_mut(&ids[0]).unwrap().parent = Some(ids[0].clone());
        assert!(has_code(&scene, "hierarchy_cycle"));
        scene.entities.get_mut(&ids[0]).unwrap().parent = Some(ids[1].clone());
        scene.entities.get_mut(&ids[1]).unwrap().parent = Some(ids[0].clone());
        assert!(has_code(&scene, "hierarchy_cycle"));
    }

    #[test]
    fn rejects_unknown_components_fields_and_fractional_tick_counts() {
        let original = sample_scene();
        let mut scene = original.clone();
        player_mut(&mut scene)
            .components
            .insert("game.imaginary@1".into(), json!({}));
        assert!(has_code(&scene, "unknown_component"));
        let mut scene = original.clone();
        player_mut(&mut scene).components.get_mut(PLAYER).unwrap()["dash_tick"] = json!(8);
        assert!(has_code(&scene, "invalid_component"));
        let mut scene = original;
        player_mut(&mut scene).components.get_mut(PLAYER).unwrap()["dash_ticks"] = json!(1.5);
        assert!(has_code(&scene, "invalid_component"));
    }

    #[test]
    fn rejects_invalid_transforms_including_float_overflow() {
        let mut scene = sample_scene();
        player_mut(&mut scene)
            .components
            .get_mut(TRANSFORM)
            .unwrap()["translation"][0] = json!(1e100);
        assert!(has_code(&scene, "number_out_of_range"));
        player_mut(&mut scene)
            .components
            .get_mut(TRANSFORM)
            .unwrap()["scale"][0] = json!(0);
        assert!(has_code(&scene, "number_out_of_range"));
        player_mut(&mut scene)
            .components
            .get_mut(TRANSFORM)
            .unwrap()["rotation"] = json!([0, 0, 0, 0]);
        assert!(has_code(&scene, "invalid_rotation"));
    }

    #[test]
    fn nonfinite_json_number_tokens_fail_during_parsing() {
        for number in ["NaN", "Infinity", "-Infinity", "1e999"] {
            let source = format!("{{\"schema_version\":{number}}}");
            let errors = Scene::from_json(&source).unwrap_err();
            assert!(
                errors
                    .iter()
                    .any(|diagnostic| diagnostic.code == "invalid_json")
            );
        }
    }

    #[test]
    fn rejects_invalid_gameplay_dependencies_and_parameter_relationships() {
        let mut scene = sample_scene();
        let player = player_mut(&mut scene);
        player.components.get_mut(BODY).unwrap()["kind"] = json!("static");
        player.components.get_mut(PLAYER).unwrap()["cooldown_ticks"] = json!(1);
        player.components.get_mut(PLAYER).unwrap()["dash_speed"] = json!(0.5);
        assert!(has_code(&scene, "dynamic_body_required"));
        assert!(has_code(&scene, "invalid_cooldown"));
        assert!(has_code(&scene, "invalid_dash_speed"));
        player_mut(&mut scene).components.remove(SHAPE);
        assert!(has_code(&scene, "missing_component"));
    }

    #[test]
    fn rejects_duplicate_json_keys_and_unknown_scene_fields() {
        let original = sample_scene().to_pretty_json().unwrap();
        let duplicate = original.replacen(
            "\"schema_version\": 1",
            "\"schema_version\": 1, \"schema_version\": 1",
            1,
        );
        let errors = Scene::from_json(&duplicate).unwrap_err();
        assert!(
            errors
                .iter()
                .any(|diagnostic| diagnostic.message.contains("duplicate object key"))
        );
        let unknown = original.replacen(
            "\"schema_version\": 1",
            "\"schema_version\": 1, \"surprise\": true",
            1,
        );
        assert!(
            Scene::from_json(&unknown)
                .unwrap_err()
                .iter()
                .any(|diagnostic| diagnostic.code == "invalid_scene")
        );
    }

    #[test]
    fn checks_scene_schema_ids_labels_and_player_limit() {
        let mut scene = sample_scene();
        scene.schema_version = 2;
        scene.id = "not-an-id".into();
        scene.label = " ".into();
        let player = player_mut(&mut scene).clone();
        scene
            .entities
            .insert("00000000-0000-4000-8000-000000000888".into(), player);
        for code in [
            "unsupported_schema",
            "invalid_id",
            "invalid_label",
            "multiple_players",
        ] {
            assert!(has_code(&scene, code), "missing {code}");
        }
    }

    #[test]
    fn scene_entity_capacity_has_an_explicit_boundary() {
        let mut scene = sample_scene();
        let visual = scene
            .entities
            .values()
            .find(|entity| !entity.components.contains_key(BODY))
            .unwrap()
            .clone();
        scene.entities.clear();
        for index in 0..MAX_ENTITIES {
            scene.entities.insert(
                format!("b0000000-0000-4000-8000-{index:012x}"),
                visual.clone(),
            );
        }
        assert!(scene.validate().is_empty());
        scene
            .entities
            .insert("b0000000-0000-4000-8000-ffffffffffff".into(), visual);
        assert!(has_code(&scene, "entity_limit"));
    }

    #[test]
    fn shape_color_and_kind_have_exact_constraints() {
        let mut scene = sample_scene();
        player_mut(&mut scene).components.get_mut(SHAPE).unwrap()["color"] =
            json!([1.00000001, 0.0, 0.0]);
        let errors = scene.validate();
        assert!(
            errors
                .iter()
                .any(|diagnostic| diagnostic.code == "number_out_of_range"
                    && diagnostic.path.ends_with("/color/0"))
        );
        player_mut(&mut scene).components.get_mut(SHAPE).unwrap()["kind"] = json!("capsule");
        assert!(has_code(&scene, "invalid_component"));
    }

    #[test]
    fn resource_limits_reject_work_before_expensive_component_validation() {
        let oversized = " ".repeat(MAX_JSON_BYTES + 1);
        assert_eq!(
            Scene::from_json(&oversized).unwrap_err()[0].code,
            "input_too_large"
        );
        let mut scene = sample_scene();
        let entity = player_mut(&mut scene);
        for index in 0..MAX_COMPONENTS_PER_ENTITY {
            entity
                .components
                .insert(format!("unknown.{index}@1"), json!({}));
        }
        let diagnostics = scene.validate();
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "component_limit")
        );
        assert!(
            !diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "unknown_component")
        );
    }

    #[test]
    fn revision_ignores_json_key_order_but_tracks_content() {
        let scene = sample_scene();
        let mut changed = scene.clone();
        changed.label.push('!');
        assert_ne!(scene.revision(), changed.revision());
        let compact = serde_json::to_string(&scene).unwrap();
        assert_eq!(
            Scene::from_json(&compact).unwrap().revision(),
            scene.revision()
        );
        assert_eq!(
            schema_catalog()["components"][PLAYER]["fields"]["cooldown_ticks"]["maximum"],
            36000
        );
        assert!(schema_catalog().get("$schema").is_none());
    }
    #[test]
    fn revision_and_canonical_text_survive_javascript_number_normalization() {
        let mut source = sample_scene();
        let transform = source
            .entities
            .values_mut()
            .next()
            .unwrap()
            .components
            .get_mut(TRANSFORM)
            .unwrap();
        transform["translation"] = json!([1.0, -0.0, 0.125]);
        transform["scale"] = json!([1.0, 2.0, 1.0]);
        let mut browser = source.clone();
        let transform = browser
            .entities
            .values_mut()
            .next()
            .unwrap()
            .components
            .get_mut(TRANSFORM)
            .unwrap();
        transform["translation"] = json!([1, 0, 0.125]);
        transform["scale"] = json!([1, 2, 1]);
        assert!(source.validate().is_empty());
        assert!(browser.validate().is_empty());
        assert_eq!(source.revision(), browser.revision());
        assert_eq!(
            source.to_pretty_json().unwrap(),
            browser.to_pretty_json().unwrap()
        );
        let adjacent = f64::from_bits(0.125_f64.to_bits() + 1);
        browser
            .entities
            .values_mut()
            .next()
            .unwrap()
            .components
            .get_mut(TRANSFORM)
            .unwrap()["translation"][2] = json!(adjacent);
        assert_ne!(
            source.revision(),
            browser.revision(),
            "Adjacent f64 values must not be rounded together"
        );
    }

    #[test]
    fn borrowed_component_decoding_preserves_complete_nested_validation() {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Nested {
            label: String,
            keys: Vec<Vec<f32>>,
        }
        fn validate(value: &Nested) -> Result<(), String> {
            if value.label.is_empty()
                || value
                    .keys
                    .iter()
                    .flatten()
                    .any(|n| !n.is_finite() || n.abs() > 10.)
            {
                Err("Invalid nested component".into())
            } else {
                Ok(())
            }
        }
        let mut registry = ComponentRegistry::new();
        registry
            .register::<Nested>("test.nested@1", json!({}), validate)
            .unwrap();
        for value in [
            json!({"label":"Valid", "keys":[[0.1, 1], [2.5]]}),
            json!({"label":"", "keys":[[1]]}),
            json!({"label":"Invalid deep value", "keys":[[1], [11]]}),
            json!({"label":"Wrong type", "keys":[["text"]]}),
            json!({"label":"Unknown field", "keys":[[1]], "unexpected":true}),
            json!({"label":"Missing keys"}),
        ] {
            let owned = serde_json::from_value::<Nested>(value.clone())
                .map_err(|error| error.to_string())
                .and_then(|component| validate(&component));
            let before = value.clone();
            let observed = registry.validate_component("test.nested@1", &value);
            match owned {
                Ok(()) => assert!(observed.is_empty()),
                Err(message) => assert_eq!(
                    observed,
                    vec![Diagnostic::new("invalid_component", "", message)]
                ),
            }
            assert_eq!(
                value, before,
                "Borrowed decoding must not consume or rewrite input"
            );
        }
    }
}
