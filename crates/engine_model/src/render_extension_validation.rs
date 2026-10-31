//! Cross-entity constraints for presentation declarations. Device admission is
//! still required: source validation cannot establish GPU support or compilation.
use crate::{ComponentRegistry, Diagnostic};

pub(crate) fn register(registry: &mut ComponentRegistry) {
    registry
        .register_scene_validator("engine.render_extensions.owners@1", |scene| {
            let mut diagnostics = Vec::new();
            let mut pipeline_owner = None;
            for (id, entity) in &scene.entities {
                let components = &entity.components;
                let active = components
                    .get("engine.presentation@1")
                    .and_then(|value| value.get("active"))
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(true);
                if active && components.contains_key("engine.render_pipeline@1") {
                    if let Some(previous) = pipeline_owner {
                        diagnostics.push(Diagnostic::new(
                            "render_pipeline_owner",
                            format!("/entities/{id}/components/engine.render_pipeline@1"),
                            format!("Only one active render pipeline is allowed; already owned by {previous}"),
                        ));
                    } else {
                        pipeline_owner = Some(id);
                    }
                }
                if components.contains_key("engine.surface@1")
                    && (components.contains_key("engine.gpu_particle_emitter@1")
                        || components.get("engine.particle_emitter@1")
                            .and_then(|p| p.get("mesh")).is_some_and(|v| !v.is_null()))
                {
                    diagnostics.push(Diagnostic::new(
                        "surface_effect_owner",
                        format!("/entities/{id}/components/engine.surface@1"),
                        "Effect surface programs support CPU quads and trails, not mesh or GPU particles",
                    ));
                }
                if components.contains_key("engine.surface@1")
                    && !["engine.mesh@1", "engine.procedural_mesh@1", "engine.shape@1", "engine.sprite@1", "engine.tilemap@1", "engine.instance_set@1", "engine.instance_burst@1", "engine.particle_emitter@1", "engine.trail_emitter@1"]
                        .iter()
                        .any(|name| components.contains_key(*name))
                {
                    diagnostics.push(Diagnostic::new(
                        "surface_geometry",
                        format!("/entities/{id}/components/engine.surface@1"),
                        "A surface program requires supported geometry, a CPU particle quad emitter or a trail emitter on the same entity",
                    ));
                }
            }
            diagnostics
        })
        .expect("unique rendering owner validator");
}
