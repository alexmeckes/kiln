//! Validated, versioned authoring data shared by the runtime and developer tools.
//!
//! The component catalog describes the engine's supported authoring subset. It is
//! deliberately not advertised as a full JSON Schema implementation.
#![forbid(unsafe_code)]

use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
mod asset_references;
mod entity_references;
pub use entity_references::EntityReference;
pub mod contracts;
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
mod limits;
mod material;
pub use lighting2d::{
    LIGHT2D, LIGHT2D_ENVIRONMENT, LIGHT2D_OCCLUDER, LIGHT2D_RECEIVER, Light2dDefinition,
    Light2dEnvironment, Light2dOccluder, Light2dReceiver, MAX_LIGHTS2D, MAX_OCCLUDER_EDGES2D,
    MAX_OCCLUDERS2D, lighting2d_occluder_vertices, validate_lighting2d_matrix,
    validate_lighting2d_scene,
};
pub use limits::{
    HARD_MAX_DECODED_TEXTURE_MB, HARD_MAX_ENTITIES, HARD_MAX_EXPORT_MB, HARD_MAX_GLB_MB,
    HARD_MAX_MATERIAL_BINDINGS, HARD_MAX_MESH_CACHE_MB, HARD_MAX_MESH_PARTS, HARD_MAX_RIG_CLIPS,
    HARD_MAX_RIG_JOINTS, HARD_MAX_RIG_KEYS, HARD_MAX_TEXTURE_CACHE_MB, HARD_MAX_TEXTURE_DIMENSION,
    LimitsPreset, ResourceLimits,
};
mod presentation2d;
pub use material::{
    AlphaMode, DEFAULT_SHADOW_BIAS, DEFAULT_SHADOW_NORMAL_BIAS, LightDefinition, LightKind,
    MaterialFeatures, MaterialOutline, MaterialShading, MaterialTextureTransforms,
    TextureTransform, ToonGlint, ToonShading, ToonTextureMode, default_shadow_bias,
    default_shadow_normal_bias,
};
mod decals;
mod environment;
pub use decals::{DECAL, DecalDefinition, MAX_DECALS};
pub use environment::{
    ENVIRONMENT_LIGHTING, EnvironmentLighting, GRASS_SCATTER, GrassScatterConfig, LIGHTMAP,
    Lightmap, MAX_REFLECTION_PROBES, REFLECTION_PROBE, ReflectionProbe, SSR, SsrConfig,
    VOLUMETRIC_FOG, VisualEnvironmentConfig, VolumetricFogConfig, WATER_SURFACE,
    WaterSurfaceConfig,
};
mod terrain;
pub use terrain::{
    MAX_TERRAIN_SAMPLES, MAX_TERRAINS, TERRAIN, TerrainBrush, TerrainDefinition, TerrainLayer,
    TerrainMesh, TerrainProjection, TerrainTexture, TerrainVertex,
};
mod render_detail;
mod render_extension_validation;
pub use render_detail::{LodDefinition, MeshLevel, MeshLodDefinition};
mod debug_draw;
pub mod gpu_particles;
mod particle_billboards;
mod particle_shapes;
pub use particle_billboards::ParticleBillboard;
pub use particle_shapes::{ParticleShape, ParticleVelocityShape};
pub mod instances;
pub mod parallel;
mod pixel_mode;
mod render_lut;
mod render_pipeline;
mod render_resolution;
mod stability;
pub mod vat_crowd;
pub use render_resolution::{
    RenderResolution, ResolutionFilter, ResolutionFit, ResolvedResolution,
};
mod view_texture;
pub use debug_draw::{
    DEBUG_CIRCLE_SEGMENTS, DEBUG_DRAW, DebugCircle, DebugDraw, DebugLine, MAX_DEBUG_SEGMENTS,
};
pub use pixel_mode::{
    MAX_INTERNAL_SIDE, MAX_OVERSCAN, MIN_INTERNAL_SIDE, OutlineKernel, PIXEL_WORLD_SIZE_RANGE,
    PixelFallback, PixelOutlineSettings, PixelSettings, validate_pixel_rect,
};
pub use render_lut::{
    LUT_DITHER_STEPS, LUT_SIZES, LutBlendMode, LutFilter, LutPreset, LutSettings, ToneMapping,
};
pub use render_pipeline::{
    BloomSettings, ContactShadowSettings, DofSettings, EnvironmentSettings, FogSettings, HdrMode,
    MAX_RENDER_VIEW_PIXELS, MAX_RENDER_VIEWS, MAX_SURFACE_PARAMETERS, PostProcessSettings,
    RenderPipeline, RenderView, RenderViewCamera, SkySettings, SsaoSettings, SurfaceDefinition,
    TransparencyMode, ViewProjection,
};
pub use stability::{
    DITHER_FADE, DitherFade, PIXEL_SNAP, PixelSnap, SHADOW_CENTER_LIMIT, SHADOW_MAP_SIZES,
    SHADOW_RADIUS_RANGE, ShadowBounds, ShadowSettings,
};
pub use view_texture::{VIEW_TEXTURE, ViewTexture};
mod registry;
mod validation;
pub use registry::{
    ComponentRegistry, LiveComponentValidation, RuntimeComponentRegistration,
    SceneValidatorRegistrations, SceneValidatorWatch, SpriteFieldValues, builtin_registry,
    default_registry, schema_catalog, validate_optional_field_asset_ref,
    validate_required_field_asset_ref, validate_shape_color, validate_sprite_fields,
    validate_sprite_texture_asset_ref, validate_transform_fields,
};
use registry::{ComponentSpec, LiveAssetRefValidator, SceneValidatorCallback};
pub mod validation_helpers;
use validation_helpers::{check_number, parse_component};
#[cfg(test)]
mod validation_equivalence;
pub use presentation2d::{
    Camera2d, MAX_2D_QUADS, MAX_SPRITE_BATCHES2D, MAX_SPRITE_TINT_RGB, SPRITE_BATCHES2D, Sprite,
    SpriteAlpha, SpriteBatch2d, SpriteBatches2d, SpriteBlend, SpriteDepth, SpriteInstance2d,
    SpriteOrientation, Tilemap, TilemapFieldValues, interpolate_sprite_batches,
    interpolate_sprite_batches_validated_into, validate_camera2d_fields, validate_sprite_geometry,
    validate_tilemap_fields,
};
pub use validation::{RuntimeValidationValues, ValidationContext};

pub const TRANSFORM: &str = "engine.transform3d@1";
pub const SHAPE: &str = "engine.shape@1";
pub const BODY: &str = "engine.body@1";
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

/// Parse a compile-time static JSON descriptor into a `serde_json::Value`.
///
/// Kept `#[inline(never)]` so schema/capability sites emit a single call plus
/// compact static string data instead of hundreds of `serde_json::json!` map
/// and array construction instructions.
#[inline(never)]
pub fn parse_static_json(raw: &str) -> Value {
    serde_json::from_str(raw).expect("valid static schema json")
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

impl std::fmt::Display for Diagnostic {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{} at {}: {}",
            self.code, self.path, self.message
        )
    }
}

/// Format the complete structured validation result for a Rust error boundary.
/// Keep the original diagnostics when returning JSON through authoring tools.
pub fn format_diagnostics(diagnostics: &[Diagnostic]) -> String {
    diagnostics
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

type SyncLiveSlice<'a> = &'a [(&'a str, &'a str, &'a (dyn std::any::Any + Sync))];

enum LiveCursor<'a, 'c> {
    None,
    Sync(SyncLiveSlice<'a>, &'c mut usize),
    Any(&'a RuntimeValidationValues<'a>, &'c mut usize),
}

struct EntityValidationSink<'a, 'out> {
    scratch: &'out mut EntityValidationScratch<'a>,
    present_components: &'out mut Vec<&'a str>,
    any_parent: &'out mut bool,
    diagnostics: &'out mut Vec<Diagnostic>,
}

struct EntityValidationScratch<'a> {
    path: String,
    component_path: String,
    asset_path: String,
    live_asset_ref_checks: Vec<(&'a str, &'a dyn std::any::Any, &'a LiveAssetRefValidator)>,
    spec_cache: Vec<(
        &'a str,
        Option<&'a ComponentSpec>,
        std::borrow::Cow<'a, str>,
    )>,
}

impl EntityValidationScratch<'_> {
    fn new() -> Self {
        let mut path = String::with_capacity(64);
        path.push_str("/entities/");
        Self {
            path,
            component_path: String::with_capacity(96),
            asset_path: String::new(),
            live_asset_ref_checks: Vec::new(),
            spec_cache: Vec::new(),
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
        self.validate_registry_values(registry, None)
    }

    /// Internal live-validation projection for a trusted runtime caller only.
    /// Before encoding, the caller must use `runtime_validation_components` to
    /// prove every consumer is paired and preserve all metadata/membership.
    /// Every supplied value must match its original registration and be proven
    /// identical to its JSON roundtrip with all numbers within wire bounds.
    /// No serializer or semantic callback may execute speculatively and rerun.
    /// This is not an alternate public scene-admission or transport interface.
    #[doc(hidden)]
    pub fn validate_runtime_projection(
        &self,
        registry: &ComponentRegistry,
        values: &RuntimeValidationValues<'_>,
    ) -> Vec<Diagnostic> {
        self.validate_registry_values(registry, Some(values))
    }

    fn validate_registry_values<'a>(
        &'a self,
        registry: &'a ComponentRegistry,
        live: Option<&'a RuntimeValidationValues<'a>>,
    ) -> Vec<Diagnostic> {
        const PARALLEL_SCENE_VALIDATION_THRESHOLD: usize = 512;
        const PARALLEL_SCENE_VALIDATION_MIN_CHUNK: usize = 64;

        let live_sync = match live {
            None => Some(None),
            Some(values) => values.as_sync_slice().map(Some),
        };
        if self.entities.len() >= PARALLEL_SCENE_VALIDATION_THRESHOLD
            && self.entities.len() <= MAX_ENTITIES
            && parallel::worker_count() > 1
            && let Some(live_sync) = live_sync
        {
            return self.validate_registry_values_parallel(
                registry,
                live,
                live_sync,
                PARALLEL_SCENE_VALIDATION_MIN_CHUNK,
            );
        }
        self.validate_registry_values_sequential(registry, live)
    }

    fn validate_registry_values_parallel<'a>(
        &'a self,
        registry: &'a ComponentRegistry,
        live: Option<&'a RuntimeValidationValues<'a>>,
        live_sync: Option<SyncLiveSlice<'a>>,
        min_chunk: usize,
    ) -> Vec<Diagnostic> {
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

        let entries: Vec<(&'a String, &'a EntityDef)> = self.entities.iter().collect();
        let has_cache_decode = registry.has_cache_decode;

        struct ChunkOutput<'a> {
            diagnostics: Vec<Diagnostic>,
            deferred: Vec<(usize, usize)>,
            present_components: Vec<&'a str>,
            any_parent: bool,
        }

        let chunks = parallel::map_chunks(entries.len(), min_chunk, |range| {
            let mut chunk_diags = Vec::new();
            let mut deferred = Vec::new();
            let mut present_components: Vec<&'a str> = Vec::new();
            let mut any_parent = false;
            let mut live_cursor = live_sync.map_or(0, |slice| {
                validation::partition_point_sync_slice(slice, entries[range.start].0)
            });
            let mut scratch = EntityValidationScratch::new();
            for idx in range {
                let (id, entity) = entries[idx];
                if has_cache_decode
                    && entity.components.keys().any(|kind| {
                        registry
                            .components
                            .get(kind.as_str())
                            .is_some_and(|spec| spec.cache_decode)
                    })
                {
                    deferred.push((chunk_diags.len(), idx));
                    continue;
                }
                let mut sink = EntityValidationSink {
                    scratch: &mut scratch,
                    present_components: &mut present_components,
                    any_parent: &mut any_parent,
                    diagnostics: &mut chunk_diags,
                };
                self.validate_entity_entry(
                    registry,
                    None,
                    live_sync.map_or(LiveCursor::None, |slice| {
                        LiveCursor::Sync(slice, &mut live_cursor)
                    }),
                    id,
                    entity,
                    &mut sink,
                );
            }
            ChunkOutput {
                diagnostics: chunk_diags,
                deferred,
                present_components,
                any_parent,
            }
        });

        let mut context = ValidationContext::new_without_names(self, registry, live);
        let mut present_components: Vec<&'a str> = Vec::new();
        let mut any_parent = false;
        let mut deferred_scratch: Option<EntityValidationScratch<'a>> = None;

        for chunk in chunks {
            any_parent |= chunk.any_parent;
            for name in chunk.present_components {
                if let Err(pos) = present_components.binary_search(&name) {
                    present_components.insert(pos, name);
                }
            }
            if chunk.deferred.is_empty() {
                diagnostics.extend(chunk.diagnostics);
            } else {
                let scratch = deferred_scratch.get_or_insert_with(EntityValidationScratch::new);
                let mut chunk_iter = chunk.diagnostics.into_iter();
                let mut emitted = 0usize;
                for (diag_pos, entity_idx) in chunk.deferred {
                    while emitted < diag_pos {
                        if let Some(diag) = chunk_iter.next() {
                            diagnostics.push(diag);
                        }
                        emitted += 1;
                    }
                    let (id, entity) = entries[entity_idx];
                    let mut live_cursor = live_sync.map_or(0, |slice| {
                        validation::partition_point_sync_slice(slice, id.as_str())
                    });
                    let mut sink = EntityValidationSink {
                        scratch,
                        present_components: &mut present_components,
                        any_parent: &mut any_parent,
                        diagnostics: &mut diagnostics,
                    };
                    self.validate_entity_entry(
                        registry,
                        Some(&context),
                        live_sync.map_or(LiveCursor::None, |slice| {
                            LiveCursor::Sync(slice, &mut live_cursor)
                        }),
                        id,
                        entity,
                        &mut sink,
                    );
                }
                diagnostics.extend(chunk_iter);
            }
        }

        context.finish_components(
            present_components,
            diagnostics.is_empty().then_some(registry),
        );
        if any_parent {
            self.validate_hierarchy(&mut diagnostics);
        }
        self.run_scene_validators(registry, &context, &mut diagnostics);
        diagnostics
    }

    fn validate_registry_values_sequential<'a>(
        &'a self,
        registry: &'a ComponentRegistry,
        live: Option<&'a RuntimeValidationValues<'a>>,
    ) -> Vec<Diagnostic> {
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
        let mut context = ValidationContext::new_without_names(self, registry, live);
        let mut present_components: Vec<&str> = Vec::new();
        let mut live_cursor = 0usize;
        let mut scratch = EntityValidationScratch::new();
        let mut any_parent = false;
        for (id, entity) in &self.entities {
            let mut sink = EntityValidationSink {
                scratch: &mut scratch,
                present_components: &mut present_components,
                any_parent: &mut any_parent,
                diagnostics: &mut diagnostics,
            };
            self.validate_entity_entry(
                registry,
                Some(&context),
                live.map_or(LiveCursor::None, |values| {
                    LiveCursor::Any(values, &mut live_cursor)
                }),
                id,
                entity,
                &mut sink,
            );
        }
        context.finish_components(
            present_components,
            diagnostics.is_empty().then_some(registry),
        );
        if any_parent {
            self.validate_hierarchy(&mut diagnostics);
        }
        self.run_scene_validators(registry, &context, &mut diagnostics);
        diagnostics
    }

    fn validate_entity_entry<'a>(
        &'a self,
        registry: &'a ComponentRegistry,
        context: Option<&ValidationContext<'a>>,
        mut live_cursor: LiveCursor<'a, '_>,
        id: &'a String,
        entity: &'a EntityDef,
        sink: &mut EntityValidationSink<'a, '_>,
    ) {
        let scratch = &mut *sink.scratch;
        let present_components = &mut *sink.present_components;
        let any_parent = &mut *sink.any_parent;
        let diagnostics = &mut *sink.diagnostics;
        scratch.path.truncate("/entities/".len());
        let id_valid = is_canonical_uuid(id);
        if id_valid {
            scratch.path.push_str(id);
        } else {
            scratch.path.push_str(&pointer_segment(id));
            diagnostics.push(Diagnostic::new(
                "invalid_id",
                &scratch.path,
                "IDs must be lowercase, hyphenated UUID strings.",
            ));
        }
        let entity_path_len = scratch.path.len();
        if id == &self.id {
            diagnostics.push(Diagnostic::new(
                "duplicate_id",
                &scratch.path,
                "The scene and an entity cannot share an ID.",
            ));
        }
        if !label_is_valid(&entity.label) {
            scratch.path.push_str("/label");
            validate_label(&entity.label, &scratch.path, diagnostics);
            scratch.path.truncate(entity_path_len);
        }
        if let Some(parent) = &entity.parent {
            *any_parent = true;
            scratch.path.push_str("/parent");
            validate_id(parent, &scratch.path, diagnostics);
            if !self.entities.contains_key(parent) {
                diagnostics.push(Diagnostic::new(
                    "missing_parent",
                    &scratch.path,
                    format!("Parent entity {parent} does not exist."),
                ));
            }
            scratch.path.truncate(entity_path_len);
        }
        if entity.components.len() > MAX_COMPONENTS_PER_ENTITY {
            for kind in entity.components.keys() {
                if let Err(pos) = present_components.binary_search(&kind.as_str()) {
                    present_components.insert(pos, kind.as_str());
                }
            }
            diagnostics.push(Diagnostic::new(
                "component_limit",
                format!("{}/components", scratch.path),
                format!("At most {MAX_COMPONENTS_PER_ENTITY} components are allowed."),
            ));
            return;
        }
        let mut all_known = true;
        let mut has_json_asset_refs = false;
        scratch.live_asset_ref_checks.clear();
        for (kind, value) in &entity.components {
            let kind_str = kind.as_str();
            let (spec_opt, escaped_kind): (Option<&ComponentSpec>, &str) =
                if let Some((_, spec, seg)) =
                    scratch.spec_cache.iter().find(|(k, _, _)| *k == kind_str)
                {
                    (*spec, seg.as_ref())
                } else {
                    if let Err(pos) = present_components.binary_search(&kind_str) {
                        present_components.insert(pos, kind_str);
                    }
                    let spec = registry.components.get(kind_str);
                    let seg = pointer_segment(kind_str);
                    scratch.spec_cache.push((kind_str, spec, seg));
                    let last = scratch.spec_cache.last().unwrap();
                    (last.1, last.2.as_ref())
                };
            scratch.component_path.clear();
            scratch.component_path.push_str(&scratch.path);
            scratch.component_path.push_str("/components/");
            scratch.component_path.push_str(escaped_kind);
            match spec_opt {
                Some(spec) => {
                    let declares_asset_refs = spec
                        .asset_references
                        .as_ref()
                        .is_some_and(|r| !r.is_empty());
                    let live_value: Option<&'a dyn std::any::Any> = match &mut live_cursor {
                        LiveCursor::Sync(slice, cursor) => {
                            validation::get_from_sync_slice(slice, cursor, id, kind)
                                .map(|v| v as &'a dyn std::any::Any)
                        }
                        LiveCursor::Any(values, cursor) => values.get_from(cursor, id, kind),
                        LiveCursor::None => None,
                    };
                    if let Some(value) = live_value {
                        let Some(live_spec) = spec.live.as_ref().filter(|live_spec| {
                            spec.runtime_live && live_spec.type_id == value.type_id()
                        }) else {
                            diagnostics.push(Diagnostic::new(
                                "invalid_runtime_projection",
                                &scratch.component_path,
                                "Live value does not match its enabled typed registration",
                            ));
                            continue;
                        };
                        if let Some(live_diags) =
                            (live_spec.validate)(value, &scratch.component_path)
                        {
                            diagnostics.extend(live_diags);
                        } else {
                            diagnostics.push(Diagnostic::new(
                                "invalid_runtime_projection",
                                &scratch.component_path,
                                "Live value failed typed runtime eligibility",
                            ));
                            continue;
                        }
                        if declares_asset_refs {
                            if let Some(check_assets) = &live_spec.live_asset_refs {
                                scratch.live_asset_ref_checks.push((
                                    kind.as_str(),
                                    value,
                                    check_assets,
                                ));
                            } else {
                                has_json_asset_refs = true;
                            }
                        }
                    } else {
                        if declares_asset_refs {
                            has_json_asset_refs = true;
                        }
                        if spec.cache_decode {
                            let typed = spec
                                .typed
                                .as_ref()
                                .expect("Only typed components can opt in");
                            let context =
                                context.expect("cache_decode entity runs with ValidationContext");
                            diagnostics.extend((typed.validate)(
                                context,
                                kind,
                                value,
                                &scratch.component_path,
                            ));
                        } else {
                            diagnostics.extend((spec.validate)(value, &scratch.component_path));
                        }
                    }
                    for required in &spec.requires {
                        require_component(entity, required, &scratch.path, diagnostics);
                    }
                }
                None => {
                    all_known = false;
                    diagnostics.push(Diagnostic::new(
                        "unknown_component",
                        &scratch.component_path,
                        format!("Component {kind} is not registered."),
                    ));
                }
            }
        }
        // One shared budget covers all component selectors on this entity.
        // Unknown components already have precise diagnostics above.
        if all_known {
            if has_json_asset_refs {
                if let Err(errors) = registry
                    .validate_entity_asset_references_with_buf(entity, &mut scratch.asset_path)
                {
                    diagnostics.extend(errors.into_iter().map(|mut error| {
                        error.path = format!("{}{}", scratch.path, error.path);
                        error
                    }));
                }
            } else if !scratch.live_asset_ref_checks.is_empty() {
                let mut visits = 0usize;
                let mut references = 0usize;
                for &(kind, value, check_assets) in &scratch.live_asset_ref_checks {
                    if let Err(mut error) = check_assets(value, &mut visits, &mut references) {
                        error.path = format!(
                            "{}/components/{}{}",
                            scratch.path,
                            pointer_segment(kind),
                            error.path
                        );
                        diagnostics.push(error);
                        break;
                    }
                }
            }
        }
    }

    fn run_scene_validators(
        &self,
        registry: &ComponentRegistry,
        context: &ValidationContext<'_>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        for validator in registry.scene_validators.values() {
            if let Some(reads) = validator.runtime_reads.as_ref()
                && let Some(triggers) = reads.active_when_present.as_ref()
                && !triggers.iter().any(|name| context.has_component(name))
                && !reads
                    .active_when_pairs
                    .iter()
                    .any(|(a, b)| context.has_component(a) && context.has_component(b))
            {
                continue;
            }
            diagnostics.extend(match &validator.callback {
                SceneValidatorCallback::Raw(validate) => validate(self),
                SceneValidatorCallback::Context(validate) => validate(context),
            });
        }
    }

    /// Execute only the named scene validators in canonical lexical registry order,
    /// using a pre-validated `Scene` shell and borrowed `live` values.
    ///
    /// Used by `WorldValidationCache` on steady-state ticks when only a subset of
    /// watched scene validators had a watched dependency mutate.
    #[doc(hidden)]
    pub fn validate_selected_scene_validators<'a>(
        &'a self,
        registry: &'a ComponentRegistry,
        live: Option<&'a RuntimeValidationValues<'a>>,
        present_components: Vec<&'a str>,
        selected_names: &[&str],
    ) -> Vec<Diagnostic> {
        let mut context = ValidationContext::new_without_names(self, registry, live);
        context.finish_components(present_components, Some(registry));
        let mut diagnostics = Vec::new();
        for (name, validator) in &registry.scene_validators {
            if !selected_names.contains(&name.as_str()) {
                continue;
            }
            diagnostics.extend(match &validator.callback {
                SceneValidatorCallback::Raw(validate) => validate(self),
                SceneValidatorCallback::Context(validate) => validate(&context),
            });
        }
        diagnostics
    }

    /// Returns a cloned scene with derived inline `clips` stripped from any
    /// `engine.rig@1` component that carries a content-addressed `clips_asset`,
    /// or `None` when no entity has hydrated external rig clips.
    ///
    /// External `.rig` assets are already pinned by their SHA-256 `clips_asset`
    /// ID, so stripping runtime-hydrated `clips` keeps authored and hydrated
    /// scenes at the exact same semantic revision.
    pub fn dehydrated_for_revision(&self) -> Option<Scene> {
        let has_hydrated_rig = self.entities.values().any(|entity| {
            entity
                .components
                .get("engine.rig@1")
                .and_then(Value::as_object)
                .is_some_and(|rig| {
                    rig.get("clips_asset").and_then(Value::as_str).is_some()
                        && rig.contains_key("clips")
                })
        });
        if !has_hydrated_rig {
            return None;
        }
        let mut copy = self.clone();
        for entity in copy.entities.values_mut() {
            if let Some(rig) = entity
                .components
                .get_mut("engine.rig@1")
                .and_then(Value::as_object_mut)
                && rig.get("clips_asset").and_then(Value::as_str).is_some()
            {
                rig.remove("clips");
            }
        }
        Some(copy)
    }

    /// Revision is a SHA-256 digest of canonical, recursively key-sorted JSON.
    /// Exact integral numbers in the JavaScript-safe range use integer tokens;
    /// signed zero becomes zero. Other finite floating-point bits are preserved.
    /// It identifies source content, not a proof that the scene is valid.
    pub fn revision(&self) -> String {
        if let Some(dehydrated) = self.dehydrated_for_revision() {
            return canonical_json_revision(&dehydrated);
        }
        canonical_json_revision(self)
    }

    pub fn to_pretty_json(&self) -> Result<String, serde_json::Error> {
        let mut value = serde_json::to_value(self)?;
        canonicalize_value(&mut value);
        let mut output = serde_json::to_string_pretty(&value)?;
        output.push('\n');
        Ok(output)
    }

    fn validate_hierarchy(&self, diagnostics: &mut Vec<Diagnostic>) {
        use std::collections::hash_map::Entry;

        // An entity has at most one parent. Reaching an earlier walk joins a
        // completed chain. Revisiting this walk identifies its first repeated ID.
        // Traversal order follows `self.entities` (BTreeMap), so diagnostics stay deterministic.
        let mut visited = std::collections::HashMap::<&str, usize>::new();
        for (walk, (start, entity)) in self.entities.iter().enumerate() {
            let mut id = start.as_str();
            let mut node = entity;
            while let Some(parent) = node.parent.as_deref() {
                match visited.entry(id) {
                    Entry::Occupied(previous) => {
                        if *previous.get() == walk {
                            diagnostics.push(Diagnostic::new(
                                "hierarchy_cycle",
                                format!("/entities/{}/parent", pointer_segment(id)),
                                "Entity parenting forms a cycle.",
                            ));
                        }
                        break;
                    }
                    Entry::Vacant(entry) => {
                        entry.insert(walk);
                    }
                }
                let Some(parent_entity) = self.entities.get(parent) else {
                    // The membership check already diagnosed this missing parent.
                    break;
                };
                id = parent;
                node = parent_entity;
            }
        }
    }
}

const NOT_LOWER_HEX: [u8; 256] = {
    let mut table = [1u8; 256];
    let mut b = b'0';
    while b <= b'9' {
        table[b as usize] = 0;
        b += 1;
    }
    let mut b = b'a';
    while b <= b'f' {
        table[b as usize] = 0;
        b += 1;
    }
    table
};

/// Returns true iff `value` is a 64-character lowercase hexadecimal SHA-256 content ID.
#[doc(hidden)]
#[inline]
pub fn is_lowercase_sha256(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 64 {
        return false;
    }
    let mut bad = 0u8;
    for &b in bytes {
        bad |= NOT_LOWER_HEX[b as usize];
    }
    bad == 0
}

/// Returns true iff `value` is a canonical lowercase hyphenated UUID string
/// (`8-4-4-4-12` lowercase hex), matching `Uuid::parse_str(v)` + `encode_lower`.
#[inline]
pub fn is_canonical_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    if bytes[8] != b'-' || bytes[13] != b'-' || bytes[18] != b'-' || bytes[23] != b'-' {
        return false;
    }
    let mut bad = 0u8;
    for &b in &bytes[0..8] {
        bad |= NOT_LOWER_HEX[b as usize];
    }
    for &b in &bytes[9..13] {
        bad |= NOT_LOWER_HEX[b as usize];
    }
    for &b in &bytes[14..18] {
        bad |= NOT_LOWER_HEX[b as usize];
    }
    for &b in &bytes[19..23] {
        bad |= NOT_LOWER_HEX[b as usize];
    }
    for &b in &bytes[24..36] {
        bad |= NOT_LOWER_HEX[b as usize];
    }
    bad == 0
}

#[doc(hidden)]
pub fn pointer_segment_escaped(segment: &str) -> std::borrow::Cow<'_, str> {
    pointer_segment(segment)
}

fn pointer_segment(segment: &str) -> std::borrow::Cow<'_, str> {
    if segment.contains(['~', '/']) {
        std::borrow::Cow::Owned(segment.replace('~', "~0").replace('/', "~1"))
    } else {
        std::borrow::Cow::Borrowed(segment)
    }
}

/// Parse an authored identity only in its lowercase, hyphenated wire spelling.
pub fn parse_canonical_uuid(text: &str) -> Option<uuid::Uuid> {
    let uuid = uuid::Uuid::parse_str(text).ok()?;
    let mut canonical = [0; 36];
    (uuid.hyphenated().encode_lower(&mut canonical) == text).then_some(uuid)
}

#[doc(hidden)]
pub fn validate_id(id: &str, path: &str, diagnostics: &mut Vec<Diagnostic>) {
    if !is_canonical_uuid(id) {
        diagnostics.push(Diagnostic::new(
            "invalid_id",
            path,
            "IDs must be lowercase, hyphenated UUID strings.",
        ));
    }
}

#[inline]
fn label_is_valid(label: &str) -> bool {
    let mut count = 0usize;
    let mut has_non_ws = false;
    for ch in label.chars() {
        if ch.is_control() {
            return false;
        }
        count += 1;
        if count > MAX_LABEL_CHARS {
            return false;
        }
        if !ch.is_whitespace() {
            has_non_ws = true;
        }
    }
    has_non_ws
}

#[doc(hidden)]
pub fn validate_label(label: &str, path: &str, diagnostics: &mut Vec<Diagnostic>) {
    if !label_is_valid(label) {
        diagnostics.push(Diagnostic::new("invalid_label", path, format!("Labels must contain 1–{MAX_LABEL_CHARS} characters, non-whitespace content, and no control characters.")));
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

fn canonicalize_value(value: &mut Value) {
    match value {
        Value::Object(object) => {
            object.sort_keys();
            for child in object.values_mut() {
                canonicalize_value(child);
            }
        }
        Value::Array(array) => {
            for child in array {
                canonicalize_value(child);
            }
        }
        Value::Number(number) => {
            // JSON.stringify changes 1.0 to 1 and -0 to 0. Normalize only exact,
            // safely representable integers; never decimal-round fractional values.
            if let Some(value) = number.as_f64()
                && value.is_finite()
                && value.abs() <= 9_007_199_254_740_991.0
                && value.fract() == 0.0
            {
                *number = if value >= 0.0 {
                    serde_json::Number::from(value as u64)
                } else {
                    serde_json::Number::from(value as i64)
                };
            }
        }
        _ => {}
    }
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

/// SHA-256 hex digest of a JSON-compatible value's canonicalized compact JSON encoding.
/// Shared by `Scene::revision` and `PrefabTemplate` revisioning without cloning into a `Scene`.
pub fn canonical_json_revision<T: Serialize + ?Sized>(value: &T) -> String {
    struct BufferedSha256 {
        digest: Sha256,
        buf: [u8; 4096],
        len: usize,
    }
    impl BufferedSha256 {
        fn flush_buf(&mut self) {
            if self.len > 0 {
                self.digest.update(&self.buf[..self.len]);
                self.len = 0;
            }
        }
    }
    impl std::io::Write for BufferedSha256 {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            if data.len() <= self.buf.len() - self.len {
                self.buf[self.len..self.len + data.len()].copy_from_slice(data);
                self.len += data.len();
            } else {
                self.flush_buf();
                if data.len() >= self.buf.len() {
                    self.digest.update(data);
                } else {
                    self.buf[..data.len()].copy_from_slice(data);
                    self.len = data.len();
                }
            }
            Ok(data.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            self.flush_buf();
            Ok(())
        }
    }
    let mut canonical =
        serde_json::to_value(value).expect("Document contains only JSON-compatible values");
    canonicalize_value(&mut canonical);
    let mut writer = BufferedSha256 {
        digest: Sha256::new(),
        buf: [0u8; 4096],
        len: 0,
    };
    serde_json::to_writer(&mut writer, &canonical).expect("Canonical document is JSON-compatible");
    writer.flush_buf();
    format!("{:x}", writer.digest.finalize())
}

#[cfg(test)]
mod lib_tests;
