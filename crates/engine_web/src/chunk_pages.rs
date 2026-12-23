//! Page delivery is a separate candidate; host admission precedes publication.
use super::*;
use std::collections::BTreeMap;

fn parse_page_map(raw: &str) -> Result<BTreeMap<String, String>, JsValue> {
    let value = engine_model::parse_unique_json(raw, 8 * 1024 * 1024).map_err(error)?;
    match value {
        serde_json::Value::Object(map) => {
            let mut out = BTreeMap::new();
            for (key, entry) in map {
                match entry {
                    serde_json::Value::String(text) => {
                        out.insert(key, text);
                    }
                    other => {
                        let err = serde_json::from_value::<String>(other).unwrap_err();
                        return Err(error(err));
                    }
                }
            }
            Ok(out)
        }
        other => serde_json::from_value::<BTreeMap<String, String>>(other).map_err(error),
    }
}

impl WasmSimulation {
    fn chunk_page_guard(&self) -> Result<String, JsValue> {
        let state_hash = self.state_hash()?;
        let session_status = self.session_status_json()?;
        engine_core::canonical_hash(&(state_hash, session_status)).map_err(error)
    }
}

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
        let pages = parse_page_map(pages)?;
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
            scene_json: std::sync::Arc::clone(&self.scene_json),
            seed: self.seed,
            editor_mode: self.editor_mode,
            presentation: Default::default(),
            profiler: Default::default(),
            page_owner: self.page_owner.clone(),
            network: None,
            visual_overrides: None,
            controllers: Default::default(),
            json_hints: Default::default(),
            page_guard: Some(self.chunk_page_guard()?),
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
        let guard = self.chunk_page_guard()?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_page_map_moves_strings_without_cloning_and_preserves_order() {
        let parsed = parse_page_map(r#"{"chunk_b":"{\"b\":2}","chunk_a":"{\"a\":1}"}"#)
            .ok()
            .unwrap();
        let keys: Vec<&str> = parsed.keys().map(String::as_str).collect();
        assert_eq!(keys, vec!["chunk_a", "chunk_b"]);
        assert_eq!(parsed["chunk_a"], r#"{"a":1}"#);
        assert_eq!(parsed["chunk_b"], r#"{"b":2}"#);
    }

    #[test]
    fn chunk_page_guard_changes_when_simulation_steps() {
        let scene_json = serde_json::json!({
            "schema_version": 1,
            "id": "00000000-0000-4000-8000-000000000009",
            "label": "Chunk Guard Test",
            "entities": {}
        })
        .to_string();
        let mut sim = WasmSimulation::new(&scene_json, 3).ok().unwrap();
        let guard0 = sim.chunk_page_guard().ok().unwrap();
        let guard0_repeat = sim.chunk_page_guard().ok().unwrap();
        assert_eq!(guard0, guard0_repeat);
        let input = serde_json::to_string(&engine_core::InputState::default()).unwrap();
        sim.action_step(1, &input).ok().unwrap();
        let guard1 = sim.chunk_page_guard().ok().unwrap();
        assert_ne!(guard0, guard1);
    }
}
