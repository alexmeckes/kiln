//! Page delivery is a separate candidate; host admission precedes publication.
use super::*;
use std::collections::BTreeMap;
#[wasm_bindgen]
impl WasmSimulation {
    pub fn needs_chunk_pages(&self) -> Result<bool, JsValue> {
        engine_features::needs_chunk_pages(self.simulation().engine().world()).map_err(error)
    }
    pub fn chunk_page_plan_json(&self) -> Result<String, JsValue> {
        serde_json::to_string(
            &engine_features::chunk_page_plan(self.simulation().engine()).map_err(error)?,
        )
        .map_err(error)
    }
    pub fn chunk_pages_candidate(
        &self,
        plan: &str,
        pages: &str,
    ) -> Result<WasmSimulation, JsValue> {
        let plan = engine_model::parse_unique_json(plan, 128 * 1024).map_err(error)?;
        let plan: engine_features::ChunkPagePlan = serde_json::from_value(plan).map_err(error)?;
        let pages = engine_model::parse_unique_json(pages, 8 * 1024 * 1024).map_err(error)?;
        let pages: BTreeMap<String, String> = serde_json::from_value(pages).map_err(error)?;
        let runtime = match &self.runtime {
            BrowserRuntime::Scene(s) => BrowserRuntime::Scene(Box::new(
                s.chunk_page_candidate(&plan, &pages).map_err(error)?,
            )),
            BrowserRuntime::World(s) => BrowserRuntime::World(Box::new(
                s.chunk_page_candidate(&plan, &pages).map_err(error)?,
            )),
            BrowserRuntime::Prepared(s) => BrowserRuntime::Prepared(Box::new(
                s.chunk_page_candidate(&plan, &pages).map_err(error)?,
            )),
        };
        let mut candidate = Self {
            runtime,
            scene_json: self.scene_json.clone(),
            seed: self.seed,
            editor_mode: self.editor_mode,
            presentation: Default::default(),
            profiler: Default::default(),
            page_owner: self.page_owner.clone(),
            network: None,
            visual_overrides: None,
            controllers: Default::default(),
            page_guard: Some(
                engine_core::canonical_hash(&(self.state_json()?, self.session_status_json()?))
                    .map_err(error)?,
            ),
        };
        candidate.profiler.enabled = self.profiler.enabled;
        candidate.presentation.set_enabled(
            self.presentation.enabled(),
            candidate.runtime.simulation().engine(),
        );
        Ok(candidate)
    }
    pub fn activate_chunk_pages(&mut self, candidate: WasmSimulation) -> Result<(), JsValue> {
        self.require_local_authority()?;
        let guard = engine_core::canonical_hash(&(self.state_json()?, self.session_status_json()?))
            .map_err(error)?;
        if !std::sync::Arc::ptr_eq(&self.page_owner, &candidate.page_owner)
            || candidate.page_guard.as_ref() != Some(&guard)
        {
            return Err(error(
                "Chunk candidate belongs to a different owner or stale runtime observation",
            ));
        }
        self.runtime = candidate.runtime;
        self.snap_presentation();
        Ok(())
    }
}
