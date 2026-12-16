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
    AlphaMode, LightDefinition, LightKind, MaterialFeatures, MaterialOutline, MaterialShading,
    MaterialTextureTransforms, TextureTransform, ToonGlint, ToonShading, ToonTextureMode,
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
    LUT_DITHER_STEPS, LUT_SIZES, LutBlendMode, LutFilter, LutSettings, ToneMapping,
};
pub use render_pipeline::{
    BloomSettings, EnvironmentSettings, HdrMode, MAX_RENDER_VIEW_PIXELS, MAX_RENDER_VIEWS,
    MAX_SURFACE_PARAMETERS, PostProcessSettings, RenderPipeline, RenderView, RenderViewCamera,
    SurfaceDefinition, TransparencyMode, ViewProjection,
};
pub use stability::{
    DITHER_FADE, DitherFade, PIXEL_SNAP, PixelSnap, SHADOW_CENTER_LIMIT, SHADOW_MAP_SIZES,
    SHADOW_RADIUS_RANGE, ShadowBounds, ShadowSettings,
};
pub use view_texture::{VIEW_TEXTURE, ViewTexture};
mod validation;
pub mod validation_helpers;
use validation_helpers::{check_number, parse_component};
#[cfg(test)]
mod validation_equivalence;
pub use presentation2d::{
    Camera2d, MAX_2D_QUADS, MAX_SPRITE_BATCHES2D, MAX_SPRITE_TINT_RGB, SPRITE_BATCHES2D, Sprite,
    SpriteAlpha, SpriteBatch2d, SpriteBatches2d, SpriteBlend, SpriteDepth, SpriteInstance2d,
    SpriteOrientation, Tilemap, interpolate_sprite_batches,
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
                self.validate_entity_entry(
                    registry,
                    None,
                    live_sync.map(|slice| (slice, &mut live_cursor)),
                    None,
                    id,
                    entity,
                    &mut scratch,
                    &mut present_components,
                    &mut any_parent,
                    &mut chunk_diags,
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
                    self.validate_entity_entry(
                        registry,
                        Some(&context),
                        live_sync.map(|slice| (slice, &mut live_cursor)),
                        None,
                        id,
                        entity,
                        scratch,
                        &mut present_components,
                        &mut any_parent,
                        &mut diagnostics,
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
            self.validate_entity_entry(
                registry,
                Some(&context),
                None,
                live.map(|values| (values, &mut live_cursor)),
                id,
                entity,
                &mut scratch,
                &mut present_components,
                &mut any_parent,
                &mut diagnostics,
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

    #[allow(clippy::too_many_arguments)]
    fn validate_entity_entry<'a>(
        &'a self,
        registry: &'a ComponentRegistry,
        context: Option<&ValidationContext<'a>>,
        mut live_sync: Option<(SyncLiveSlice<'a>, &mut usize)>,
        mut live_any: Option<(&'a RuntimeValidationValues<'a>, &mut usize)>,
        id: &'a String,
        entity: &'a EntityDef,
        scratch: &mut EntityValidationScratch<'a>,
        present_components: &mut Vec<&'a str>,
        any_parent: &mut bool,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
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
                    let live_value: Option<&'a dyn std::any::Any> =
                        if let Some((slice, cursor)) = live_sync.as_mut() {
                            validation::get_from_sync_slice(slice, cursor, id, kind)
                                .map(|v| v as &'a dyn std::any::Any)
                        } else if let Some((values, cursor)) = live_any.as_mut() {
                            values.get_from(cursor, id, kind)
                        } else {
                            None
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

    /// Revision is a SHA-256 digest of canonical, recursively key-sorted JSON.
    /// Exact integral numbers in the JavaScript-safe range use integer tokens;
    /// signed zero becomes zero. Other finite floating-point bits are preserved.
    /// It identifies source content, not a proof that the scene is valid.
    pub fn revision(&self) -> String {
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
            serde_json::to_value(self).expect("Scene contains only JSON-compatible values");
        canonicalize_value(&mut canonical);
        let mut writer = BufferedSha256 {
            digest: Sha256::new(),
            buf: [0u8; 4096],
            len: 0,
        };
        serde_json::to_writer(&mut writer, &canonical).expect("Canonical scene is JSON-compatible");
        writer.flush_buf();
        format!("{:x}", writer.digest.finalize())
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
    Capsule,
    Cylinder,
    Ring,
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
            "parent": "null or an existing entity UUID; no cycles"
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
                "description":"Centered visual geometry with UV0. Box/sphere diameter 1; Y-axis cylinder radius .5 height 1; capsule radius .25 straight .5; Y-axis torus ring major radius .35 tube .15. Scale supplies dimensions; colliders are separate.",
                "requires":[TRANSFORM],
                "fields": {
                    "kind":{"type":"string", "enum":["box", "sphere", "capsule", "cylinder", "ring"]},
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

        }
    })
}

type ComponentValidator = std::sync::Arc<dyn Fn(&Value, &str) -> Vec<Diagnostic> + Send + Sync>;
type SceneValidator = std::sync::Arc<dyn Fn(&Scene) -> Vec<Diagnostic> + Send + Sync>;
type ContextSceneValidator =
    std::sync::Arc<dyn Fn(&ValidationContext<'_>) -> Vec<Diagnostic> + Send + Sync>;
type ContextComponentValidator = std::sync::Arc<
    dyn for<'scene> Fn(
            &ValidationContext<'scene>,
            &'scene str,
            &'scene Value,
            &str,
        ) -> Vec<Diagnostic>
        + Send
        + Sync,
>;

#[derive(Clone)]
struct TypedComponentValidation {
    type_id: std::any::TypeId,
    validate: ContextComponentValidator,
}

#[derive(Clone)]
#[doc(hidden)]
pub struct LiveComponentValidation {
    type_id: std::any::TypeId,
    validate: LiveComponentValidator,
    live_asset_refs: Option<LiveAssetRefValidator>,
}
impl LiveComponentValidation {
    pub fn validate_at(&self, value: &dyn std::any::Any, path: &str) -> Option<Vec<Diagnostic>> {
        if self.type_id != value.type_id() {
            return None;
        }
        (self.validate)(value, path)
    }

    pub fn has_live_asset_refs(&self) -> bool {
        self.live_asset_refs.is_some()
    }

    pub fn validate_asset_refs(
        &self,
        value: &dyn std::any::Any,
        visits: &mut usize,
        references: &mut usize,
    ) -> Option<Result<(), Diagnostic>> {
        let check = self.live_asset_refs.as_ref()?;
        if self.type_id != value.type_id() {
            return None;
        }
        Some(check(value, visits, references))
    }
}

type LiveComponentValidator =
    std::sync::Arc<dyn Fn(&dyn std::any::Any, &str) -> Option<Vec<Diagnostic>> + Send + Sync>;
type LiveAssetRefValidator = std::sync::Arc<
    dyn Fn(&dyn std::any::Any, &mut usize, &mut usize) -> Result<(), Diagnostic> + Send + Sync,
>;

#[derive(Clone)]
enum SceneValidatorCallback {
    Raw(SceneValidator),
    Context(ContextSceneValidator),
}

#[derive(Clone)]
struct RegisteredSceneValidator {
    identity: std::sync::Arc<()>,
    callback: SceneValidatorCallback,
    runtime_reads: Option<RuntimeSceneReads>,
}

#[derive(Clone)]
struct RuntimeSceneReads {
    components: BTreeSet<String>,
    borrowed: Vec<(String, std::any::TypeId)>,
    blocked_present: BTreeSet<String>,
    conditional_reads: Vec<(Vec<String>, Vec<String>)>,
    active_when_present: Option<Vec<String>>,
    active_when_pairs: Vec<(String, String)>,
}

/// Opaque identities captured before a trusted registration batch. Cloning a
/// registry preserves identities; re-registering a callback creates a new one.
#[doc(hidden)]
pub struct SceneValidatorRegistrations(BTreeMap<String, std::sync::Arc<()>>);

/// Identity of the exact model registration paired with a live component codec.
#[doc(hidden)]
#[derive(Clone)]
pub struct RuntimeComponentRegistration(std::sync::Arc<()>);

#[derive(Clone)]
struct ComponentSpec {
    identity: std::sync::Arc<()>,
    descriptor: Value,
    requires: Vec<String>,
    validate: ComponentValidator,
    typed: Option<TypedComponentValidation>,
    live: Option<LiveComponentValidation>,
    cache_decode: bool,
    share_identical_decode: bool,
    runtime_live: bool,
    original_typed_semantics: bool,
    asset_references: Option<Vec<AssetReferenceDeclaration>>,
}

/// Explicit registration is the authority for both parsing and discovery.
#[derive(Clone, Default)]
pub struct ComponentRegistry {
    components: BTreeMap<String, ComponentSpec>,
    scene_validators: BTreeMap<String, RegisteredSceneValidator>,
    has_cache_decode: bool,
    has_shared_decode: bool,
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
        let requires = descriptor
            .get("requires")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        self.components.insert(
            name.into(),
            ComponentSpec {
                identity: std::sync::Arc::new(()),
                descriptor,
                requires,
                validate: std::sync::Arc::new(validate),
                typed: None,
                live: None,
                cache_decode: false,
                share_identical_decode: false,
                runtime_live: false,
                original_typed_semantics: false,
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
        let spec = self.components.get_mut(name).unwrap();
        spec.typed = Some(TypedComponentValidation {
            type_id: std::any::TypeId::of::<T>(),
            validate: std::sync::Arc::new(move |context, name, value, path| {
                match context.decode_value::<T>(name, value) {
                    Ok(component) => validate(&component)
                        .err()
                        .map(|error| vec![Diagnostic::new("invalid_component", path, error)])
                        .unwrap_or_default(),
                    Err(error) => vec![Diagnostic::new("invalid_component", path, error)],
                }
            }),
        });
        spec.live = Some(LiveComponentValidation {
            type_id: std::any::TypeId::of::<T>(),
            validate: std::sync::Arc::new(move |value, path| {
                let component = value
                    .downcast_ref::<T>()
                    .expect("Live component type checked");
                Some(
                    validate(component)
                        .err()
                        .map(|error| vec![Diagnostic::new("invalid_component", path, error)])
                        .unwrap_or_default(),
                )
            }),
            live_asset_refs: None,
        });
        spec.original_typed_semantics = true;
        Ok(())
    }

    /// Attach a trusted live typed validator for a built-in raw registration
    /// (`Transform`, `Shape`, `Body`) without altering its JSON/catalog contract.
    /// Returning `None` signals fallback to the original JSON validator.
    #[doc(hidden)]
    pub fn attach_live_component_validator<T: 'static>(
        &mut self,
        name: &str,
        validate: impl Fn(&T, &str) -> Option<Vec<Diagnostic>> + Send + Sync + 'static,
    ) -> Result<(), String> {
        let spec = self
            .components
            .get_mut(name)
            .ok_or_else(|| format!("Component {name} is not registered."))?;
        if spec.typed.is_some() || spec.live.is_some() {
            return Err(format!(
                "Component {name} already has a typed or live registration."
            ));
        }
        spec.live = Some(LiveComponentValidation {
            type_id: std::any::TypeId::of::<T>(),
            validate: std::sync::Arc::new(move |value, path| {
                let component = value
                    .downcast_ref::<T>()
                    .expect("Live component type checked");
                validate(component, path)
            }),
            live_asset_refs: None,
        });
        spec.original_typed_semantics = true;
        Ok(())
    }

    /// Attach a trusted live typed validator plus live asset-reference checker
    /// for a built-in component (e.g., `engine.sprite@1`) whose runtime ECS type
    /// lives in `engine_core` while its JSON validator is a built-in borrowed
    /// fast path in `engine_model`.
    #[doc(hidden)]
    pub fn attach_live_component_validator_with_assets<T: 'static>(
        &mut self,
        name: &str,
        validate: impl Fn(&T, &str) -> Option<Vec<Diagnostic>> + Send + Sync + 'static,
        live_asset_refs: impl Fn(&T, &mut usize, &mut usize) -> Result<(), Diagnostic>
        + Send
        + Sync
        + 'static,
    ) -> Result<(), String> {
        let spec = self
            .components
            .get_mut(name)
            .ok_or_else(|| format!("Component {name} is not registered."))?;
        if spec.live.is_some() {
            return Err(format!("Component {name} already has a live registration."));
        }
        spec.live = Some(LiveComponentValidation {
            type_id: std::any::TypeId::of::<T>(),
            validate: std::sync::Arc::new(move |value, path| {
                let component = value
                    .downcast_ref::<T>()
                    .expect("Live component type checked");
                validate(component, path)
            }),
            live_asset_refs: Some(std::sync::Arc::new(move |value, visits, references| {
                let component = value
                    .downcast_ref::<T>()
                    .expect("Live component type checked");
                live_asset_refs(component, visits, references)
            })),
        });
        spec.original_typed_semantics = true;
        Ok(())
    }

    /// Replace the live typed validator of an already-registered built-in component whose
    /// runtime ECS type lives in `engine_core` (e.g., `engine.camera2d@1`, `engine.tilemap@1`).
    #[doc(hidden)]
    pub fn replace_live_component_validator<T: 'static>(
        &mut self,
        name: &str,
        validate: impl Fn(&T, &str) -> Option<Vec<Diagnostic>> + Send + Sync + 'static,
        live_asset_refs: Option<
            impl Fn(&T, &mut usize, &mut usize) -> Result<(), Diagnostic> + Send + Sync + 'static,
        >,
    ) -> Result<(), String> {
        let spec = self
            .components
            .get_mut(name)
            .ok_or_else(|| format!("Component {name} is not registered."))?;
        if !spec.original_typed_semantics || spec.runtime_live {
            return Err(format!(
                "Component {name} cannot replace its live validator after override or activation."
            ));
        }
        spec.live = Some(LiveComponentValidation {
            type_id: std::any::TypeId::of::<T>(),
            validate: std::sync::Arc::new(move |value, path| {
                let component = value
                    .downcast_ref::<T>()
                    .expect("Live component type checked");
                validate(component, path)
            }),
            live_asset_refs: live_asset_refs.map(|check| -> LiveAssetRefValidator {
                std::sync::Arc::new(move |value, visits, references| {
                    let component = value
                        .downcast_ref::<T>()
                        .expect("Live component type checked");
                    check(component, visits, references)
                })
            }),
        });
        Ok(())
    }

    /// Trusted experimental opt-in: the live adapter must prove that the
    /// borrowed value equals its JSON roundtrip and satisfies numeric transport.
    /// Its serde codecs must be deterministic and have no observable effects;
    /// opting in explicitly permits skipping those codecs during validation.
    /// The original semantic validator still runs at its normal ordered slot.
    /// Raw registrations cannot opt in unless paired with a live validator;
    /// removal/re-registration drops this flag.
    #[doc(hidden)]
    pub fn enable_runtime_component_validation<T: 'static>(
        &mut self,
        name: &str,
    ) -> Result<(), String> {
        let spec = self
            .components
            .get_mut(name)
            .ok_or_else(|| format!("Component {name} is not registered."))?;
        if !spec
            .live
            .as_ref()
            .is_some_and(|live| live.type_id == std::any::TypeId::of::<T>())
        {
            return Err(format!(
                "Component {name} is not registered with the requested Rust type."
            ));
        }
        if !spec.original_typed_semantics {
            return Err(format!(
                "Component {name} has an overridden JSON validator and cannot use its original typed callback."
            ));
        }
        spec.runtime_live = true;
        Ok(())
    }

    #[doc(hidden)]
    pub fn capture_scene_validator_registrations(&self) -> SceneValidatorRegistrations {
        SceneValidatorRegistrations(
            self.scene_validators
                .iter()
                .map(|(name, validator)| (name.clone(), validator.identity.clone()))
                .collect(),
        )
    }

    /// Certify only callbacks installed since the captured registration batch.
    /// Trusted callbacks may inspect all metadata and component membership, but
    /// promise to read JSON payloads only from `components`. They may receive an
    /// internal projection with other payloads withheld. `blocked_present`
    /// disables that projection whenever any listed component exists, including
    /// owners that can invoke custom callbacks with unrestricted scene access.
    /// Existing raw/context registrations remain opaque unless explicitly paired
    /// with this contract. This declaration is not inferred from public names.
    #[doc(hidden)]
    pub fn declare_runtime_scene_reads_since(
        &mut self,
        before: &SceneValidatorRegistrations,
        components: &BTreeSet<String>,
        blocked_present: &BTreeSet<String>,
    ) -> Result<(), String> {
        for (name, validator) in &mut self.scene_validators {
            if before
                .0
                .get(name)
                .is_some_and(|identity| std::sync::Arc::ptr_eq(identity, &validator.identity))
            {
                continue;
            }
            validator.runtime_reads = Some(RuntimeSceneReads {
                components: components.clone(),
                borrowed: Vec::new(),
                blocked_present: blocked_present.clone(),
                conditional_reads: Vec::new(),
                active_when_present: None,
                active_when_pairs: Vec::new(),
            });
        }
        Ok(())
    }

    /// Fine-grained payload-read and trigger declaration for built-in pure engine
    /// scene validators. `conditional_reads` pairs `(triggers, reads)`: when any
    /// trigger is present in the scene, `reads` are treated as inspected payloads.
    /// `active_when_present`: when `Some(triggers)` and none are present, the
    /// validator is guaranteed to emit no diagnostics and have no side effects.
    #[doc(hidden)]
    pub fn declare_builtin_scene_validator_reads(
        &mut self,
        name: &str,
        unconditional_reads: &[&str],
        conditional_reads: &[(&[&str], &[&str])],
        active_when_present: Option<&[&str]>,
    ) -> Result<(), String> {
        self.declare_builtin_scene_validator_reads_with_blockers(
            name,
            unconditional_reads,
            conditional_reads,
            active_when_present,
            &[],
        )
    }

    /// Fine-grained payload-read, trigger, and blocker declaration for built-in
    /// pure engine scene validators that must fall back to complete-scene
    /// projection whenever any `blocked_present` component is present.
    #[doc(hidden)]
    pub fn declare_builtin_scene_validator_reads_with_blockers(
        &mut self,
        name: &str,
        unconditional_reads: &[&str],
        conditional_reads: &[(&[&str], &[&str])],
        active_when_present: Option<&[&str]>,
        blocked_present: &[&str],
    ) -> Result<(), String> {
        let validator = self
            .scene_validators
            .get_mut(name)
            .ok_or_else(|| format!("Scene validator {name} is not registered."))?;
        validator.runtime_reads = Some(RuntimeSceneReads {
            components: unconditional_reads
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            borrowed: Vec::new(),
            blocked_present: blocked_present.iter().map(|s| (*s).to_owned()).collect(),
            conditional_reads: conditional_reads
                .iter()
                .map(|(triggers, reads)| {
                    (
                        triggers.iter().map(|s| (*s).to_owned()).collect(),
                        reads.iter().map(|s| (*s).to_owned()).collect(),
                    )
                })
                .collect(),
            active_when_present: active_when_present
                .map(|triggers| triggers.iter().map(|s| (*s).to_owned()).collect()),
            active_when_pairs: Vec::new(),
        });
        Ok(())
    }

    fn add_builtin_scene_validator_active_pairs(
        &mut self,
        name: &str,
        pairs: &[(&str, &str)],
    ) -> Result<(), String> {
        let reads = self
            .scene_validators
            .get_mut(name)
            .and_then(|validator| validator.runtime_reads.as_mut())
            .ok_or_else(|| format!("Validator {name} needs a declared read contract."))?;
        reads.active_when_pairs.extend(
            pairs
                .iter()
                .map(|(a, b)| ((*a).to_owned(), (*b).to_owned())),
        );
        Ok(())
    }

    /// Require a matching Rust type before withholding a payload that a
    /// context validator borrows. Resolve the type at projection time because
    /// the component can belong to a different, later-installed plugin.
    /// Unconditional and conditional JSON reads still take precedence.
    #[doc(hidden)]
    pub fn declare_builtin_scene_validator_borrow<T: 'static>(
        &mut self,
        name: &str,
        component: &str,
    ) -> Result<(), String> {
        let reads = self
            .scene_validators
            .get_mut(name)
            .filter(|validator| matches!(validator.callback, SceneValidatorCallback::Context(_)))
            .and_then(|validator| validator.runtime_reads.as_mut())
            .ok_or_else(|| format!("Context validator {name} needs a declared read contract."))?;
        reads
            .borrowed
            .push((component.into(), std::any::TypeId::of::<T>()));
        Ok(())
    }

    /// Whether every registered scene validator has declared a runtime read contract.
    #[doc(hidden)]
    pub fn all_scene_validators_declared(&self) -> bool {
        self.scene_validators
            .values()
            .all(|v| v.runtime_reads.is_some())
    }

    /// Determine payloads that every paired callback promises not to inspect.
    /// An opaque callback or present blocker selects the complete legacy path
    /// before any serializers or semantic callbacks execute.
    #[doc(hidden)]
    pub fn runtime_validation_components(&self, present: &BTreeSet<&str>) -> BTreeSet<String> {
        self.runtime_validation_components_matching(|name| present.contains(name))
    }

    /// Ask about live membership only for payloads and blockers that can affect
    /// this projection. A callback's read contract applies even when it is idle.
    #[doc(hidden)]
    pub fn runtime_validation_components_matching(
        &self,
        mut present: impl FnMut(&str) -> bool,
    ) -> BTreeSet<String> {
        let mut candidates = BTreeSet::new();
        for (name, spec) in &self.components {
            if !spec.runtime_live
                || (spec
                    .asset_references
                    .as_ref()
                    .is_some_and(|refs| !refs.is_empty())
                    && spec
                        .live
                        .as_ref()
                        .is_none_or(|live| live.live_asset_refs.is_none()))
            {
                continue;
            }
            let can_withhold = self.scene_validators.values().all(|v| {
                v.runtime_reads
                    .as_ref()
                    .is_some_and(|reads| !reads.components.contains(name))
            });
            if can_withhold && present(name) {
                candidates.insert(name.clone());
            }
        }
        if !candidates.is_empty() {
            for validator in self.scene_validators.values() {
                let Some(reads) = &validator.runtime_reads else {
                    candidates.clear();
                    break;
                };
                if reads.blocked_present.iter().any(|name| present(name)) {
                    candidates.clear();
                    break;
                }
                for (name, expected) in &reads.borrowed {
                    if candidates.contains(name)
                        && self.runtime_validation_type(name) != Some(*expected)
                    {
                        candidates.remove(name);
                    }
                }
                for (triggers, read_list) in &reads.conditional_reads {
                    if triggers.iter().any(|t| present(t)) {
                        candidates.retain(|name| !read_list.iter().any(|r| r == name));
                    }
                }
                if candidates.is_empty() {
                    break;
                }
            }
        }
        candidates
    }

    /// Whether any registered scene validator needs to execute for the given
    /// set of present component names. Returns `true` for any opaque validator
    /// or any validator without an `active_when_present` trigger guard.
    #[doc(hidden)]
    pub fn has_active_scene_validators(&self, present: &BTreeSet<&str>) -> bool {
        self.scene_validators.values().any(|validator| {
            let Some(reads) = validator.runtime_reads.as_ref() else {
                return true;
            };
            let Some(triggers) = reads.active_when_present.as_ref() else {
                return true;
            };
            triggers.iter().any(|name| present.contains(name.as_str()))
                || reads
                    .active_when_pairs
                    .iter()
                    .any(|(a, b)| present.contains(a.as_str()) && present.contains(b.as_str()))
        })
    }

    #[doc(hidden)]
    pub fn runtime_validation_type(&self, name: &str) -> Option<std::any::TypeId> {
        let spec = self.components.get(name)?;
        spec.runtime_live
            .then(|| spec.live.as_ref().expect("Live runtime component").type_id)
    }

    #[doc(hidden)]
    pub fn capture_runtime_component_registration(
        &self,
        name: &str,
    ) -> Option<RuntimeComponentRegistration> {
        let spec = self.components.get(name)?;
        spec.runtime_live
            .then(|| RuntimeComponentRegistration(spec.identity.clone()))
    }

    #[doc(hidden)]
    pub fn runtime_component_registration_matches(
        &self,
        name: &str,
        registration: &RuntimeComponentRegistration,
    ) -> bool {
        self.components.get(name).is_some_and(|spec| {
            spec.runtime_live
                && (spec.asset_references.as_ref().is_none_or(Vec::is_empty)
                    || spec
                        .live
                        .as_ref()
                        .is_some_and(|live| live.live_asset_refs.is_some()))
                && std::sync::Arc::ptr_eq(&spec.identity, &registration.0)
        })
    }

    /// Whether `name` declares any component asset references.
    #[doc(hidden)]
    pub fn component_has_asset_references(&self, name: &str) -> bool {
        self.components.get(name).is_some_and(|spec| {
            spec.asset_references
                .as_ref()
                .is_some_and(|refs| !refs.is_empty())
        })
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
        self.has_cache_decode = true;
        Ok(())
    }
    /// Built-in fast path for validators that can inspect borrowed JSON without
    /// decoding. Keep the typed registration available to validation-context
    /// consumers; opting into shared decoding still uses its typed validator.
    pub(crate) fn set_borrowed_validator(
        &mut self,
        name: &str,
        validate: impl Fn(&Value, &str) -> Vec<Diagnostic> + Send + Sync + 'static,
    ) {
        let spec = self.components.get_mut(name).expect("registered built-in");
        // Replacing even a built-in JSON validation path requires a new live
        // opt-in; the earlier paired semantic callback is no longer authority.
        spec.runtime_live = false;
        spec.identity = std::sync::Arc::new(());
        spec.original_typed_semantics = false;
        spec.live = None;
        assert!(
            spec.typed.is_some(),
            "borrowed path retains a typed registration"
        );
        spec.validate = std::sync::Arc::new(validate);
    }
    /// Also reuse the last identical value decoded for this component across
    /// entities during one immutable scene validation. This is an explicit
    /// promise that `T` deserializes deterministically from JSON alone and that
    /// consumers treat its decoded value as immutable (including interior state).
    /// Semantic validators still execute for every entity in their original order.
    /// Numeric representation and signed-zero bits must match; nothing is retained
    /// across validation calls. Raw and differently typed registrations cannot opt in.
    pub fn share_identical_component_decode<T: 'static>(
        &mut self,
        name: &str,
    ) -> Result<(), String> {
        self.cache_component_decode::<T>(name)?;
        self.components
            .get_mut(name)
            .unwrap()
            .share_identical_decode = true;
        self.has_shared_decode = true;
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
            RegisteredSceneValidator {
                identity: std::sync::Arc::new(()),
                callback: SceneValidatorCallback::Raw(std::sync::Arc::new(validate)),
                runtime_reads: None,
            },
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
            RegisteredSceneValidator {
                identity: std::sync::Arc::new(()),
                callback: SceneValidatorCallback::Context(std::sync::Arc::new(validate)),
                runtime_reads: None,
            },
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
        if let Err(errors) = self.validate_component_asset_references(name, value) {
            diagnostics.extend(errors);
        }
        diagnostics
    }
    /// Validate a live `&dyn Any` value at `path` using an enabled runtime live validator.
    #[doc(hidden)]
    pub fn validate_live_component_at(
        &self,
        name: &str,
        value: &dyn std::any::Any,
        path: &str,
    ) -> Option<Vec<Diagnostic>> {
        self.live_component_validator(name)?
            .validate_at(value, path)
    }

    /// Resolve once for a validation pass. The borrow pins the exact registration.
    #[doc(hidden)]
    pub fn live_component_validator(&self, name: &str) -> Option<&LiveComponentValidation> {
        let spec = self.components.get(name)?;
        spec.live.as_ref().filter(|_| spec.runtime_live)
    }
    /// Whether `name` has an active live asset-reference validator that can run without
    /// JSON materialization.
    #[doc(hidden)]
    pub fn component_has_live_asset_refs(&self, name: &str) -> bool {
        self.components.get(name).is_some_and(|spec| {
            spec.runtime_live
                && spec
                    .live
                    .as_ref()
                    .is_some_and(|live| live.live_asset_refs.is_some())
        })
    }
    /// Required sibling component names pre-extracted from the component descriptor.
    #[doc(hidden)]
    pub fn component_requires(&self, name: &str) -> &[String] {
        self.components
            .get(name)
            .map_or(&[], |spec| spec.requires.as_slice())
    }
    /// Whether `name` can validate a live `&T` directly without a JSON DOM roundtrip.
    #[doc(hidden)]
    pub fn can_validate_typed_component<T: 'static>(&self, name: &str) -> bool {
        self.components.get(name).is_some_and(|spec| {
            spec.original_typed_semantics
                && spec.live.as_ref().is_some_and(|live| {
                    live.type_id == std::any::TypeId::of::<T>()
                        && (spec.asset_references.as_ref().is_none_or(Vec::is_empty)
                            || live.live_asset_refs.is_some())
                })
        })
    }
    /// Validate a live `&T` directly when `can_validate_typed_component::<T>(name)` holds.
    /// Returns `None` if fallback to JSON validation is required.
    #[doc(hidden)]
    pub fn validate_typed_component<T: 'static>(
        &self,
        name: &str,
        value: &T,
    ) -> Option<Vec<Diagnostic>> {
        let spec = self.components.get(name)?;
        if !spec.original_typed_semantics {
            return None;
        }
        let live = spec.live.as_ref()?;
        if live.type_id != std::any::TypeId::of::<T>() {
            return None;
        }
        let has_asset_refs = spec
            .asset_references
            .as_ref()
            .is_some_and(|refs| !refs.is_empty());
        if has_asset_refs && live.live_asset_refs.is_none() {
            return None;
        }
        let mut diagnostics = (live.validate)(value, "")?;
        if let Some(check_assets) = &live.live_asset_refs {
            let mut visits = 0usize;
            let mut references = 0usize;
            if let Err(err) = check_assets(value, &mut visits, &mut references) {
                diagnostics.push(err);
            }
        }
        Some(diagnostics)
    }
    pub fn catalog(&self) -> Value {
        let components: serde_json::Map<_, _> = self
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
        let mut catalog = json!({
            "format": "engine-component-catalog",
            "version": 3,
            "scene_schema_version": 1,
            "scene_unknown_fields": "reject",
            "component_unknown_fields": "registered serde/validator contract",
            "component_fields_required": "registered serde/validator contract",
            "max_json_bytes": MAX_JSON_BYTES,
            "max_components_per_entity": MAX_COMPONENTS_PER_ENTITY,
            "max_entities": MAX_ENTITIES,
            "asset_reference_limits": asset_reference_limits(),
            "scene_validators": self.scene_validators.keys().collect::<Vec<_>>(),
        });
        catalog["components"] = Value::Object(components);
        catalog
    }
}

#[doc(hidden)]
pub fn validate_transform_fields(
    translation: [f64; 3],
    rotation: [f64; 4],
    scale: [f64; 3],
    path: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let [tx, ty, tz] = translation;
    let [sx, sy, sz] = scale;
    let [rx, ry, rz, rw] = rotation;
    let norm_sq = ((rx * rx + ry * ry) + rz * rz) + rw * rw;
    if (-100_000.0..=100_000.0).contains(&tx)
        && (-100_000.0..=100_000.0).contains(&ty)
        && (-100_000.0..=100_000.0).contains(&tz)
        && (0.001..=1000.0).contains(&sx)
        && (0.001..=1000.0).contains(&sy)
        && (0.001..=1000.0).contains(&sz)
        && (norm_sq - 1.0).abs() <= 0.001
    {
        return;
    }
    for (index, v) in translation.iter().enumerate() {
        check_number(
            *v,
            -100_000.0,
            100_000.0,
            format_args!("{path}/translation/{index}"),
            diagnostics,
        );
    }
    for (index, v) in scale.iter().enumerate() {
        check_number(
            *v,
            0.001,
            1000.0,
            format_args!("{path}/scale/{index}"),
            diagnostics,
        );
    }
    let norm_squared: f64 = rotation.iter().map(|v| v.powi(2)).sum();
    if rotation.iter().any(|v| !v.is_finite()) || (norm_squared - 1.0).abs() > 0.001 {
        diagnostics.push(Diagnostic::new(
            "invalid_rotation",
            format!("{path}/rotation"),
            "Rotation must be a finite, normalized XYZW quaternion (squared norm within 0.001 of 1).",
        ));
    }
}

#[doc(hidden)]
#[allow(clippy::too_many_arguments)]
pub fn validate_sprite_fields(
    texture: &str,
    tint: &[f32; 4],
    layer: i32,
    filter: &str,
    pixel_scale: bool,
    size: &[f32; 2],
    anchor: &[f32; 2],
    uv_rect: &[f32; 4],
) -> Result<(), String> {
    if !is_lowercase_sha256(texture) {
        return Err("Texture must be a lowercase SHA256 content ID".into());
    }
    presentation2d::validate_sprite_tint(tint)?;
    if !(-32768..=32767).contains(&layer) || !matches!(filter, "nearest" | "linear") {
        return Err("Layer must fit signed16-bit; filter must be nearest or linear".into());
    }
    if pixel_scale && filter == "linear" {
        return Err("pixel sprites need nearest filtering".into());
    }
    validate_sprite_geometry(size, anchor, uv_rect)
}

#[doc(hidden)]
pub fn validate_sprite_texture_asset_ref(
    texture: &str,
    visits: &mut usize,
    references: &mut usize,
) -> Result<(), Diagnostic> {
    *visits += 1;
    if *visits > MAX_ASSET_REFERENCE_VISITS {
        return Err(Diagnostic::new(
            "asset_reference_limit",
            "",
            "Asset resolution exceeds 65536 visited values per entity.",
        ));
    }
    *visits += 1;
    if *visits > MAX_ASSET_REFERENCE_VISITS {
        return Err(Diagnostic::new(
            "asset_reference_limit",
            "/texture",
            "Asset resolution exceeds 65536 visited values per entity.",
        ));
    }
    if !is_lowercase_sha256(texture) {
        return Err(Diagnostic::new(
            "invalid_asset_id",
            "/texture",
            "Declared asset reference must be a 64-character lowercase SHA256 content ID.",
        ));
    }
    *references += 1;
    if *references > MAX_RESOLVED_ASSET_REFERENCES {
        return Err(Diagnostic::new(
            "asset_reference_limit",
            "/texture",
            "Asset resolution exceeds 4096 references per entity.",
        ));
    }
    Ok(())
}

#[doc(hidden)]
pub fn validate_shape_color(color: [f64; 3], path: &str, diagnostics: &mut Vec<Diagnostic>) {
    for (index, v) in color.iter().enumerate() {
        check_number(
            *v,
            0.0,
            1.0,
            format_args!("{path}/color/{index}"),
            diagnostics,
        );
    }
}

#[inline]
fn parse_f64_array<const N: usize>(value: &Value) -> Option<[f64; N]> {
    let items = value.as_array()?;
    if items.len() != N {
        return None;
    }
    let mut out = [0.0f64; N];
    for (slot, item) in out.iter_mut().zip(items) {
        *slot = item.as_f64()?;
    }
    Some(out)
}

fn validate_legacy_component(
    kind: &str,
    value: &Value,
    path: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    match kind {
        TRANSFORM => {
            if let Some(obj) = value.as_object()
                && obj.len() == 3
                && let Some(translation) = obj.get("translation").and_then(parse_f64_array::<3>)
                && let Some(rotation) = obj.get("rotation").and_then(parse_f64_array::<4>)
                && let Some(scale) = obj.get("scale").and_then(parse_f64_array::<3>)
            {
                validate_transform_fields(translation, rotation, scale, path, diagnostics);
                return;
            }
            if let Some(component) = parse_component::<Transform>(value, path, diagnostics) {
                validate_transform_fields(
                    component.translation,
                    component.rotation,
                    component.scale,
                    path,
                    diagnostics,
                );
            }
        }
        SHAPE => {
            if let Some(obj) = value.as_object()
                && obj.len() == 2
                && obj.get("kind").and_then(Value::as_str).is_some_and(|k| {
                    matches!(k, "box" | "sphere" | "capsule" | "cylinder" | "ring")
                })
                && let Some(color) = obj.get("color").and_then(parse_f64_array::<3>)
            {
                validate_shape_color(color, path, diagnostics);
                return;
            }
            if let Some(component) = parse_component::<Shape>(value, path, diagnostics) {
                validate_shape_color(component.color, path, diagnostics);
            }
        }
        BODY => {
            if let Some(obj) = value.as_object()
                && obj.len() == 2
                && obj
                    .get("kind")
                    .and_then(Value::as_str)
                    .is_some_and(|k| matches!(k, "static" | "dynamic"))
                && obj.get("solid").and_then(Value::as_bool).is_some()
            {
                return;
            }
            let _ = parse_component::<Body>(value, path, diagnostics);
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
                match Mesh::deserialize(value) {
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
    instances::register(&mut registry);
    render_detail::register(&mut registry);
    render_detail::register_mesh_lod(&mut registry);
    stability::register(&mut registry);
    terrain::register(&mut registry);
    environment::register(&mut registry);
    decals::register(&mut registry);
    render_pipeline::register(&mut registry);
    view_texture::register(&mut registry);
    debug_draw::register(&mut registry);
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
            .chain(std::iter::once(AssetReferenceDeclaration::new(
                AssetKind::Texture,
                [
                    AssetPathSegment::optional_field("toon"),
                    AssetPathSegment::optional_field("palette"),
                ],
            )))
            .collect(),
        )
        .expect("builtin material assets");
    // Declare exact per-validator payload reads and presence triggers for every
    // built-in model scene validator. `engine.presentation@1` stays in the
    // unconditional reads of `engine.environment.ownership@1` because core
    // installs it later and multiple model validators inspect its active flag.
    registry
        .declare_builtin_scene_validator_reads(
            "engine.debug_draw.capacity@1",
            &[],
            &[(&[DEBUG_DRAW], &[DEBUG_DRAW])],
            Some(&[DEBUG_DRAW]),
        )
        .expect("debug draw reads");
    registry
        .declare_builtin_scene_validator_reads(
            "engine.decals.receivers@1",
            &[],
            &[(&[DECAL], &[DECAL])],
            Some(&[DECAL]),
        )
        .expect("decals reads");
    registry
        .declare_builtin_scene_validator_reads(
            "engine.environment.ownership@1",
            &["engine.presentation@1"],
            &[(
                &[ENVIRONMENT_LIGHTING, REFLECTION_PROBE, LIGHTMAP],
                &[ENVIRONMENT_LIGHTING, REFLECTION_PROBE, LIGHTMAP],
            )],
            Some(&[ENVIRONMENT_LIGHTING, REFLECTION_PROBE, LIGHTMAP]),
        )
        .expect("environment reads");
    registry
        .declare_builtin_scene_validator_reads(
            "engine.instances.scene_limits@1",
            &[],
            &[(
                &[instances::INSTANCE_SET, instances::INSTANCE_BURST],
                &[instances::INSTANCE_SET, instances::INSTANCE_BURST],
            )],
            Some(&[instances::INSTANCE_SET, instances::INSTANCE_BURST]),
        )
        .expect("instances reads");
    registry
        .declare_builtin_scene_validator_reads(
            "engine.lighting2d@1",
            &[],
            &[
                (
                    &[LIGHT2D, LIGHT2D_OCCLUDER, LIGHT2D_RECEIVER],
                    &[
                        TRANSFORM,
                        LIGHT2D,
                        LIGHT2D_OCCLUDER,
                        "engine.presentation@1",
                    ],
                ),
                (&[LIGHT2D_ENVIRONMENT], &["engine.presentation@1"]),
            ],
            Some(&[
                LIGHT2D,
                LIGHT2D_OCCLUDER,
                LIGHT2D_RECEIVER,
                LIGHT2D_ENVIRONMENT,
            ]),
        )
        .expect("lighting2d reads");
    registry
        .declare_builtin_scene_validator_reads(
            "engine.light.capacity@1",
            &[],
            &[(
                &["engine.light@1"],
                &["engine.light@1", "engine.presentation@1"],
            )],
            Some(&["engine.light@1"]),
        )
        .expect("light capacity reads");
    registry
        .declare_builtin_scene_validator_reads(
            "engine.presentation2d@1",
            &[],
            &[
                (&["engine.camera2d@1"], &["engine.presentation@1"]),
                (&[LIGHT2D_RECEIVER], &["engine.sprite@1"]),
                (&["engine.tilemap@1"], &["engine.tilemap@1"]),
            ],
            Some(&["engine.camera2d@1", "engine.tilemap@1"]),
        )
        .expect("presentation2d reads");
    registry
        .add_builtin_scene_validator_active_pairs(
            "engine.presentation2d@1",
            &[
                ("engine.sprite@1", SHAPE),
                ("engine.sprite@1", "engine.mesh@1"),
                ("engine.sprite@1", LIGHT2D_RECEIVER),
            ],
        )
        .expect("presentation2d active pairs");
    registry
        .declare_builtin_scene_validator_reads(
            "engine.lod.geometry@1",
            &[],
            &[],
            Some(&["engine.lod@1"]),
        )
        .expect("lod geometry reads");
    registry
        .declare_builtin_scene_validator_reads(
            "engine.mesh_lod.owner@1",
            &[],
            &[(
                &["engine.mesh_lod@1"],
                &["engine.mesh_lod@1", "engine.mesh@1"],
            )],
            Some(&["engine.mesh_lod@1"]),
        )
        .expect("mesh lod reads");
    registry
        .declare_builtin_scene_validator_reads(
            "engine.render_extensions.owners@1",
            &[],
            &[
                (&["engine.render_pipeline@1"], &["engine.presentation@1"]),
                (&["engine.surface@1"], &["engine.particle_emitter@1"]),
            ],
            Some(&["engine.render_pipeline@1", "engine.surface@1"]),
        )
        .expect("render extensions reads");
    registry
        .declare_builtin_scene_validator_reads(
            "engine.dither_fade.mesh_lod@1",
            &[],
            &[],
            Some(&[DITHER_FADE]),
        )
        .expect("dither fade reads");
    registry
        .declare_builtin_scene_validator_reads(
            "engine.terrain.ownership@1",
            &[],
            &[(&[TERRAIN], &[TERRAIN, "engine.material@1"])],
            Some(&[TERRAIN]),
        )
        .expect("terrain reads");
    registry
        .declare_builtin_scene_validator_reads(
            "engine.view_texture.sources@1",
            &[],
            &[(
                &[VIEW_TEXTURE],
                &[
                    VIEW_TEXTURE,
                    "engine.presentation@1",
                    "engine.render_pipeline@1",
                    SHAPE,
                    "engine.material@1",
                ],
            )],
            Some(&[VIEW_TEXTURE]),
        )
        .expect("view texture reads");
    debug_assert!(
        registry
            .scene_validators
            .values()
            .all(|v| v.runtime_reads.is_some()),
        "Every builtin model scene validator must declare runtime reads"
    );
    registry
}

/// Default model operations admit only engine-owned authored types.
/// Games provide their own registry; bundled arena tools use engine_legacy.
pub fn default_registry() -> ComponentRegistry {
    builtin_registry()
}

pub fn schema_catalog() -> Value {
    default_registry().catalog()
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

    #[test]
    fn canonical_json_sorts_nested_keys_and_normalizes_only_safe_integral_numbers() {
        let mut value: Value = serde_json::from_str(
            r#"{"z":[{"second":-0.0,"first":1.0}],"a":[-1.0,0.125,9007199254740991.0,9007199254740992.0]}"#,
        )
        .unwrap();
        canonicalize_value(&mut value);
        assert_eq!(
            serde_json::to_string(&value).unwrap(),
            r#"{"a":[-1,0.125,9007199254740991,9007199254740992.0],"z":[{"first":1,"second":0}]}"#
        );
    }

    #[test]
    fn default_model_registry_has_no_game_contracts() {
        assert!(
            default_registry().catalog()["components"]
                .as_object()
                .unwrap()
                .keys()
                .all(|key| !key.starts_with("game."))
        );
        let source = json!({"schema_version":1,"id":"d0000000-0000-4000-8000-000000000001","label":"Unregistered game","entities":{"d0000000-0000-4000-8000-000000000002":{"label":"Actor","parent":null,"components":{"game.player@1":{}}}}});
        assert!(
            Scene::from_json(&source.to_string())
                .unwrap_err()
                .iter()
                .any(|error| error.code == "unknown_component")
        );
    }

    #[test]
    fn checked_live_component_is_specific_to_one_successful_pass_and_registration() {
        const ID: &str = "d0000000-0000-4000-8000-000000000002";
        const KEY: &str = "test.counter@1";
        let mut registry = ComponentRegistry::new();
        let install = |registry: &mut ComponentRegistry| {
            registry
                .register::<u64>(KEY, json!({}), |value| {
                    if *value == 0 {
                        Err("zero counter".into())
                    } else {
                        Ok(())
                    }
                })
                .unwrap();
            registry
                .enable_runtime_component_validation::<u64>(KEY)
                .unwrap();
        };
        install(&mut registry);
        let original = registry
            .capture_runtime_component_registration(KEY)
            .unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let observations = seen.clone();
        registry
            .register_context_scene_validator("test.checked", move |ctx| {
                let checked = ctx.validated_runtime_component::<u64>(ID, KEY, &original);
                observations.lock().unwrap().push(checked.copied());
                vec![]
            })
            .unwrap();
        registry
            .declare_builtin_scene_validator_reads("test.checked", &[], &[], None)
            .unwrap();
        let mut scene = Scene {
            schema_version: 1,
            id: "d0000000-0000-4000-8000-000000000001".into(),
            label: "Scene".into(),
            entities: BTreeMap::from([(
                ID.into(),
                EntityDef {
                    label: "Counter".into(),
                    parent: None,
                    components: BTreeMap::from([(KEY.into(), Value::Null)]),
                },
            )]),
        };
        let check = |registry: &ComponentRegistry, value: u64| {
            let mut live = RuntimeValidationValues::default();
            live.insert(ID, KEY, &value);
            scene.validate_runtime_projection(registry, &live)
        };
        assert!(check(&registry, 1).is_empty());
        assert!(!check(&registry, 0).is_empty());
        assert!(check(&registry, 2).is_empty());
        registry.remove(KEY);
        install(&mut registry);
        assert!(check(&registry, 3).is_empty());
        scene
            .entities
            .get_mut(ID)
            .unwrap()
            .components
            .insert(KEY.into(), json!(4));
        assert!(scene.validate_with_registry(&registry).is_empty());
        assert_eq!(*seen.lock().unwrap(), [Some(1), None, Some(2), None, None]);
    }

    #[test]
    fn typed_scene_borrows_follow_late_and_replaced_registrations() {
        const READER: &str = "test.reader";
        const VALUE: &str = "test.value@1";
        const OTHER: &str = "test.other@1";
        const RAW: &str = "test.needs_json@1";
        let mut registry = ComponentRegistry::new();
        registry
            .register_context_scene_validator(READER, |_| Vec::new())
            .unwrap();
        assert!(
            registry
                .declare_builtin_scene_validator_borrow::<u64>(READER, VALUE)
                .is_err()
        );
        registry
            .declare_builtin_scene_validator_reads(READER, &[], &[(&[RAW], &[VALUE])], None)
            .unwrap();
        registry
            .declare_builtin_scene_validator_borrow::<u64>(READER, VALUE)
            .unwrap();
        for name in [VALUE, OTHER] {
            registry
                .register::<u64>(name, json!({}), |_| Ok(()))
                .unwrap();
            registry
                .enable_runtime_component_validation::<u64>(name)
                .unwrap();
        }
        let present = BTreeSet::from([VALUE, OTHER]);
        let both = BTreeSet::from([VALUE.to_owned(), OTHER.to_owned()]);
        let only_other = BTreeSet::from([OTHER.to_owned()]);
        assert_eq!(registry.runtime_validation_components(&present), both);
        assert_eq!(
            registry.runtime_validation_components(&BTreeSet::from([VALUE, OTHER, RAW])),
            only_other
        );
        let mut changed = registry.clone();
        changed.remove(VALUE);
        changed
            .register::<u32>(VALUE, json!({}), |_| Ok(()))
            .unwrap();
        changed
            .enable_runtime_component_validation::<u32>(VALUE)
            .unwrap();
        assert_eq!(changed.runtime_validation_components(&present), only_other);
        assert_eq!(registry.runtime_validation_components(&present), both);
    }

    #[test]
    fn runtime_projection_queries_only_eligible_payloads_and_live_blockers() {
        const ALLOWED: &str = "test.allowed@1";
        const READ: &str = "test.read@1";
        const BLOCKER: &str = "test.blocker@1";
        const OTHER: &str = "test.other@1";
        let mut registry = ComponentRegistry::new();
        for name in [ALLOWED, READ, BLOCKER, OTHER] {
            registry
                .register::<u64>(name, json!({}), |_| Ok(()))
                .unwrap();
        }
        for name in [ALLOWED, READ] {
            registry
                .enable_runtime_component_validation::<u64>(name)
                .unwrap();
        }
        let before = registry.capture_scene_validator_registrations();
        registry
            .register_scene_validator("test.reads", |_| Vec::new())
            .unwrap();
        registry
            .declare_runtime_scene_reads_since(
                &before,
                &[READ.to_owned()].into(),
                &[BLOCKER.to_owned()].into(),
            )
            .unwrap();
        for mask in 0..16 {
            let present: BTreeSet<_> = [ALLOWED, READ, BLOCKER, OTHER]
                .into_iter()
                .enumerate()
                .filter_map(|(bit, name)| ((mask & (1 << bit)) != 0).then_some(name))
                .collect();
            let actual = registry.runtime_validation_components_matching(|name| {
                assert!(
                    name == ALLOWED || name == BLOCKER,
                    "Unnecessary membership query: {name}"
                );
                present.contains(name)
            });
            let expected = if present.contains(ALLOWED) && !present.contains(BLOCKER) {
                BTreeSet::from([ALLOWED.to_owned()])
            } else {
                BTreeSet::new()
            };
            assert_eq!(actual, expected);
        }
        registry
            .register_scene_validator("test.opaque", |_| Vec::new())
            .unwrap();
        assert!(
            registry
                .runtime_validation_components_matching(|_| panic!(
                    "An opaque callback requires all payloads"
                ))
                .is_empty()
        );
    }

    #[test]
    fn runtime_projection_builtin_reads_include_later_core_presentation_payload() {
        let mut registry = builtin_registry();
        registry
            .register::<Value>("engine.presentation@1", json!({}), |_| Ok(()))
            .unwrap();
        registry
            .enable_runtime_component_validation::<Value>("engine.presentation@1")
            .unwrap();
        let present = BTreeSet::from(["engine.presentation@1"]);
        assert!(registry.runtime_validation_components(&present).is_empty());
    }

    #[test]
    fn runtime_projection_borrowed_override_cannot_reenable_original_typed_callback() {
        let mut registry = ComponentRegistry::new();
        registry
            .register::<u64>("test.number@1", json!({}), |_| Ok(()))
            .unwrap();
        registry
            .enable_runtime_component_validation::<u64>("test.number@1")
            .unwrap();
        registry.set_borrowed_validator("test.number@1", |_, path| {
            vec![Diagnostic::new("override", path, "Original JSON override")]
        });
        assert!(
            registry
                .enable_runtime_component_validation::<u64>("test.number@1")
                .is_err()
        );
        assert_eq!(
            registry.validate_component("test.number@1", &json!(1)),
            vec![Diagnostic::new("override", "", "Original JSON override")]
        );
        assert!(
            registry
                .runtime_validation_components(&BTreeSet::from(["test.number@1"]))
                .is_empty()
        );
    }

    #[test]
    fn hex_lut_helpers_and_streaming_scene_revision_match_oracles() {
        let valid_sha = "0123456789abcdef".repeat(4);
        assert!(is_lowercase_sha256(&valid_sha));
        assert!(!is_lowercase_sha256(&valid_sha.to_uppercase()));
        assert!(!is_lowercase_sha256(&valid_sha[..63]));
        assert!(!is_lowercase_sha256(&format!("{}g", &valid_sha[..63])));
        assert!(is_canonical_uuid("a0000000-0000-4000-8000-000000000001"));
        assert!(!is_canonical_uuid("A0000000-0000-4000-8000-000000000001"));
        assert!(!is_canonical_uuid("a0000000_0000-4000-8000-000000000001"));

        let mut entities = BTreeMap::new();
        for i in 1..=64u32 {
            entities.insert(
                format!("a0000000-0000-4000-8000-{i:012x}"),
                EntityDef {
                    label: format!("Entity {i}"),
                    parent: None,
                    components: BTreeMap::from([(
                        TRANSFORM.into(),
                        json!({"translation": [i as f64, -0.0, 1.5], "rotation": [0.0, 0.0, 0.0, 1.0], "scale": [1.0, 1.0, 1.0]}),
                    )]),
                },
            );
        }
        let scene = Scene {
            schema_version: 1,
            id: "a0000000-0000-4000-8000-000000000000".into(),
            label: "Revision parity".into(),
            entities,
        };
        let mut canonical = serde_json::to_value(&scene).unwrap();
        canonicalize_value(&mut canonical);
        let oracle = format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&canonical).unwrap())
        );
        assert_eq!(scene.revision(), oracle);
    }

    #[test]
    fn parallel_scene_validation_matches_sequential_exact_diagnostics_and_order() {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct CachedTag {
            rank: u32,
        }

        let mut registry = builtin_registry();
        registry
            .register::<CachedTag>("test.cached_tag@1", json!({}), |tag| {
                if tag.rank > 500 {
                    Err("rank exceeds 500".into())
                } else {
                    Ok(())
                }
            })
            .unwrap();
        registry
            .cache_component_decode::<CachedTag>("test.cached_tag@1")
            .unwrap();
        registry
            .register_context_scene_validator("test.cached_tag_scene@1", |ctx| {
                let mut diags = Vec::new();
                for (id, entity) in &ctx.scene().entities {
                    if entity.components.contains_key("test.cached_tag@1")
                        && let Ok(Some(tag)) = ctx.decode::<CachedTag>(id, "test.cached_tag@1")
                        && tag.rank == 499
                    {
                        diags.push(Diagnostic::new(
                            "scene_rank_499",
                            format!("/entities/{id}/components/test.cached_tag@1"),
                            "rank 499 flagged by scene validator",
                        ));
                    }
                }
                diags
            })
            .unwrap();

        let scene_id = "b0000000-0000-4000-8000-000000000000".to_string();
        let mut entities = BTreeMap::new();
        for i in 0..700usize {
            let id = if i == 17 {
                "NOT-A-UUID".into()
            } else if i == 350 {
                scene_id.clone()
            } else {
                format!("b1000000-0000-4000-8000-{i:012}")
            };
            let mut components = BTreeMap::new();
            let scale = if i == 99 || i == 611 { 0.0 } else { 1.0 };
            components.insert(
                TRANSFORM.into(),
                json!({
                    "translation": [i as f64, 0.0, 0.0],
                    "rotation": [0.0, 0.0, 0.0, 1.0],
                    "scale": [scale, 1.0, 1.0]
                }),
            );
            if i == 250 {
                components.insert("unknown.comp@1".into(), json!({}));
            }
            if i % 25 == 0 {
                components.insert(
                    "test.cached_tag@1".into(),
                    json!({"rank": if i == 500 { 499 } else { i as u32 }}),
                );
            }
            let parent = if i == 400 {
                Some("b1000000-0000-4000-8000-999999999999".into())
            } else if i == 520 {
                Some("b1000000-0000-4000-8000-000000000521".into())
            } else if i == 521 {
                Some("b1000000-0000-4000-8000-000000000520".into())
            } else {
                None
            };
            entities.insert(
                id,
                EntityDef {
                    label: if i == 640 {
                        "   ".into()
                    } else {
                        format!("Entity {i}")
                    },
                    parent,
                    components,
                },
            );
        }
        let scene = Scene {
            schema_version: 1,
            id: scene_id,
            label: "Parallel validation parity".into(),
            entities,
        };

        let parallel_diags = scene.validate_with_registry(&registry);
        let sequential_diags = scene.validate_registry_values_sequential(&registry, None);
        assert!(!sequential_diags.is_empty());
        assert_eq!(parallel_diags, sequential_diags);

        // Also verify parallel live-projection validation with `insert_sync`.
        let mut live_registry = ComponentRegistry::new();
        live_registry
            .register::<u64>("test.live_counter@1", json!({}), |v| {
                if *v % 137 == 0 && *v > 0 {
                    Err("counter divisible by 137".into())
                } else {
                    Ok(())
                }
            })
            .unwrap();
        live_registry
            .enable_runtime_component_validation::<u64>("test.live_counter@1")
            .unwrap();
        let values: Vec<u64> = (0..640u64).collect();
        let mut live_entities = BTreeMap::new();
        let mut live = RuntimeValidationValues::with_capacity(values.len());
        let ids: Vec<String> = (0..values.len())
            .map(|i| format!("b2000000-0000-4000-8000-{i:012}"))
            .collect();
        for (id, value) in ids.iter().zip(values.iter()) {
            live_entities.insert(
                id.clone(),
                EntityDef {
                    label: format!("Live {value}"),
                    parent: None,
                    components: BTreeMap::from([("test.live_counter@1".into(), Value::Null)]),
                },
            );
            live.insert_sync(id.as_str(), "test.live_counter@1", value);
        }
        let live_scene = Scene {
            schema_version: 1,
            id: "b2000000-0000-4000-8000-ffffffffffff".into(),
            label: "Parallel live parity".into(),
            entities: live_entities,
        };
        let parallel_live = live_scene.validate_runtime_projection(&live_registry, &live);
        let sequential_live =
            live_scene.validate_registry_values_sequential(&live_registry, Some(&live));
        assert_eq!(sequential_live.len(), 4);
        assert_eq!(parallel_live, sequential_live);
    }
}
