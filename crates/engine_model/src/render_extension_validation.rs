//! Cross-entity constraints for presentation declarations. Device admission is
//! still required: source validation cannot establish GPU support or compilation.
use crate::{ComponentRegistry, Diagnostic};

pub(crate) fn register(registry: &mut ComponentRegistry) {
    registry
        .register_scene_validator("engine.render_extensions.owners@1", |scene| {
            let mut diagnostics = Vec::new();
            let mut pipeline_owner = None;
            for (id, entity) in &scene.entities {
                let mut active = true;
                let mut has_render_pipeline = false;
                let mut has_surface = false;
                let mut has_gpu_particles = false;
                let mut has_mesh_particles = false;
                let mut has_supported_geometry = false;
                for (name, value) in &entity.components {
                    match name.as_str() {
                        "engine.presentation@1" => {
                            active = value
                                .get("active")
                                .and_then(serde_json::Value::as_bool)
                                .unwrap_or(true);
                        }
                        "engine.render_pipeline@1" => has_render_pipeline = true,
                        "engine.surface@1" => has_surface = true,
                        "engine.gpu_particle_emitter@1" => has_gpu_particles = true,
                        "engine.particle_emitter@1" => {
                            has_supported_geometry = true;
                            if value.get("mesh").is_some_and(|v| !v.is_null()) {
                                has_mesh_particles = true;
                            }
                        }
                        "engine.mesh@1"
                        | "engine.procedural_mesh@1"
                        | "engine.shape@1"
                        | "engine.sprite@1"
                        | "engine.tilemap@1"
                        | "engine.instance_set@1"
                        | "engine.instance_burst@1"
                        | "engine.trail_emitter@1" => has_supported_geometry = true,
                        _ => {}
                    }
                }
                if active && has_render_pipeline {
                    if let Some(previous) = pipeline_owner {
                        diagnostics.push(Diagnostic::new(
                            "render_pipeline_owner",
                            format!("/entities/{id}/components/engine.render_pipeline@1"),
                            format!(
                                "Only one active render pipeline is allowed; already owned by {previous}"
                            ),
                        ));
                    } else {
                        pipeline_owner = Some(id);
                    }
                }
                if has_surface && (has_gpu_particles || has_mesh_particles) {
                    diagnostics.push(Diagnostic::new(
                        "surface_effect_owner",
                        format!("/entities/{id}/components/engine.surface@1"),
                        "Effect surface programs support CPU quads and trails, not mesh or GPU particles",
                    ));
                }
                if has_surface && !has_supported_geometry {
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
    if let Some(validator) = registry
        .scene_validators
        .get_mut("engine.render_extensions.owners@1")
    {
        validator.builtin_surface_owners = true;
    }
}
