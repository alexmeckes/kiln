//! Bounded, host-owned visual overlays. These never enter the ECS or a save.
use crate::{UiElement, UiLayout, UiLayoutReport, UiLayoutRequest, UiLength};
use engine_core::{Engine, RenderEntity};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Complete replacement of the current overlay; an empty request reverts it.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct VisualOverrides {
    pub ui: BTreeMap<String, UiPreviewPatch>,
    pub materials: BTreeMap<String, MaterialPreviewPatch>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct UiPreviewPatch {
    pub text: Option<String>,
    pub color: Option<[f32; 4]>,
    pub background: Option<[f32; 4]>,
    pub font_size: Option<f32>,
    pub rect: Option<[f32; 4]>,
    pub width: Option<UiLength>,
    pub height: Option<UiLength>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct MaterialPreviewPatch {
    pub color: Option<[f32; 3]>,
    pub roughness: Option<f32>,
    pub metallic: Option<f32>,
    pub emissive: Option<[f32; 3]>,
}

impl UiPreviewPatch {
    pub(crate) fn apply(&self, ui: &mut UiElement, layout: &mut UiLayout) -> Result<(), String> {
        if let Some(text) = &self.text {
            ui.text.clone_from(text);
        }
        if let Some(color) = self.color {
            ui.color = color;
        }
        if let Some(background) = self.background {
            ui.background = background;
        }
        if let Some(font_size) = self.font_size {
            ui.font_size = font_size;
        }
        if let Some(rect) = self.rect {
            ui.rect = rect;
        }
        if let Some(width) = self.width {
            layout.width = Some(width);
        }
        if let Some(height) = self.height {
            layout.height = Some(height);
        }
        crate::validate_ui(ui)?;
        crate::validate_ui_layout(layout)
    }
}

impl MaterialPreviewPatch {
    fn validate(&self) -> Result<(), String> {
        // The same ranges as engine.material@1. No textures, surface programs,
        // alpha modes or topology: these edits reuse already admitted GPU paths.
        let unit = self
            .color
            .iter()
            .flatten()
            .copied()
            .chain(self.roughness)
            .chain(self.metallic);
        if unit
            .into_iter()
            .any(|v| !v.is_finite() || !(0.0..=1.0).contains(&v))
            || self
                .emissive
                .iter()
                .flatten()
                .any(|v| !v.is_finite() || !(0.0..=100.0).contains(v))
        {
            return Err("Visual material values exceed engine.material@1 bounds".into());
        }
        Ok(())
    }
    fn apply(&self, entity: &mut RenderEntity) {
        if let Some(color) = self.color {
            entity.color = color;
        }
        if let Some(value) = self.roughness {
            entity.roughness = value;
        }
        if let Some(value) = self.metallic {
            entity.metallic = value;
        }
        if let Some(value) = self.emissive {
            entity
                .material_features
                .get_or_insert_with(Default::default)
                .emissive = value;
        }
    }
}

/// Pins entity incarnations; hosts discard this on restore, travel or replacement.
/// Preparation and projection take immutable engine references only.
#[derive(Clone)]
pub struct PreparedVisualOverrides {
    request: VisualOverrides,
    scene_id: String,
    generations: BTreeMap<String, u64>,
}

impl PreparedVisualOverrides {
    pub fn prepare(engine: &Engine, request: VisualOverrides) -> Result<Self, String> {
        if request.ui.len() + request.materials.len() > 32 {
            return Err("Visual preview exceeds 32 targets".into());
        }
        // Rust callers have the same bound as JSON transports, including text.
        if serde_json::to_vec(&request)
            .map_err(|e| e.to_string())?
            .len()
            > 65536
        {
            return Err("Visual preview exceeds 64 KiB".into());
        }
        let world = engine.world();
        let mut generations = BTreeMap::new();
        for id in request.ui.keys().chain(request.materials.keys()) {
            generations.insert(
                id.clone(),
                world
                    .entity_generation(id)
                    .ok_or_else(|| format!("Visual preview target {id} is missing"))?,
            );
        }
        let prepared = Self {
            request,
            scene_id: world.scene_id().into(),
            generations,
        };
        prepared.validate_targets(engine)?;
        prepared.ui_layout(
            engine,
            &UiLayoutRequest {
                device: None,
                viewport: [1024., 768.],
                scroll: BTreeMap::new(),
            },
        )?;
        Ok(prepared)
    }

    pub fn request(&self) -> &VisualOverrides {
        &self.request
    }

    pub fn validate_targets(&self, engine: &Engine) -> Result<(), String> {
        let world = engine.world();
        if world.scene_id() != self.scene_id
            || self
                .generations
                .iter()
                .any(|(id, generation)| world.entity_generation(id) != Some(*generation))
        {
            return Err("Visual preview target lifetime expired".into());
        }
        for (id, patch) in &self.request.ui {
            let ui = world
                .get::<UiElement>(id)
                .ok_or_else(|| format!("Visual preview {id} requires UI"))?;
            if (patch.width.is_some() || patch.height.is_some())
                && world.get::<UiLayout>(id).is_none()
            {
                return Err(format!(
                    "Visual preview {id} requires an existing UI layout for width/height"
                ));
            }
            if patch.text.is_some()
                && (ui.binding.is_some()
                    || world.get::<crate::UiLocalized>(id).is_some()
                    || world.get::<crate::UiWidget>(id).is_some()
                    || world
                        .get::<crate::UiText>(id)
                        .is_some_and(|text| !text.spans.is_empty()))
            {
                return Err(format!(
                    "Visual preview text {id} requires an unbound, nonlocalized plain label"
                ));
            }
        }
        for (id, patch) in &self.request.materials {
            patch.validate()?;
            let entity = engine
                .presentation_ref()
                .iter()
                .find(|e| &e.id == id)
                .ok_or_else(|| format!("Visual preview material {id} is not rendered"))?;
            if !entity.material_override
                || entity.surface.is_some()
                || entity.terrain.is_some()
                || entity.sprite.is_some()
                || entity.tilemap.is_some()
                || entity.decal.is_some()
                || !(entity.mesh_id.is_some() || matches!(entity.kind.as_str(), "box" | "sphere"))
            {
                return Err(format!(
                    "Visual preview {id} requires an existing standard mesh/shape material"
                ));
            }
        }
        Ok(())
    }

    pub fn ui_layout(
        &self,
        engine: &Engine,
        request: &UiLayoutRequest,
    ) -> Result<UiLayoutReport, String> {
        self.validate_targets(engine)?;
        crate::ui_layout::resolve_world_ui_preview(engine.world(), request, &self.request.ui)
    }

    pub fn ui_layout_projected(
        &self,
        engine: &Engine,
        request: &UiLayoutRequest,
        projections: &crate::UiWorldProjections,
    ) -> Result<UiLayoutReport, String> {
        self.validate_targets(engine)?;
        crate::ui_layout::resolve_world_ui_preview_projected(
            engine.world(),
            request,
            &self.request.ui,
            projections,
        )
    }

    /// Apply only to a detached presentation sample, never the engine's cache.
    pub fn apply_materials(
        &self,
        engine: &Engine,
        entities: &mut [RenderEntity],
    ) -> Result<(), String> {
        self.validate_targets(engine)?;
        for entity in entities {
            if let Some(patch) = self.request.materials.get(&entity.id) {
                patch.apply(entity);
            }
        }
        Ok(())
    }
}
