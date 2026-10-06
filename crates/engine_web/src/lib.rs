//! Browser bindings use the same simulation as the native runner.
//! Rendering is deliberately separate so Node can run the simulation without a DOM/GPU.
use engine_model::sample_scene;
use engine_runtime::{Checkpoint, InputFrame, Simulation};
use wasm_bindgen::prelude::*;

mod game_host;

#[cfg(target_arch = "wasm32")]
mod renderer;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod renderer_tests;
#[cfg(target_arch = "wasm32")]
pub use renderer::ArenaRenderer;

fn error(message: impl ToString) -> JsValue {
    JsValue::from_str(&message.to_string())
}

fn scene_error(diagnostics: Vec<engine_model::Diagnostic>) -> JsValue {
    error(
        diagnostics
            .into_iter()
            .map(|d| format!("{} at {}: {}", d.code, d.path, d.message))
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

#[wasm_bindgen]
pub fn initialize() {
    console_error_panic_hook::set_once();
}

#[wasm_bindgen]
pub fn default_scene_json() -> Result<String, JsValue> {
    serde_json::to_string_pretty(&sample_scene()).map_err(error)
}

#[wasm_bindgen]
pub struct WasmSimulation {
    pub(crate) simulation: Simulation,
    scene_json: String,
    seed: u64,
    editor_mode: bool,
}

#[wasm_bindgen]
impl WasmSimulation {
    #[wasm_bindgen(constructor)]
    pub fn new(scene_json: &str, seed: u32) -> Result<Self, JsValue> {
        initialize();
        let scene = engine_runtime::parse_scene(scene_json).map_err(scene_error)?;
        let simulation = Simulation::new(scene, u64::from(seed)).map_err(error)?;
        Ok(Self {
            simulation,
            scene_json: scene_json.to_owned(),
            seed: u64::from(seed),
            editor_mode: false,
        })
    }

    /// A separate authored world: no gameplay or physics systems execute here.
    pub fn editor(scene_json: &str, seed: u32) -> Result<Self, JsValue> {
        initialize();
        let scene = engine_runtime::parse_scene(scene_json).map_err(scene_error)?;
        let simulation = Simulation::preview(scene, u64::from(seed)).map_err(error)?;
        Ok(Self {
            simulation,
            scene_json: scene_json.into(),
            seed: u64::from(seed),
            editor_mode: true,
        })
    }

    pub fn catalog_json(&self) -> Result<String, JsValue> {
        serde_json::to_string(&self.simulation.catalog()).map_err(error)
    }

    /// All registered components/resources, not only the bundled game's HUD fields.
    pub fn state_json(&self) -> Result<String, JsValue> {
        serde_json::to_string(&self.simulation.engine().snapshot().map_err(error)?).map_err(error)
    }

    /// Lightweight host state excludes opaque backend resources and state hashing.
    pub fn host_state_json(&self) -> Result<String, JsValue> {
        let engine = self.simulation.engine();
        serde_json::to_string(&serde_json::json!({"tick":engine.tick(),"scene":engine.world().scene().map_err(error)?,"entities":engine.presentation(),"events":engine.world().events()})).map_err(error)
    }

    /// Device presentation only: live input maps, UI and audio transport, plus
    /// complete positional presentation/events. Full scene/state APIs are unchanged.
    pub fn game_host_state_json(&self) -> Result<String, JsValue> {
        let view = game_host::observe(self.simulation.engine()).map_err(error)?;
        // Match host_state_json's Value-based numeric transport without copying
        // unrelated authored components such as imported animation keyframes.
        let value = serde_json::to_value(view).map_err(error)?;
        serde_json::to_string(&value).map_err(error)
    }

    /// Physical device input is mapped by the same Rust contract tested natively.
    pub fn map_input(&self, sample_json: &str) -> Result<String, JsValue> {
        if sample_json.len() > 64 * 1024 {
            return Err(error("Input sample exceeds 64 KiB"));
        }
        let sample: engine_features::InputSample =
            serde_json::from_str(sample_json).map_err(error)?;
        let world = self.simulation.engine().world();
        let maps: Vec<_> = world
            .query::<engine_features::InputMap>()
            .iter()
            .filter_map(|id| world.get::<engine_features::InputMap>(id).cloned())
            .collect();
        serde_json::to_string(&engine_features::map_inputs(&maps, &sample).map_err(error)?)
            .map_err(error)
    }

    pub fn save_game(&self, label: &str) -> Result<String, JsValue> {
        serde_json::to_string(&self.simulation.save_game(label).map_err(error)?).map_err(error)
    }
    pub fn load_game(&mut self, json: &str) -> Result<(), JsValue> {
        if json.len() > 8 * 1024 * 1024 {
            return Err(error("Save import is limited to 8 MiB"));
        }
        self.simulation
            .load_game(serde_json::from_str(json).map_err(error)?)
            .map_err(error)
    }

    pub fn action_step(&mut self, ticks: u32, input_json: &str) -> Result<(), JsValue> {
        if ticks > 3600 {
            return Err(error("A browser step is limited to 3,600 ticks."));
        }
        let input = serde_json::from_str(input_json).map_err(error)?;
        self.simulation
            .engine_mut()
            .advance(ticks, input)
            .map_err(error)
    }

    /// Advance a bounded number of fixed simulation ticks; never derives time from a browser clock.
    pub fn step(&mut self, ticks: u32, input_json: &str) -> Result<(), JsValue> {
        if ticks > 3600 {
            return Err(error("A browser step is limited to 3,600 ticks."));
        }
        let input: InputFrame = serde_json::from_str(input_json).map_err(error)?;
        self.simulation.advance(ticks, input).map_err(error)
    }

    pub fn snapshot_json(&self) -> Result<String, JsValue> {
        serde_json::to_string(&self.simulation.try_snapshot().map_err(error)?).map_err(error)
    }

    pub fn checkpoint_json(&self) -> Result<String, JsValue> {
        serde_json::to_string(&self.simulation.try_checkpoint().map_err(error)?).map_err(error)
    }

    pub fn restore_checkpoint(&mut self, json: &str) -> Result<(), JsValue> {
        if json.len() > 8 * 1024 * 1024 {
            return Err(error("Checkpoint import is limited to 8 MiB."));
        }
        let checkpoint: Checkpoint = serde_json::from_str(json).map_err(error)?;
        self.simulation.restore(checkpoint).map_err(error)
    }

    /// Candidate validation/construction must succeed before replacing the playable simulation.
    pub fn load_scene(&mut self, json: &str) -> Result<(), JsValue> {
        let scene = engine_runtime::parse_scene(json).map_err(scene_error)?;
        let candidate = if self.editor_mode {
            Simulation::preview(scene, self.seed)
        } else {
            Simulation::new(scene, self.seed)
        }
        .map_err(error)?;
        self.simulation = candidate;
        self.scene_json = json.to_owned();
        Ok(())
    }

    pub fn reset(&mut self) -> Result<(), JsValue> {
        let scene = engine_runtime::parse_scene(&self.scene_json).map_err(scene_error)?;
        self.simulation = if self.editor_mode {
            Simulation::preview(scene, self.seed)
        } else {
            Simulation::new(scene, self.seed)
        }
        .map_err(error)?;
        Ok(())
    }

    pub fn scene_json(&self) -> String {
        self.scene_json.clone()
    }
}

/// A generated application's Wasm start function calls this after installing its factory.
/// Referencing the runtime also retains the public binding module when linked as an rlib.
pub fn link_application() {
    initialize();
    std::hint::black_box(WasmSimulation::new as fn(&str, u32) -> Result<WasmSimulation, JsValue>);
}
