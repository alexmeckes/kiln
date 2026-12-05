//! Device-side overlays, deliberately excluded from state_json and checkpoints.
use crate::{WasmSimulation, error};
use engine_features::visual_preview::{PreparedVisualOverrides, VisualOverrides};
use wasm_bindgen::prelude::*;

impl WasmSimulation {
    pub(crate) fn active_visual_overrides(&self) -> Option<&PreparedVisualOverrides> {
        self.visual_overrides
            .as_ref()
            .filter(|preview| preview.validate_targets(self.simulation().engine()).is_ok())
    }

    pub(crate) fn visual_entities(
        &self,
        alpha: f32,
    ) -> Result<std::borrow::Cow<'_, [engine_core::RenderEntity]>, String> {
        let mut entities = self
            .presentation
            .entities_cow(self.simulation().engine(), alpha)?;
        if let Some(preview) = self.active_visual_overrides() {
            preview.apply_materials(self.simulation().engine(), entities.to_mut())?;
        }
        Ok(entities)
    }
}

#[wasm_bindgen]
impl WasmSimulation {
    /// Validate a complete replacement before publishing it. No game callbacks,
    /// resource loads, simulation writes or checkpoint identity changes.
    pub fn set_visual_overrides(&mut self, json: &str) -> Result<(), JsValue> {
        let value = engine_model::parse_unique_json(json, 65536).map_err(error)?;
        let request: VisualOverrides = serde_json::from_value(value).map_err(error)?;
        if request.ui.is_empty() && request.materials.is_empty() {
            self.clear_visual_overrides();
            return Ok(());
        }
        let candidate =
            PreparedVisualOverrides::prepare(self.simulation().engine(), request).map_err(error)?;
        self.visual_overrides = Some(candidate);
        Ok(())
    }

    pub fn clear_visual_overrides(&mut self) {
        self.visual_overrides = None;
    }

    pub fn visual_overrides_json(&self) -> Result<String, JsValue> {
        let reason = self
            .visual_overrides
            .as_ref()
            .and_then(|preview| preview.validate_targets(self.simulation().engine()).err());
        serde_json::to_string(&serde_json::json!({
            "active":self.visual_overrides.is_some() && reason.is_none(),
            "reason":reason,
            "overrides":self.visual_overrides.as_ref().map(|p| p.request()),
        }))
        .map_err(error)
    }
}
