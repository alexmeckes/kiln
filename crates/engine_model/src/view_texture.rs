//! Explicit one-way consumption of a named secondary camera output.
use crate::{ComponentRegistry, Diagnostic, RenderPipeline};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const VIEW_TEXTURE: &str = "engine.view_texture@1";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ViewTexture {
    /// A secondary view in the active authored render pipeline.
    pub view: String,
}
impl ViewTexture {
    pub fn validate(&self) -> Result<(), String> {
        if self.view.is_empty()
            || self.view.len() > 32
            || self.view == "primary"
            || !self
                .view
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_')
        {
            return Err("View texture requires a named secondary view (1..32 ASCII letters, digits or underscores)".into());
        }
        Ok(())
    }
}

fn supported_geometry(components: &std::collections::BTreeMap<String, serde_json::Value>) -> bool {
    if [
        "engine.terrain@1",
        "engine.sprite@1",
        "engine.tilemap@1",
        "engine.sprite_skin2d@1",
    ]
    .iter()
    .any(|name| components.contains_key(*name))
    {
        return false;
    }
    components.contains_key("engine.mesh@1")
        || components.contains_key("engine.procedural_mesh@1")
        || components
            .get("engine.shape@1")
            .and_then(|v| v.get("kind"))
            .and_then(|v| v.as_str())
            .is_some_and(|kind| matches!(kind, "box" | "sphere" | "capsule" | "cylinder" | "ring"))
}

pub(crate) fn register(registry: &mut ComponentRegistry) {
    registry.register::<ViewTexture>(VIEW_TEXTURE, json!({
        "description":"Use a named secondary view's postprocessed image as mesh/primitive base color. Consumers are excluded from all secondary views to prevent feedback. Source views still compose according to their opacity; set opacity zero for texture-only output.",
        "fields":{"view":{"type":"string","max_length":32}},
        "limits":{"feedback":false,"channel":"base_color","geometry":"mesh, procedural mesh or primitive"}
    }), ViewTexture::validate).expect("unique view texture");
    registry
        .register_scene_validator("engine.view_texture.sources@1", |scene| {
            if !scene
                .entities
                .values()
                .any(|e| e.components.contains_key(VIEW_TEXTURE))
            {
                return Vec::new();
            }
            let views: std::collections::BTreeSet<_> = scene
                .entities
                .values()
                .filter(|e| {
                    e.components
                        .get("engine.presentation@1")
                        .and_then(|v| v.get("active"))
                        .and_then(|v| v.as_bool())
                        .unwrap_or(true)
                })
                .filter_map(|e| e.components.get("engine.render_pipeline@1"))
                .filter_map(|v| RenderPipeline::parse_value_ref(v).ok())
                .flat_map(|p| p.views.into_iter().map(|v| v.id))
                .collect();
            let mut diagnostics = Vec::new();
            for (id, entity) in &scene.entities {
                let Some(value) = entity.components.get(VIEW_TEXTURE) else {
                    continue;
                };
                let Ok(binding) = ViewTexture::deserialize(value) else {
                    continue;
                };
                let path = format!("/entities/{id}/components/{VIEW_TEXTURE}");
                if !views.contains(&binding.view) {
                    diagnostics.push(Diagnostic::new(
                        "view_texture_source",
                        &path,
                        "View texture source must exist in an active authored render pipeline",
                    ));
                }
                if !supported_geometry(&entity.components) {
                    diagnostics.push(Diagnostic::new(
                        "view_texture_geometry",
                        &path,
                        "View textures require mesh, procedural mesh or primitive geometry",
                    ));
                }
                if entity
                    .components
                    .get("engine.material@1")
                    .and_then(|v| v.get("color_texture"))
                    .is_some_and(|v| !v.is_null())
                {
                    diagnostics.push(Diagnostic::new(
                        "view_texture_conflict",
                        &path,
                        "View texture owns base color; remove the authored color texture",
                    ));
                }
            }
            diagnostics
        })
        .expect("unique view texture scene validation");
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_unsupported_or_competing_geometry() {
        let mut components = std::collections::BTreeMap::new();
        components.insert("engine.shape@1".into(), json!({"kind":"unknown"}));
        assert!(!supported_geometry(&components));
        components.insert("engine.shape@1".into(), json!({"kind":"box"}));
        assert!(supported_geometry(&components));
        for kind in ["engine.terrain@1", "engine.sprite@1", "engine.tilemap@1"] {
            components.insert(kind.into(), json!({}));
            assert!(!supported_geometry(&components));
            components.remove(kind);
        }
        components.clear();
        components.insert("engine.procedural_mesh@1".into(), json!({}));
        assert!(supported_geometry(&components));
    }
    #[test]
    fn rejects_primary_and_invalid_names() {
        for view in ["", "primary", "../view", "space view"] {
            assert!(ViewTexture { view: view.into() }.validate().is_err());
        }
        assert!(
            ViewTexture {
                view: "portrait_1".into()
            }
            .validate()
            .is_ok()
        );
    }
}
