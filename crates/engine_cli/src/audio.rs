//! Audio authoring shares one read-only observation contract across transports.
//! Preview commands affect a detached feature runtime, never the source candidate.
use crate::{CliError, project::Project, store::SceneStore, wire_value};
use engine_features::audio_mixer::{AudioMixer, AudioPreviewCommand, preview_audio_mixer};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const AUDIO_MIXER_COMPONENT: &str = "engine.audio_mixer@1";

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum AudioRequest {
    Inspect {
        scene: String,
        #[serde(default)]
        entity: Option<String>,
    },
    Preview {
        scene: String,
        entity: String,
        document_revision: String,
        validation_catalog: String,
        #[serde(default)]
        candidate: Option<Box<AudioMixer>>,
        #[serde(default)]
        commands: Vec<AudioPreviewCommand>,
        ticks: u32,
    },
}
impl AudioRequest {
    fn scene(&self) -> &str {
        match self {
            Self::Inspect { scene, .. } | Self::Preview { scene, .. } => scene,
        }
    }
}
fn audio_error(message: impl ToString) -> CliError {
    CliError::new("audio_invalid", message.to_string(), json!({}))
}

impl Project {
    pub fn audio(&self, request: AudioRequest) -> Result<Value, CliError> {
        // Resolve the compiled application before taking source locks. Read-only
        // dispatch refuses stale builds and pending transaction recovery.
        if let Some(result) =
            crate::toolchain::dispatch_read_only(self.root(), "audio", wire_value(&request)?)
        {
            return result;
        }
        let loaded = {
            let _guard = self.observation_guard()?;
            SceneStore::open_for_observation(&self.scene_path(request.scene())?)?.read_scene()?
        };
        let mut result = json!({
            "path":request.scene(),"scope":"isolated_audio_without_game_startup","read_only":true,
            "document_id":loaded.document_id,"document_revision":loaded.document_revision,
            "scene_revision":loaded.model.revision(),"validation_catalog":crate::store::catalog_revision(),
            "limits":{"preview_ticks":600,"preview_commands":128,"voices":64}
        });
        match request {
            AudioRequest::Inspect { entity, .. } => {
                let ids = match entity {
                    Some(id) => vec![id],
                    None => loaded
                        .model
                        .entities
                        .iter()
                        .filter(|(_, entity)| entity.components.contains_key(AUDIO_MIXER_COMPONENT))
                        .map(|(id, _)| id.clone())
                        .collect(),
                };
                let mixers = ids
                    .into_iter()
                    .map(|id| {
                        let source = loaded
                            .model
                            .entities
                            .get(&id)
                            .ok_or_else(|| audio_error("Unknown audio mixer entity"))?;
                        // An empty selected anchor can author its first mixer.
                        let component = source
                            .components
                            .get(AUDIO_MIXER_COMPONENT)
                            .map(|value| {
                                serde_json::from_value::<AudioMixer>(value.clone())
                                    .map_err(crate::serialization_error)
                            })
                            .transpose()?;
                        Ok(json!({"id":id,"label":source.label,"component":component}))
                    })
                    .collect::<Result<Vec<_>, CliError>>()?;
                result["mixers"] = json!(mixers);
            }
            AudioRequest::Preview {
                entity,
                document_revision,
                validation_catalog,
                candidate,
                commands,
                ticks,
                ..
            } => {
                if document_revision != loaded.document_revision
                    || validation_catalog != crate::store::catalog_revision()
                {
                    return Err(CliError::new(
                        "audio_conflict",
                        "Preview guards no longer match the observed scene/application; inspect and reconsider the edit",
                        json!({"expected_document_revision":document_revision,"actual_document_revision":loaded.document_revision,
                            "expected_validation_catalog":validation_catalog,"actual_validation_catalog":crate::store::catalog_revision()}),
                    ));
                }
                if ticks > 600 || commands.len() > 128 {
                    return Err(audio_error(
                        "Audio previews allow at most 600 ticks and 128 commands",
                    ));
                }
                let original = loaded
                    .model
                    .entities
                    .get(&entity)
                    .ok_or_else(|| audio_error("Unknown audio mixer entity"))?;
                let old = original.components.get(AUDIO_MIXER_COMPONENT);
                let source = match candidate {
                    Some(source) => *source,
                    None => serde_json::from_value(old.cloned().ok_or_else(|| {
                        audio_error("Provide a candidate to create an audio mixer")
                    })?)
                    .map_err(crate::serialization_error)?,
                };
                let component = wire_value(&source)?;
                let mut scene = loaded.model.clone();
                scene
                    .entities
                    .get_mut(&entity)
                    .unwrap()
                    .components
                    .insert(AUDIO_MIXER_COMPONENT.into(), component.clone());
                let registry =
                    engine_runtime::application_registry().map_err(crate::runtime_error)?;
                let diagnostics = scene.validate_with_registry(&registry);
                if !diagnostics.is_empty() {
                    return Err(CliError::new(
                        "audio_unsupported",
                        "Selected application does not admit the complete candidate scene",
                        json!({"diagnostics":diagnostics}),
                    ));
                }
                validate_candidate_bytes(&scene)?;
                {
                    let _guard = self.observation_guard()?;
                    self.validate_assets(&scene)?;
                }
                // No application startup callbacks run here, and no source lock
                // remains held while the detached feature runtime is stepped.
                let preview =
                    preview_audio_mixer(&source, &commands, ticks).map_err(audio_error)?;
                let changed = old
                    .map(|old| engine_core::canonical_hash(old).map_err(crate::runtime_error))
                    .transpose()?
                    != Some(engine_core::canonical_hash(&component).map_err(crate::runtime_error)?);
                let mut operations = Vec::new();
                if changed {
                    if let Some(old) = old {
                        operations.push(
                            json!({"op":"component.remove","document_id":loaded.document_id,
                            "entity_id":entity,"component":AUDIO_MIXER_COMPONENT,"expected":old}),
                        );
                    }
                    operations.push(
                        json!({"op":"component.add","document_id":loaded.document_id,
                        "entity_id":entity,"component":AUDIO_MIXER_COMPONENT,"value":component}),
                    );
                }
                result["entity"] = json!(entity);
                result["candidate_component"] = json!({AUDIO_MIXER_COMPONENT:component});
                result["operations"] = json!(operations);
                result["ticks"] = json!(ticks);
                result["preview"] = wire_value(&preview)?;
                result["audition_listener"] =
                    json!({"position":[0,0,0],"forward":[0,0,-1],"up":[0,1,0]});
                result["audition_voices"] = json!(preview.mix.voices.iter().map(|voice| {
                    let attenuation = match (&voice.spatial, voice.position) {
                        (Some(spatial), Some(position)) => engine_features::audio_spatial_gain(spatial, position, [0.;3]),
                        _ => 1.,
                    };
                    json!({"voice":voice.id,"position":voice.position,"distance_gain":attenuation,"final_gain":voice.gain*attenuation})
                }).collect::<Vec<_>>());
            }
        }
        Ok(result)
    }
}

fn validate_candidate_bytes(scene: &engine_model::Scene) -> Result<(), CliError> {
    let bytes = serde_json::to_vec_pretty(scene).map_err(crate::serialization_error)?;
    if bytes.len() > engine_model::MAX_JSON_BYTES {
        return Err(CliError::new(
            "audio_scene_capacity",
            "Candidate exceeds the persisted scene byte limit",
            json!({"actual_bytes":bytes.len(),"maximum_bytes":engine_model::MAX_JSON_BYTES}),
        ));
    }
    Ok(())
}

pub fn request_schema() -> Value {
    let scene = json!({"type":"string","description":"Existing project-relative scene"});
    let entity = json!({"type":"string","format":"uuid","description":"Existing mixer or unowned anchor entity"});
    json!({"oneOf":[
        {"type":"object","additionalProperties":false,"required":["action","scene"],"properties":{
            "action":{"const":"inspect"},"scene":scene,"entity":entity}},
        {"type":"object","additionalProperties":false,"required":["action","scene","entity","document_revision","validation_catalog","ticks"],"properties":{
            "action":{"const":"preview"},"scene":scene,"entity":entity,
            "document_revision":{"type":"string","description":"Original source observation"},
            "validation_catalog":{"type":"string","description":"Original application catalog"},
            "ticks":{"type":"integer","minimum":0,"maximum":600},
            "candidate":{"type":"object","description":"Complete engine.audio_mixer@1 replacement; preview commands never modify it"},
            "commands":{"type":"array","maxItems":128,"items":command_schema(),"description":"Ordered fixed-tick commands; at zero runs after initialization, at N after N feature ticks. Commands do not change the persistent candidate."}}}
    ]})
}

fn command_schema() -> Value {
    let tick = json!({"type":"integer","minimum":0,"maximum":600});
    let duration = json!({"type":"integer","minimum":0,"maximum":216000});
    let name = json!({"type":"string","minLength":1,"maxLength":96});
    let gain = json!({"type":"number","minimum":0,"maximum":4});
    let boolean = json!({"type":"boolean"});
    json!({"oneOf":[
        {"type":"object","additionalProperties":false,"required":["action","at","cue"],"properties":{
            "action":{"const":"play"},"at":tick,"cue":name,"options":{"type":"object","additionalProperties":false,"properties":{
                "gain":gain,"position":{"type":["array","null"],"minItems":3,"maxItems":3,"items":{"type":"number"},"description":"Required world position for spatial cues"}}}}},
        {"type":"object","additionalProperties":false,"required":["action","at","bus","gain","fade_ticks"],"properties":{
            "action":{"const":"bus"},"at":tick,"bus":name,"gain":gain,"fade_ticks":duration}},
        {"type":"object","additionalProperties":false,"required":["action","at","bus","mute","solo"],"properties":{
            "action":{"const":"bus_flags"},"at":tick,"bus":name,"mute":boolean,"solo":boolean}},
        {"type":"object","additionalProperties":false,"required":["action","at","state","quantize_ticks","fade_ticks"],"properties":{
            "action":{"const":"music"},"at":tick,"state":name,"quantize_ticks":duration,"fade_ticks":duration}},
        {"type":"object","additionalProperties":false,"required":["action","at","paused"],"properties":{
            "action":{"const":"pause"},"at":tick,"paused":boolean}},
        {"type":"object","additionalProperties":false,"required":["action","at","voice"],"properties":{
            "action":{"const":"stop"},"at":tick,"voice":{"type":"integer","minimum":1,"maximum":engine_core::MAX_TICK}}}
    ]})
}

#[cfg(test)]
mod tests {
    #[test]
    fn persisted_pretty_encoding_sets_the_scene_limit() {
        let mut scene = engine_model::sample_scene();
        scene.entities.clear();
        scene.entities.insert(
            "bd000000-0000-4000-8000-000000000001".into(),
            engine_model::EntityDef {
                label: "Large unrelated authored data".into(),
                parent: None,
                components: std::collections::BTreeMap::from([(
                    "game.large@1".into(),
                    serde_json::json!({"rows":vec![vec![0;20];60000]}),
                )]),
            },
        );
        assert!(serde_json::to_vec(&scene).unwrap().len() < engine_model::MAX_JSON_BYTES);
        assert_eq!(
            super::validate_candidate_bytes(&scene).unwrap_err().code,
            "audio_scene_capacity"
        );
    }
}
