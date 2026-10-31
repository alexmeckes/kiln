//! Read-only material compilation and guarded surface authoring. Exact source
//! bytes determine asset identity; preparing or previewing never publishes them.
use crate::{CliError, authoring::component_change_operations, project::Project, wire_value};
use engine_assets::{MAX_MATERIAL_PROGRAM_BYTES, MAX_PROGRAM_PARAMETERS, MaterialProgram};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const SURFACE: &str = "engine.surface@1";

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MaterialSource {
    Asset {
        asset_id: String,
    },
    /// Keep JSON as a string so duplicate keys and original source locations
    /// survive transport parsing and remain visible to the shared compiler.
    Inline {
        source: String,
    },
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum MaterialRequest {
    Inspect {
        scene: String,
        source: MaterialSource,
    },
    Prepare {
        scene: String,
        entity_id: String,
        source: MaterialSource,
        #[serde(default)]
        parameters: BTreeMap<String, Value>,
        document_revision: String,
        validation_catalog: String,
    },
    Preview {
        scene: String,
        entity_id: String,
        source: MaterialSource,
        #[serde(default)]
        parameters: BTreeMap<String, Value>,
        document_revision: String,
        validation_catalog: String,
    },
}
impl MaterialRequest {
    fn scene(&self) -> &str {
        match self {
            Self::Inspect { scene, .. }
            | Self::Prepare { scene, .. }
            | Self::Preview { scene, .. } => scene,
        }
    }
    fn source(&self) -> &MaterialSource {
        match self {
            Self::Inspect { source, .. }
            | Self::Prepare { source, .. }
            | Self::Preview { source, .. } => source,
        }
    }
}

pub(crate) fn parse_program(bytes: &[u8]) -> Result<MaterialProgram, CliError> {
    MaterialProgram::parse(bytes).map_err(|diagnostics| {
        CliError::new(
            "material_program_invalid",
            "Material program failed bounded source or WGSL validation",
            json!({"diagnostics":diagnostics}),
        )
    })
}
fn validate_parameters(
    program: &MaterialProgram,
    parameters: &BTreeMap<String, Value>,
) -> Result<(), CliError> {
    program
        .validate_parameters(parameters)
        .map_err(|diagnostics| {
            CliError::new(
                "material_parameters_invalid",
                "Surface parameters do not match their material program",
                json!({"diagnostics":diagnostics}),
            )
        })
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct MaterialTextureDependency {
    pub asset_id: String,
    pub kind: &'static str,
    pub mime: &'static str,
    pub bytes: usize,
}

/// Immutable programs may reference textures only. No recursive shader includes,
/// URL dependencies or runtime resource defaults enter this closure.
pub(crate) fn texture_dependencies(
    program: &MaterialProgram,
    read_asset: impl Fn(&str) -> Result<Vec<u8>, CliError>,
) -> Result<Vec<MaterialTextureDependency>, CliError> {
    program
        .texture_dependencies()
        .into_iter()
        .map(|asset_id| {
            let bytes = read_asset(&asset_id).map_err(|mut error| {
                error.details = json!({"dependency":asset_id,"cause":error.details});
                error
            })?;
            let (extension, mime) = crate::project::asset_format(&bytes)?;
            if crate::store::digest(&bytes) != asset_id {
                return Err(CliError::new(
                    "asset_corrupt",
                    "Material texture dependency differs from its immutable content ID",
                    json!({"dependency":asset_id}),
                ));
            }
            if crate::project::asset_kind(extension) != "texture" {
                return Err(CliError::new(
                    "asset_kind_mismatch",
                    "Material program dependencies must be PNG/JPEG textures",
                    json!({"dependency":asset_id,"expected":"texture","actual":crate::project::asset_kind(extension)}),
                ));
            }
            Ok(MaterialTextureDependency {
                asset_id,
                kind: "texture",
                mime,
                bytes: bytes.len(),
            })
        })
        .collect()
}

pub(crate) fn validate_bindings_with(
    scene: &engine_model::Scene,
    read_asset: impl Fn(&str) -> Result<Vec<u8>, CliError>,
) -> Result<(), CliError> {
    // Dormant toon configurations still consume immutable assets and must be
    // admitted before publication, export, or later shading-mode changes.
    for (entity_id, entity) in &scene.entities {
        if let Some(value) = entity
            .components
            .get("engine.material@1")
            .and_then(|v| v.get("toon"))
            .filter(|v| !v.is_null())
        {
            let toon: engine_model::ToonShading =
                serde_json::from_value(value.clone()).map_err(crate::serialization_error)?;
            toon.validate().map_err(|message| {
                CliError::new(
                    "invalid_toon",
                    message,
                    json!({"entity_id":entity_id,"component":"engine.material@1"}),
                )
            })?;
            if let Some(id) = &toon.palette {
                engine_assets::inspect_toon_palette(&read_asset(id)?, toon.thresholds.len())
                    .map_err(|diagnostics| {
                        CliError::new(
                            "invalid_toon_palette",
                            "Toon palette dimensions do not match the material contract",
                            json!({"entity_id":entity_id,"asset_id":id,"diagnostics":diagnostics}),
                        )
                    })?;
            }
        }
    }
    let mut programs = BTreeMap::new();
    for (entity_id, entity) in &scene.entities {
        let mut bindings = Vec::new();
        if let Some(value) = entity.components.get(SURFACE) {
            let surface: engine_model::SurfaceDefinition =
                serde_json::from_value(value.clone()).map_err(crate::serialization_error)?;
            bindings.push((SURFACE, engine_assets::ProgramDomain::Surface, surface));
        }
        if let Some(value) = entity.components.get("engine.render_pipeline@1") {
            let pipeline =
                engine_model::RenderPipeline::parse_value(value.clone()).map_err(|message| {
                    CliError::new(
                        "invalid_render_pipeline",
                        message,
                        json!({"entity_id":entity_id}),
                    )
                })?;
            bindings.extend(pipeline.post.effects.into_iter().map(|effect| {
                (
                    "engine.render_pipeline@1",
                    engine_assets::ProgramDomain::Post,
                    effect,
                )
            }));
        }
        for (component, domain, surface) in bindings {
            if !programs.contains_key(&surface.program) {
                programs.insert(
                    surface.program.clone(),
                    parse_program(&read_asset(&surface.program)?)?,
                );
            }
            let program = &programs[&surface.program];
            if program.domain != domain {
                return Err(CliError::new(
                    "material_domain_mismatch",
                    "Shader domain does not match its binding",
                    json!({"entity_id":entity_id,"component":component,"asset_id":surface.program,"expected":domain,"actual":program.domain}),
                ));
            }
            if component == SURFACE
                && program.vertex.is_some()
                && ["engine.particle_emitter@1", "engine.trail_emitter@1"]
                    .iter()
                    .any(|key| entity.components.contains_key(*key))
            {
                return Err(CliError::new(
                    "material_effect_vertex_unsupported",
                    "CPU particles and trails accept fragment programs only",
                    json!({"entity_id":entity_id,"component":component,"asset_id":surface.program}),
                ));
            }
            validate_parameters(program, &surface.parameters).map_err(|mut error| {
                error.details =
                    json!({"entity_id":entity_id,"component":component,"cause":error.details});
                error
            })?;
        }
    }
    Ok(())
}

/// Export expands explicit immutable material textures and audio segments after
/// ordinary declaration resolution. Binding/reimport addresses the parent asset
/// as a whole; dependencies are not mutable scene fields.
pub(crate) fn dependency_closure(
    roots: BTreeSet<String>,
    read_asset: impl Fn(&str) -> Result<Vec<u8>, CliError>,
) -> Result<BTreeSet<String>, CliError> {
    let mut result = roots.clone();
    for asset_id in roots {
        let bytes = read_asset(&asset_id)?;
        if crate::project::asset_format(&bytes)?.0 == "audio" {
            result.extend(crate::audio_assets::dependencies(&bytes, &read_asset)?);
            if result.len() > crate::asset_references::MAX_SCENE_REFERENCES {
                return Err(CliError::new(
                    "asset_reference_limit",
                    "Audio dependency closure exceeds the bounded asset graph",
                    json!({}),
                ));
            }
        }
        if crate::project::asset_format(&bytes)?.0 == "material" {
            let program = parse_program(&bytes)?;
            for dependency in texture_dependencies(&program, &read_asset)? {
                result.insert(dependency.asset_id);
                if result.len() > crate::asset_references::MAX_SCENE_REFERENCES {
                    return Err(CliError::new(
                        "asset_reference_limit",
                        "Material dependency closure exceeds the bounded asset graph",
                        json!({"maximum":crate::asset_references::MAX_SCENE_REFERENCES}),
                    ));
                }
            }
        }
    }
    Ok(result)
}

impl Project {
    pub fn material(&self, request: MaterialRequest) -> Result<Value, CliError> {
        if let Some(result) =
            crate::toolchain::dispatch_read_only(self.root(), "material", wire_value(&request)?)
        {
            return result;
        }
        let observed = self.observe_authoring_scene(request.scene())?;
        if let MaterialRequest::Prepare {
            document_revision,
            validation_catalog,
            ..
        }
        | MaterialRequest::Preview {
            document_revision,
            validation_catalog,
            ..
        } = &request
            && let Some(details) =
                observed.guard_conflict(Some(document_revision), Some(validation_catalog))
        {
            return Err(CliError::new(
                "material_conflict",
                "Original material preparation guards changed; inspect and reconsider the edit",
                details,
            ));
        }
        let (bytes, program, dependencies) = {
            // Nested asset_bytes calls must inherit a read-only guard. Acquiring
            // their ordinary authored guard independently could recover a new
            // pending transaction between scene observation and asset loading.
            let _guard = self.observation_guard()?;
            let bytes = match request.source() {
                MaterialSource::Asset { asset_id } => self.asset_bytes(asset_id)?,
                MaterialSource::Inline { source } => source.as_bytes().to_vec(),
            };
            let program = parse_program(&bytes)?;
            let dependencies = texture_dependencies(&program, |id| self.asset_bytes(id))?;
            (bytes, program, dependencies)
        };
        if program.domain == engine_assets::ProgramDomain::Post
            && !matches!(request, MaterialRequest::Inspect { .. })
        {
            return Err(CliError::new(
                "material_domain_mismatch",
                "Post effects use render_pipeline.post.effects; material prepare/preview bind surfaces only",
                json!({"domain":"post"}),
            ));
        }
        let asset_id = crate::store::digest(&bytes);
        let mut result =
            observed.response(request.scene(), "isolated_material_without_game_startup");
        result["limits"] = json!({
            "program_json_bytes": MAX_MATERIAL_PROGRAM_BYTES,
            "wgsl_source_bytes": engine_assets::MAX_MATERIAL_SOURCE_BYTES,
            "parameters": MAX_PROGRAM_PARAMETERS,
            "textures": engine_assets::MAX_PROGRAM_TEXTURES,
            "functions": engine_assets::MAX_PROGRAM_FUNCTIONS,
            "expanded_cost": engine_assets::MAX_PROGRAM_EXPANDED_COST,
            "texture_samples": engine_assets::MAX_PROGRAM_TEXTURE_SAMPLES,
        });
        result["asset_id"] = json!(asset_id);
        result["program"] = wire_value(&program)?;
        result["dependencies"] = json!(dependencies);
        result["compiler"] = json!({"validated":true,"scope":"bounded portable WGSL module; GPU pipeline creation and rendered output require separate device verification"});
        result["asset_import"] = json!({
            "asset_id":asset_id,
            "kind":"material_program",
            "extension":"material",
            "source":std::str::from_utf8(&bytes).expect("Validated program is UTF-8"),
            "bytes":bytes.len(),
            "publication":"Import these exact UTF-8 bytes through assets.import, then apply the returned scene operations with the original guards. Asset import alone never changes a scene."
        });
        let preview = matches!(request, MaterialRequest::Preview { .. });
        match request {
            MaterialRequest::Inspect { .. } => (),
            MaterialRequest::Prepare {
                entity_id,
                parameters,
                ..
            }
            | MaterialRequest::Preview {
                entity_id,
                parameters,
                ..
            } => {
                validate_parameters(&program, &parameters)?;
                let original = observed.model.entities.get(&entity_id).ok_or_else(|| {
                    CliError::new(
                        "material_entity_missing",
                        "Destination entity does not exist",
                        json!({"entity_id":entity_id}),
                    )
                })?;
                let surface = engine_model::SurfaceDefinition {
                    program: asset_id.clone(),
                    parameters,
                };
                let component = wire_value(&surface)?;
                let mut candidate = observed.model.clone();
                candidate
                    .entities
                    .get_mut(&entity_id)
                    .unwrap()
                    .components
                    .insert(SURFACE.into(), component.clone());
                let registry =
                    engine_runtime::application_registry().map_err(crate::runtime_error)?;
                let diagnostics = candidate.validate_with_registry(&registry);
                if !diagnostics.is_empty() {
                    return Err(CliError::new(
                        "material_candidate_invalid",
                        "Selected application does not admit the candidate surface",
                        json!({"diagnostics":diagnostics}),
                    ));
                }
                {
                    let _guard = self.observation_guard()?;
                    self.validate_assets_with(&candidate, |id| {
                        if id == asset_id {
                            Ok(bytes.clone())
                        } else {
                            self.asset_bytes(id)
                        }
                    })?;
                }
                result["entity_id"] = json!(entity_id);
                result["candidate_component"] = json!({SURFACE:component});
                result["operations"] = json!(component_change_operations(
                    &observed.document_id,
                    &entity_id,
                    SURFACE,
                    original.components.get(SURFACE),
                    Some(&component),
                )?);
                if preview {
                    result["preview"] = json!({
                        "format":"engine-material-preview",
                        "version":1,
                        "isolation":"renderer descriptor only; no runtime startup, stepping or live scene mutation",
                        "gpu_verified":false,
                        "program_asset":asset_id,
                        "surface":surface,
                        "program":program,
                        "dependencies":dependencies,
                        "geometry":{"kind":"unit_sphere","position":[0,0,0]},
                        "lighting":{"ambient":0.2,"directional_direction":[-0.5,-1,-0.5]},
                        "camera":{"position":[0,0,3],"target":[0,0,0]}
                    });
                }
            }
        }
        Ok(result)
    }
}

pub fn request_schema() -> Value {
    let scene = json!({"type":"string","description":"Existing project-relative scene; returned document/catalog guards remain the original preparation authority"});
    let source = json!({"oneOf":[
        {"type":"object","additionalProperties":false,"required":["kind","asset_id"],"properties":{"kind":{"const":"asset"},"asset_id":{"type":"string","pattern":"^[a-f0-9]{64}$"}}},
        {"type":"object","additionalProperties":false,"required":["kind","source"],"properties":{"kind":{"const":"inline"},"source":{"type":"string","maxLength":MAX_MATERIAL_PROGRAM_BYTES,"description":"Exact material JSON text; duplicate keys rejected by the shared compiler. The limit is UTF-8 bytes, not Unicode characters."}}}
    ]});
    let parameters = json!({"type":"object","maxProperties":MAX_PROGRAM_PARAMETERS,"additionalProperties":{"oneOf":[{"type":"number"},{"type":"array","minItems":2,"maxItems":4,"items":{"type":"number"}}]},"description":"Named scalar/vector overrides; names and types must match the selected program"});
    let mut variants = vec![
        json!({"type":"object","additionalProperties":false,"required":["action","scene","source"],"properties":{"action":{"const":"inspect"},"scene":scene,"source":source}}),
    ];
    for action in ["prepare", "preview"] {
        variants.push(json!({"type":"object","additionalProperties":false,"required":["action","scene","entity_id","source","document_revision","validation_catalog"],"properties":{
            "action":{"const":action},"scene":scene,"source":source,"entity_id":{"type":"string","format":"uuid"},"parameters":parameters,
            "document_revision":{"type":"string"},"validation_catalog":{"type":"string"}
        }}));
    }
    json!({"oneOf":variants})
}
