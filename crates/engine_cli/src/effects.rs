//! Read-only effect authoring shared by CLI, HTTP and MCP. A preview strips game
//! components and systems for a single-emitter preview; complete-scene previews
//! instead reject gameplay declarations. Original document/catalog guards remain valid only
//! for that observation, never silently refreshed when persisting a candidate.
use crate::{CliError, project::Project, wire_value};
use engine_features::{PARTICLE_EMITTER, ParticleEmitter};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum EffectsRequest {
    PreviewScene {
        scene: String,
        ticks: u32,
        #[serde(default)]
        seed: Option<u32>,
        document_revision: String,
        validation_catalog: String,
    },
    Inspect {
        scene: String,
        #[serde(default)]
        emitter: Option<String>,
    },
    Preview {
        scene: String,
        emitter: String,
        ticks: u32,
        #[serde(default)]
        seed: Option<u32>,
        #[serde(default)]
        burst: Option<u32>,
        /// A complete replacement component, not a patch. Preview overrides
        /// (seed, burst, autoplay) never leak into the persistable candidate.
        #[serde(default)]
        candidate: Option<Box<ParticleEmitter>>,
        #[serde(default)]
        document_revision: Option<String>,
        #[serde(default)]
        validation_catalog: Option<String>,
    },
}
impl EffectsRequest {
    fn scene(&self) -> &str {
        match self {
            Self::Inspect { scene, .. }
            | Self::Preview { scene, .. }
            | Self::PreviewScene { scene, .. } => scene,
        }
    }
}
fn effect_error(message: impl ToString) -> CliError {
    CliError::new("effects_invalid", message.to_string(), json!({}))
}
fn observed_emitter(scene: &engine_model::Scene, id: &str) -> Result<ParticleEmitter, CliError> {
    let value = scene
        .entities
        .get(id)
        .and_then(|entity| entity.components.get(PARTICLE_EMITTER))
        .ok_or_else(|| {
            CliError::new(
                "effects_emitter_missing",
                "Selected entity has no authored particle emitter",
                json!({"entity":id}),
            )
        })?;
    let emitter: ParticleEmitter =
        serde_json::from_value(value.clone()).map_err(crate::serialization_error)?;
    engine_features::validate_particle_emitter(&emitter).map_err(effect_error)?;
    Ok(emitter)
}
impl Project {
    pub fn effects(&self, request: EffectsRequest) -> Result<Value, CliError> {
        // Dispatch before taking the project guard. Read-only dispatch never
        // repairs or builds a stale application on the observer's behalf.
        if let Some(result) =
            crate::toolchain::dispatch_read_only(self.root(), "effects", wire_value(&request)?)
        {
            return result;
        }
        let loaded = self.observe_authoring_scene(request.scene())?;
        let mut result = loaded.response(
            request.scene(),
            "isolated_particle_effect_without_game_startup",
        );
        result["limits"] = json!({
            "emitters": engine_features::MAX_PARTICLE_EMITTERS,
            "capacity_per_emitter": engine_features::MAX_PARTICLES_PER_EMITTER,
            "world_capacity": engine_features::MAX_WORLD_PARTICLES,
            "preview_ticks": 600,
            "timed_bursts": engine_features::MAX_PARTICLE_TIMED_BURSTS,
            "burst_period_ticks": engine_features::MAX_PARTICLE_BURST_PERIOD,
            "scheduled_particles_per_period": engine_features::MAX_WORLD_PARTICLES,
        });
        match request {
            EffectsRequest::PreviewScene {
                ticks,
                seed,
                document_revision,
                validation_catalog,
                ..
            } => {
                if let Some(details) =
                    loaded.guard_conflict(Some(&document_revision), Some(&validation_catalog))
                {
                    return Err(CliError::new(
                        "effects_conflict",
                        "Combined preview requires the original scene/catalog observation",
                        details,
                    ));
                }
                let registry =
                    engine_runtime::application_registry().map_err(crate::runtime_error)?;
                let diagnostics = loaded.model.validate_with_registry(&registry);
                if !diagnostics.is_empty() {
                    return Err(CliError::new(
                        "effects_unsupported",
                        "Selected application rejects the complete effect scene",
                        json!({"diagnostics":diagnostics}),
                    ));
                }
                {
                    let _guard = self.observation_guard()?;
                    self.validate_assets(&loaded.model)?;
                }
                let simulation = engine_runtime::effects_preview(
                    loaded.model.clone(),
                    ticks,
                    u64::from(seed.unwrap_or(1)),
                )
                .map_err(effect_error)?;
                result["scope"] =
                    json!("complete_engine_only_effect_scene_without_application_callbacks");
                // Serialize typed f32 fields through their actual wire format,
                // as Wasm does. json! alone widens them to f64 before encoding
                // (for example -0.65 becomes -0.6499999761581421), breaking
                // complete native/Wasm preview comparisons without a state change.
                result["preview"] = json!({
                    "scene":wire_value(&loaded.model)?,
                    "seed":seed.unwrap_or(1),
                    "ticks":ticks,
                    "checkpoint":wire_value(&simulation.engine().checkpoint().map_err(effect_error)?)?,
                    "snapshot":wire_value(&simulation.engine().snapshot().map_err(effect_error)?)?,
                    "particles":wire_value(&engine_features::extract_particles(simulation.engine().world()).map_err(effect_error)?)?,
                    "trails":wire_value(&engine_features::extract_trails(simulation.engine().world()).map_err(effect_error)?)?,
                    "browser_constructor":"WasmSimulation.effects_preview",
                    "gpu_verified":false
                });
            }
            EffectsRequest::Inspect { emitter, .. } => {
                let ids: Vec<_> = match emitter {
                    Some(id) => vec![id],
                    None => loaded
                        .model
                        .entities
                        .iter()
                        .filter(|(_, e)| e.components.contains_key(PARTICLE_EMITTER))
                        .map(|(id, _)| id.clone())
                        .collect(),
                };
                if ids.len() > engine_features::MAX_PARTICLE_EMITTERS {
                    return Err(effect_error(
                        "At most 64 particle emitters may be inspected",
                    ));
                }
                let emitters = ids.into_iter().map(|id| {
                    let source = observed_emitter(&loaded.model, &id)?;
                    Ok(json!({"id":id,"label":loaded.model.entities[&id].label,"source_hash":engine_features::particle_source_hash(&source).map_err(effect_error)?,"component":source}))
                }).collect::<Result<Vec<_>,CliError>>()?;
                result["emitters"] = json!(emitters);
            }
            EffectsRequest::Preview {
                emitter,
                ticks,
                seed,
                burst,
                candidate,
                document_revision,
                validation_catalog,
                ..
            } => {
                if candidate.is_some()
                    && (document_revision.is_none() || validation_catalog.is_none())
                {
                    return Err(CliError::new(
                        "effects_guards_required",
                        "Candidate preview requires its original document_revision and validation_catalog",
                        json!({}),
                    ));
                }
                if let Some(details) = loaded
                    .guard_conflict(document_revision.as_deref(), validation_catalog.as_deref())
                {
                    return Err(CliError::new(
                        "effects_conflict",
                        "Candidate preview guards no longer match the observed scene/application; inspect and reconsider the edit",
                        details,
                    ));
                }
                let original = observed_emitter(&loaded.model, &emitter)?;
                let candidate = candidate.map(|value| *value).unwrap_or(original);
                let component = wire_value(&candidate)?;
                let registry =
                    engine_runtime::application_registry().map_err(crate::runtime_error)?;
                let diagnostics = registry.validate_component(PARTICLE_EMITTER, &component);
                if !diagnostics.is_empty() {
                    return Err(CliError::new(
                        "effects_unsupported",
                        "Selected application does not admit the candidate emitter",
                        json!({"diagnostics":diagnostics}),
                    ));
                }
                let mut source = loaded.model;
                source
                    .entities
                    .get_mut(&emitter)
                    .unwrap()
                    .components
                    .insert(PARTICLE_EMITTER.into(), component.clone());
                // An isolated preview strips game components only after selected
                // application policy has admitted the complete authored candidate.
                let diagnostics = source.validate_with_registry(&registry);
                if !diagnostics.is_empty() {
                    return Err(CliError::new(
                        "effects_unsupported",
                        "Selected application does not admit the complete candidate effect scene",
                        json!({"diagnostics": diagnostics}),
                    ));
                }
                // All source locks are released before any runtime callbacks.
                let preview =
                    engine_features::preview_particles(&source, &emitter, seed, ticks, burst)
                        .map_err(effect_error)?;
                {
                    let _guard = self.observation_guard()?;
                    self.validate_assets(&preview.scene)?;
                }
                result["entity"] = json!(emitter);
                result["candidate_component"] = json!({PARTICLE_EMITTER:component});
                result["preview"] = wire_value(&preview)?;
            }
        }
        Ok(result)
    }
}

pub fn request_schema() -> Value {
    let scene = json!({"type":"string","description":"Existing project-relative scene. Persist with the returned original document_revision and validation_catalog."});
    let emitter = json!({"type":"string","format":"uuid","description":"Entity containing engine.particle_emitter@1"});
    json!({"oneOf":[
        {"type":"object","additionalProperties":false,"required":["action","scene","ticks","document_revision","validation_catalog"],"properties":{"action":{"const":"preview_scene"},"scene":scene,"ticks":{"type":"integer","minimum":0,"maximum":600},"seed":{"type":"integer","minimum":0,"maximum":u32::MAX},"document_revision":{"type":"string"},"validation_catalog":{"type":"string"}}},
        {"type":"object","additionalProperties":false,"required":["action","scene"],"properties":{"action":{"const":"inspect"},"scene":scene,"emitter":emitter}},
        {"type":"object","additionalProperties":false,"required":["action","scene","emitter","ticks"],"dependentRequired":{"candidate":["document_revision","validation_catalog"]},"properties":{
            "action":{"const":"preview"},"scene":scene,"emitter":emitter,"ticks":{"type":"integer","minimum":0,"maximum":600},
            "seed":{"type":"integer","minimum":0,"maximum":u32::MAX,"description":"Preview-only emitter seed override; gameplay random state is never used"},
            "burst":{"type":"integer","minimum":0,"maximum":engine_features::MAX_WORLD_PARTICLES,"description":"Preview-only startup burst override; zero suppresses startup births while authored timed_bursts still run"},
            "document_revision":{"type":"string","description":"Original source observation; required with candidate"},
            "validation_catalog":{"type":"string","description":"Original application catalog; required with candidate"},
            "candidate":{"type":"object","description":"Complete candidate engine.particle_emitter@1 component using its registered schema, including tagged box/disk/sphere shape, box/cone velocity_shape and bounded timed_bursts with optional burst_period_ticks. Omitted fields use component defaults. Shaped distributions reject nondefault inactive box ranges. Requires both original observation guards. Returned separately from preview-only overrides."}
        }}
    ]})
}
