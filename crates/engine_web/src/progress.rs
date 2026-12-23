//! Durable domain progress creates a fresh candidate; the browser still owns
//! asset admission and the final atomic replacement of the running game.
use crate::{BrowserRuntime, WasmSimulation, error, scene_error};
use engine_runtime::progress::{self, ProgressSave};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
impl WasmSimulation {
    pub fn progress_catalog_json(&self) -> Result<String, JsValue> {
        let catalog = if self.editor_mode || matches!(self.runtime, BrowserRuntime::Prepared(_)) {
            None
        } else {
            self.runtime.simulation().engine().progress_catalog()
        };
        serde_json::to_string(&catalog).map_err(error)
    }

    pub fn save_progress(&self, label: &str) -> Result<String, JsValue> {
        self.require_progress_owner()?;
        let save = match &self.runtime {
            BrowserRuntime::Scene(simulation) => simulation.capture_progress(label),
            BrowserRuntime::World(session) => session.capture_progress(label),
            BrowserRuntime::Prepared(_) => unreachable!("Owner checked before capture"),
        }
        .map_err(error)?;
        serde_json::to_string(&save).map_err(error)
    }

    /// Runs only typed validators and migrations. No scene startup, simulation,
    /// renderer admission, or live world mutation occurs during preparation.
    pub fn prepare_progress(&self, save_json: &str) -> Result<String, JsValue> {
        self.require_progress_owner()?;
        let save = ProgressSave::from_json(save_json).map_err(error)?;
        serde_json::to_string(&progress::prepare(save).map_err(error)?).map_err(error)
    }

    /// Requires the exact receipt originally previewed by the caller. A changed
    /// source save or destination contract is rejected before game startup.
    pub fn progress_candidate(
        &self,
        save_json: &str,
        preparation_hash: &str,
    ) -> Result<WasmSimulation, JsValue> {
        self.require_progress_owner()?;
        let save = ProgressSave::from_json(save_json).map_err(error)?;
        let seed = u64::from(save.seed);
        let runtime = match &self.runtime {
            BrowserRuntime::Scene(_) => {
                let scene = engine_runtime::parse_scene(&self.scene_json).map_err(scene_error)?;
                let mut simulation =
                    progress::candidate_scene(scene, save, preparation_hash).map_err(error)?;
                simulation
                    .engine_mut()
                    .set_validation_policy(self.simulation().engine().validation_policy())
                    .map_err(error)?;
                BrowserRuntime::Scene(Box::new(simulation))
            }
            BrowserRuntime::World(_) => {
                let bundle = engine_runtime::session::WorldBundle::from_json(&self.scene_json)
                    .map_err(error)?;
                BrowserRuntime::World(Box::new(
                    progress::candidate_world(bundle, save, preparation_hash).map_err(error)?,
                ))
            }
            BrowserRuntime::Prepared(_) => unreachable!("Owner checked before admission"),
        };
        let mut candidate = Self {
            runtime,
            scene_json: std::sync::Arc::clone(&self.scene_json),
            seed,
            editor_mode: false,
            presentation: Default::default(),
            profiler: Default::default(),
            page_owner: Default::default(),
            page_guard: None,
            network: None,
            visual_overrides: None,
            controllers: Default::default(),
            json_hints: Default::default(),
        };
        candidate.profiler.enabled = self.profiler.enabled;
        candidate.presentation.set_enabled(
            self.presentation.enabled(),
            candidate.runtime.simulation().engine(),
        );
        Ok(candidate)
    }
}

impl WasmSimulation {
    fn require_progress_owner(&self) -> Result<(), JsValue> {
        if self.editor_mode || matches!(self.runtime, BrowserRuntime::Prepared(_)) {
            Err(error(
                "Durable progress requires a running scene or world owner",
            ))
        } else {
            Ok(())
        }
    }
}
