//! Isolated sprite authoring. Preview controls never become source edits, and
//! every candidate retains the document/catalog pair observed by its caller.
#[path = "sprite_atlas.rs"]
mod atlas;
#[path = "sprite_rig.rs"]
mod rig;
use crate::{CliError, project::Project, wire_value};
pub use atlas::{AtlasPreparation, AtlasSource};
use engine_features::{SPRITE_ANIMATION, SpriteAnimation};
pub use rig::SpriteRigRequest;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum SpritesRequest {
    AutoRig {
        scene: String,
        request: Box<SpriteRigRequest>,
    },
    Pack {
        scene: String,
        request: Box<AtlasPreparation>,
    },
    PrepareSkin {
        scene: String,
        entity: String,
        bones: Vec<String>,
        vertices: Vec<engine_core::SpriteVertex2d>,
        triangles: Vec<[u16; 3]>,
        document_revision: String,
        validation_catalog: String,
    },
    Inspect {
        scene: String,
        #[serde(default)]
        entity: Option<String>,
    },
    /// Prepare a static sprite using top-left [x, y, width, height] pixels.
    /// Dimensions come from the verified imported texture, never caller guesses.
    Prepare {
        scene: String,
        entity: String,
        texture: String,
        pixel_rect: [u32; 4],
        #[serde(default)]
        size: Option<[f32; 2]>,
        #[serde(default)]
        anchor: Option<[f32; 2]>,
        /// Size the quad to its frame pixels at the pixel world size. `size` is kept
        /// as authored: the renderer derives the world size.
        #[serde(default)]
        pixel_scale: Option<bool>,
        document_revision: String,
        validation_catalog: String,
    },
    Preview {
        scene: String,
        entity: String,
        ticks: u32,
        #[serde(default)]
        clip: Option<String>,
        #[serde(default)]
        candidate: Option<Box<SpriteAnimation>>,
        document_revision: String,
        validation_catalog: String,
    },
}
impl SpritesRequest {
    fn scene(&self) -> &str {
        match self {
            Self::AutoRig { scene, .. }
            | Self::Pack { scene, .. }
            | Self::PrepareSkin { scene, .. }
            | Self::Inspect { scene, .. }
            | Self::Preview { scene, .. }
            | Self::Prepare { scene, .. } => scene,
        }
    }
}
fn sprite_error(message: impl ToString) -> CliError {
    CliError::new("sprites_invalid", message.to_string(), json!({}))
}
impl Project {
    fn validate_sprite_candidate(&self, candidate: &engine_model::Scene) -> Result<(), CliError> {
        let registry = engine_runtime::application_registry().map_err(crate::runtime_error)?;
        let diagnostics = candidate.validate_with_registry(&registry);
        if !diagnostics.is_empty() {
            return Err(CliError::new(
                "sprites_unsupported",
                "Selected application rejects the complete candidate scene",
                json!({"diagnostics":diagnostics}),
            ));
        }
        if serde_json::to_vec_pretty(candidate)
            .map_err(crate::serialization_error)?
            .len()
            > engine_model::MAX_JSON_BYTES
        {
            return Err(sprite_error(
                "Candidate scene exceeds the 8 MiB scene limit",
            ));
        }
        {
            let _guard = self.observation_guard()?;
            self.validate_assets(candidate)?;
        }
        Ok(())
    }
    pub fn sprites(&self, request: SpritesRequest) -> Result<Value, CliError> {
        if let Some(result) =
            crate::toolchain::dispatch_read_only(self.root(), "sprites", wire_value(&request)?)
        {
            return result;
        }
        let loaded = self.observe_authoring_scene(request.scene())?;
        let mut result = loaded.response(request.scene(), "isolated_sprite_without_game_startup");
        result["limits"] = json!({
            "preview_ticks": 600,
            "frames": 256,
            "clips": 64,
            "steps": 1024,
            "skin_bones":32,"skin_vertices":512,"skin_triangles":1024,
        });
        match request {
            SpritesRequest::AutoRig { request, .. } => {
                rig::prepare(self, &loaded, *request, &mut result)?
            }
            SpritesRequest::Pack { request, .. } => {
                atlas::prepare(self, &loaded, *request, &mut result)?
            }
            SpritesRequest::PrepareSkin {
                entity,
                bones,
                vertices,
                triangles,
                document_revision,
                validation_catalog,
                ..
            } => {
                if let Some(details) =
                    loaded.guard_conflict(Some(&document_revision), Some(&validation_catalog))
                {
                    return Err(CliError::new(
                        "sprites_conflict",
                        "Reconsider the skin binding against the changed source/application",
                        details,
                    ));
                }
                let skin = engine_core::prepare_sprite_skin2d(
                    &loaded.model,
                    &entity,
                    bones,
                    vertices,
                    triangles,
                )
                .map_err(sprite_error)?;
                let component = wire_value(&skin)?;
                let original = loaded.model.entities[&entity]
                    .components
                    .get(engine_core::SPRITE_SKIN2D);
                let mut candidate = loaded.model.clone();
                candidate
                    .entities
                    .get_mut(&entity)
                    .unwrap()
                    .components
                    .insert(engine_core::SPRITE_SKIN2D.into(), component.clone());
                self.validate_sprite_candidate(&candidate)?;
                result["candidate_component"] = json!({engine_core::SPRITE_SKIN2D:component});
                result["operations"] = json!(crate::authoring::component_change_operations(
                    &loaded.document_id,
                    &entity,
                    engine_core::SPRITE_SKIN2D,
                    original,
                    Some(&component)
                )?);
                result["binding_basis"] = json!(
                    "Observed authored rest transforms, not live animation; explicit rebind required after rest edits"
                );
            }

            SpritesRequest::Prepare {
                entity,
                texture,
                pixel_rect,
                size,
                anchor,
                pixel_scale,
                document_revision,
                validation_catalog,
                ..
            } => {
                if let Some(details) =
                    loaded.guard_conflict(Some(&document_revision), Some(&validation_catalog))
                {
                    return Err(CliError::new(
                        "sprites_conflict",
                        "Inspect and reconsider the edit against the changed source/application",
                        details,
                    ));
                }
                let source = loaded
                    .model
                    .entities
                    .get(&entity)
                    .ok_or_else(|| sprite_error("Unknown sprite entity"))?;
                if source.components.contains_key(SPRITE_ANIMATION) {
                    return Err(sprite_error(
                        "Static sprite preparation cannot override animation-owned frames; use animation preview for animated sprites",
                    ));
                }
                let original = source.components.get("engine.sprite@1");
                let mut sprite = original
                    .map(|value| serde_json::from_value::<engine_core::Sprite>(value.clone()))
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or_default();
                let dimensions = {
                    let _guard = self.observation_guard()?;
                    engine_assets::inspect_texture(&self.asset_bytes(&texture)?).map_err(
                        |diagnostics| {
                            CliError::new(
                                "sprites_texture_invalid",
                                "Sprite setup requires a valid imported PNG/JPEG",
                                json!({"asset_id":texture,"diagnostics":diagnostics}),
                            )
                        },
                    )?
                };
                let [x, y, width, height] = pixel_rect;
                let right = x.checked_add(width);
                let bottom = y.checked_add(height);
                if width == 0
                    || height == 0
                    || right.is_none_or(|v| v > dimensions.width)
                    || bottom.is_none_or(|v| v > dimensions.height)
                {
                    return Err(CliError::new(
                        "sprites_rect_invalid",
                        "pixel_rect must have positive area inside the texture: [x, y, width, height] from top-left",
                        json!({"pixel_rect":pixel_rect,"texture":dimensions}),
                    ));
                }
                sprite.texture = texture;
                sprite.uv_rect = [
                    x as f32 / dimensions.width as f32,
                    y as f32 / dimensions.height as f32,
                    right.unwrap() as f32 / dimensions.width as f32,
                    bottom.unwrap() as f32 / dimensions.height as f32,
                ];
                if let Some(size) = size {
                    sprite.size = size;
                }
                if let Some(anchor) = anchor {
                    sprite.anchor = anchor;
                }
                if let Some(pixel_scale) = pixel_scale {
                    sprite.pixel_scale = pixel_scale;
                }
                let component = wire_value(&sprite)?;
                let mut candidate = loaded.model.clone();
                candidate
                    .entities
                    .get_mut(&entity)
                    .unwrap()
                    .components
                    .insert("engine.sprite@1".into(), component.clone());
                self.validate_sprite_candidate(&candidate)?;
                result["candidate_component"] = json!({"engine.sprite@1":component});
                result["texture"] = wire_value(&dimensions)?;
                result["pixel_rect"] = json!(pixel_rect);
                result["operations"] = json!(crate::authoring::component_change_operations(
                    &loaded.document_id,
                    &entity,
                    "engine.sprite@1",
                    original,
                    Some(&component)
                )?);
            }
            SpritesRequest::Inspect { entity, .. } => {
                let ids = match entity {
                    Some(id) => vec![id],
                    None => loaded
                        .model
                        .entities
                        .iter()
                        .filter(|(_, e)| e.components.contains_key("engine.sprite@1"))
                        .map(|(id, _)| id.clone())
                        .collect(),
                };
                let mut sprites = Vec::new();
                for id in ids {
                    let source = loaded
                        .model
                        .entities
                        .get(&id)
                        .ok_or_else(|| sprite_error("Unknown sprite entity"))?;
                    let sprite = source
                        .components
                        .get("engine.sprite@1")
                        .ok_or_else(|| sprite_error("Selected entity has no sprite"))?;
                    let sprite: engine_core::Sprite = serde_json::from_value(sprite.clone())
                        .map_err(crate::serialization_error)?;
                    sprites.push(json!({"id":id,"label":source.label,"sprite":sprite,
                        "component":source.components.get(SPRITE_ANIMATION),"skin":source.components.get(engine_core::SPRITE_SKIN2D)}));
                }
                result["sprites"] = json!(sprites);
            }
            SpritesRequest::Preview {
                entity,
                ticks,
                clip,
                candidate,
                document_revision,
                validation_catalog,
                ..
            } => {
                if let Some(details) =
                    loaded.guard_conflict(Some(&document_revision), Some(&validation_catalog))
                {
                    return Err(CliError::new(
                        "sprites_conflict",
                        "Preview guards no longer match the observed source/application; inspect and reconsider the edit",
                        details,
                    ));
                }
                if ticks > 600 {
                    return Err(sprite_error("Sprite preview is bounded to 600 ticks"));
                }
                let mut source = loaded.model;
                let components = &mut source
                    .entities
                    .get_mut(&entity)
                    .ok_or_else(|| sprite_error("Unknown sprite entity"))?
                    .components;
                if !components.contains_key("engine.sprite@1") {
                    return Err(sprite_error("Selected entity has no sprite"));
                }
                let component = match candidate {
                    Some(candidate) => wire_value(&candidate)?,
                    None => components.get(SPRITE_ANIMATION).cloned().ok_or_else(|| {
                        sprite_error("Provide a candidate to animate a static sprite")
                    })?,
                };
                let registry =
                    engine_runtime::application_registry().map_err(crate::runtime_error)?;
                let diagnostics = registry.validate_component(SPRITE_ANIMATION, &component);
                if !diagnostics.is_empty() {
                    return Err(CliError::new(
                        "sprites_unsupported",
                        "Selected application does not admit this sprite animation",
                        json!({"diagnostics":diagnostics}),
                    ));
                }
                components.insert(SPRITE_ANIMATION.into(), component.clone());
                let diagnostics = source.validate_with_registry(&registry);
                if !diagnostics.is_empty() {
                    return Err(CliError::new(
                        "sprites_unsupported",
                        "Selected application does not admit the complete candidate scene",
                        json!({"diagnostics":diagnostics}),
                    ));
                }
                if serde_json::to_vec_pretty(&source)
                    .map_err(crate::serialization_error)?
                    .len()
                    > engine_model::MAX_JSON_BYTES
                {
                    return Err(sprite_error(
                        "Candidate scene exceeds the 8 MiB scene limit",
                    ));
                }
                // The runtime helper retains only presentation dependencies and
                // runs reusable sprite playback; no application startup is called.
                let preview = engine_features::preview_sprite_animation(
                    &source,
                    &entity,
                    clip.as_deref(),
                    ticks,
                )
                .map_err(sprite_error)?;
                {
                    let _guard = self.observation_guard()?;
                    self.validate_assets(&preview.scene)?;
                }
                result["entity"] = json!(entity);
                result["candidate_component"] = json!({SPRITE_ANIMATION:component});
                result["preview"] = wire_value(&preview)?;
            }
        }
        Ok(result)
    }
}

pub fn request_schema() -> Value {
    let scene = json!({"type":"string","description":"Existing project-relative scene"});
    let entity = json!({"type":"string","format":"uuid","description":"Existing scene entity; inspect/preview require engine.sprite@1"});
    let mut schema = json!({"oneOf":[
        {"type":"object","additionalProperties":false,"required":["action","scene","request"],"properties":{"action":{"const":"auto_rig"},"scene":scene,"request":{"type":"object","additionalProperties":false,"required":["entity","document_revision","validation_catalog"],"properties":{"entity":entity,"document_revision":{"type":"string"},"validation_catalog":{"type":"string"},"options":{"type":"object","additionalProperties":false,"properties":{"cells":{"type":"array","minItems":2,"maxItems":2,"items":{"type":"integer","minimum":2,"maximum":21}},"joints":{"type":"integer","minimum":2,"maximum":32},"alpha_threshold":{"type":"integer","minimum":1,"maximum":255},"axis":{"type":["array","null"],"minItems":2,"maxItems":2,"items":{"type":"number","minimum":-10000,"maximum":10000}}},"description":"cells:[2..21,2..21] default16; joints2..32 default4; alpha_threshold1..255 default16; optional explicit local axis:[x,y], otherwise unambiguous PCA. Builds a reviewed chain, grid mesh and two-weight binding; no anatomical inference."}}}}},
        {"type":"object","additionalProperties":false,"required":["action","scene","entity","bones","vertices","triangles","document_revision","validation_catalog"],"properties":{
            "action":{"const":"prepare_skin"},"scene":scene,"entity":entity,
            "bones":{"type":"array","minItems":1,"maxItems":32,"items":{"type":"string","format":"uuid"}},
            "vertices":{"type":"array","minItems":3,"maxItems":512,"items":{"type":"object","description":"SpriteVertex2d: position XY meters, uv frame-relative top-left, joints4 indices, weights4 nonnegative sum1"}},
            "triangles":{"type":"array","minItems":1,"maxItems":1024,"items":{"type":"array","minItems":3,"maxItems":3,"items":{"type":"integer","minimum":0,"maximum":511}}},
            "document_revision":{"type":"string"},"validation_catalog":{"type":"string"}}},
        {"type":"object","additionalProperties":false,"required":["action","scene","entity","texture","pixel_rect","document_revision","validation_catalog"],"properties":{
            "action":{"const":"prepare"},"scene":scene,"entity":entity,
            "texture":{"type":"string","description":"asset_id from asset import"},
            "pixel_rect":{"type":"array","minItems":4,"maxItems":4,"items":{"type":"integer","minimum":0,"maximum":4294967295u32},"description":"Top-left x,y,width,height in pixels; validated against decoded imported texture dimensions"},
            "size":{"type":"array","minItems":2,"maxItems":2,"items":{"type":"number","minimum":0.001,"maximum":1000}},
            "anchor":{"type":"array","minItems":2,"maxItems":2,"items":{"type":"number","minimum":0,"maximum":1}},
            "pixel_scale":{"type":"boolean","description":"Pixel mode only: draw the quad at its frame pixels times pixel_world_size; size stays as authored. Needs nearest filtering."},
            "document_revision":{"type":"string"},"validation_catalog":{"type":"string"}}},
        {"type":"object","additionalProperties":false,"required":["action","scene"],"properties":{
            "action":{"const":"inspect"},"scene":scene,"entity":entity}},
        {"type":"object","additionalProperties":false,"required":["action","scene","entity","ticks","document_revision","validation_catalog"],"properties":{
            "action":{"const":"preview"},"scene":scene,"entity":entity,
            "ticks":{"type":"integer","minimum":0,"maximum":600},
            "clip":{"type":"string","description":"Preview-only clip override"},
            "candidate":{"type":"object","description":"Complete engine.sprite_animation@1 source; no persistent change occurs"},
            "document_revision":{"type":"string","description":"Original source observation"},
            "validation_catalog":{"type":"string","description":"Original application catalog"}}}
    ]});
    schema["oneOf"]
        .as_array_mut()
        .unwrap()
        .push(atlas::schema());
    schema
}
