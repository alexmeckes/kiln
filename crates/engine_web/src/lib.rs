//! Browser bindings use the same simulation as the native runner.
//! Rendering is deliberately separate so Node can run the simulation without a DOM/GPU.
use engine_model::sample_scene;
use engine_runtime::session::{PreparedScene, SessionPhase, WorldSession};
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
    runtime: BrowserRuntime,
    scene_json: String,
    seed: u64,
    editor_mode: bool,
}

enum BrowserRuntime {
    Scene(Box<Simulation>),
    World(Box<WorldSession>),
    Prepared(Box<PreparedScene>),
}

impl WasmSimulation {
    /// All renderer paths observe the owned active/candidate simulation directly.
    /// A prepared destination cannot run until its owning session admits it.
    pub(crate) fn simulation(&self) -> &Simulation {
        match &self.runtime {
            BrowserRuntime::Scene(simulation) => simulation,
            BrowserRuntime::World(session) => session.active(),
            BrowserRuntime::Prepared(prepared) => prepared.simulation(),
        }
    }

    fn construct(json: &str, seed: u64, editor: bool) -> Result<BrowserRuntime, JsValue> {
        if json.len() > 64 * 1024 * 1024 {
            return Err(error("Browser scene/world input exceeds 64 MiB"));
        }
        let value = engine_model::parse_unique_json(json, engine_runtime::session::MAX_WORLD_BYTES)
            .map_err(error)?;
        if value.get("format").and_then(|v| v.as_str()) == Some("engine-world") {
            if editor {
                return Err(error("Edit an authored scene, not a world bundle"));
            }
            return WorldSession::new(serde_json::from_value(value).map_err(error)?, seed)
                .map(|session| BrowserRuntime::World(Box::new(session)))
                .map_err(error);
        }
        let scene = engine_runtime::parse_scene(json).map_err(scene_error)?;
        let simulation = if editor {
            Simulation::preview(scene, seed)
        } else {
            Simulation::new(scene, seed)
        };
        simulation
            .map(|simulation| BrowserRuntime::Scene(Box::new(simulation)))
            .map_err(error)
    }
}

#[wasm_bindgen]
impl WasmSimulation {
    #[wasm_bindgen(constructor)]
    pub fn new(scene_json: &str, seed: u32) -> Result<Self, JsValue> {
        initialize();
        let runtime = Self::construct(scene_json, u64::from(seed), false)?;
        Ok(Self {
            runtime,
            scene_json: scene_json.to_owned(),
            seed: u64::from(seed),
            editor_mode: false,
        })
    }

    /// A separate authored world: no gameplay or physics systems execute here.
    pub fn editor(scene_json: &str, seed: u32) -> Result<Self, JsValue> {
        initialize();
        let runtime = Self::construct(scene_json, u64::from(seed), true)?;
        Ok(Self {
            runtime,
            scene_json: scene_json.into(),
            seed: u64::from(seed),
            editor_mode: true,
        })
    }

    pub fn catalog_json(&self) -> Result<String, JsValue> {
        serde_json::to_string(&self.simulation().catalog()).map_err(error)
    }

    /// All registered components/resources, not only the bundled game's HUD fields.
    pub fn state_json(&self) -> Result<String, JsValue> {
        match &self.runtime {
            BrowserRuntime::World(session) => {
                serde_json::to_string(&session.snapshot().map_err(error)?).map_err(error)
            }
            _ => serde_json::to_string(&self.simulation().engine().snapshot().map_err(error)?)
                .map_err(error),
        }
    }

    /// Lightweight host state excludes opaque backend resources and state hashing.
    pub fn host_state_json(&self) -> Result<String, JsValue> {
        let engine = self.simulation().engine();
        serde_json::to_string(&serde_json::json!({"tick":engine.tick(),"scene":engine.world().scene().map_err(error)?,"entities":engine.presentation(),"events":engine.world().events()})).map_err(error)
    }

    /// Device presentation only: live input maps, UI and audio transport, plus
    /// complete positional presentation/events. Full scene/state APIs are unchanged.
    pub fn game_host_state_json(&self) -> Result<String, JsValue> {
        let view = game_host::observe(self.simulation().engine()).map_err(error)?;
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
        let world = self.simulation().engine().world();
        let maps: Vec<_> = world
            .query::<engine_features::InputMap>()
            .iter()
            .filter_map(|id| world.get::<engine_features::InputMap>(id).cloned())
            .collect();
        serde_json::to_string(&engine_features::map_inputs(&maps, &sample).map_err(error)?)
            .map_err(error)
    }

    pub fn is_world(&self) -> bool {
        matches!(self.runtime, BrowserRuntime::World(_))
    }

    pub fn session_status_json(&self) -> Result<String, JsValue> {
        match &self.runtime {
            BrowserRuntime::World(session) => serde_json::to_string(&session.status()).map_err(error),
            BrowserRuntime::Prepared(prepared) => Ok(serde_json::json!({"phase":"candidate","epoch":prepared.ticket().epoch,"pending":prepared.ticket()}).to_string()),
            BrowserRuntime::Scene(_) => Ok(serde_json::json!({"phase":"active","epoch":0,"pending":null,"failure":null}).to_string()),
        }
    }

    pub fn prepare_transition(&mut self, edge: &str, epoch: u32) -> Result<String, JsValue> {
        let BrowserRuntime::World(session) = &mut self.runtime else {
            return Err(error("Only world sessions can transition"));
        };
        serde_json::to_string(&session.prepare_transition(edge, epoch).map_err(error)?)
            .map_err(error)
    }

    pub fn take_prepared(&mut self, epoch: u32) -> Result<WasmSimulation, JsValue> {
        let BrowserRuntime::World(session) = &mut self.runtime else {
            return Err(error("Only world sessions own prepared scenes"));
        };
        let prepared = session.take_prepared(epoch).map_err(error)?;
        Ok(Self {
            runtime: BrowserRuntime::Prepared(Box::new(prepared)),
            scene_json: String::new(),
            seed: self.seed,
            editor_mode: false,
        })
    }

    pub fn activate_prepared(&mut self, candidate: WasmSimulation) -> Result<(), JsValue> {
        let BrowserRuntime::World(session) = &mut self.runtime else {
            return Err(error("Only world sessions can activate scenes"));
        };
        let BrowserRuntime::Prepared(prepared) = candidate.runtime else {
            return Err(error("Activation requires a prepared destination"));
        };
        session.activate(*prepared).map_err(error)
    }

    pub fn cancel_transition(&mut self, epoch: u32) -> Result<(), JsValue> {
        let BrowserRuntime::World(session) = &mut self.runtime else {
            return Err(error("Only world sessions can cancel transitions"));
        };
        session.cancel(epoch).map_err(error)
    }

    pub fn save_game(&self, label: &str) -> Result<String, JsValue> {
        match &self.runtime {
            BrowserRuntime::Scene(simulation) => {
                serde_json::to_string(&simulation.save_game(label).map_err(error)?).map_err(error)
            }
            BrowserRuntime::World(session) => {
                serde_json::to_string(&session.save_game(label).map_err(error)?).map_err(error)
            }
            BrowserRuntime::Prepared(_) => {
                Err(error("A prepared scene cannot be saved independently"))
            }
        }
    }
    pub fn load_game(&mut self, json: &str) -> Result<(), JsValue> {
        if json.len() > 8 * 1024 * 1024 {
            return Err(error("Save import is limited to 8 MiB"));
        }
        match &mut self.runtime {
            BrowserRuntime::Scene(simulation) => simulation
                .load_game(serde_json::from_str(json).map_err(error)?)
                .map_err(error),
            BrowserRuntime::World(session) => session
                .load_game(serde_json::from_str(json).map_err(error)?)
                .map_err(error),
            BrowserRuntime::Prepared(_) => Err(error("A prepared scene is read-only")),
        }
    }

    /// Stop at a transition boundary; the browser must admit the candidate before
    /// consuming further ticks. Asset completion never runs simulation systems.
    pub fn action_step(&mut self, ticks: u32, input_json: &str) -> Result<(), JsValue> {
        if ticks > 3600 {
            return Err(error("A browser step is limited to 3,600 ticks."));
        }
        if input_json.len() > 64 * 1024 {
            return Err(error("Actions exceed 64 KiB"));
        }
        let input: engine_core::InputState = serde_json::from_str(input_json).map_err(error)?;
        match &mut self.runtime {
            BrowserRuntime::Scene(simulation) => {
                simulation.engine_mut().advance(ticks, input).map_err(error)
            }
            BrowserRuntime::World(session) => {
                for _ in 0..ticks {
                    if session.status().phase != SessionPhase::Active {
                        break;
                    }
                    session.step(input.clone()).map_err(error)?;
                }
                Ok(())
            }
            BrowserRuntime::Prepared(_) => Err(error("A prepared scene is read-only")),
        }
    }

    /// Agent callers can distinguish requested ticks from ticks admitted before
    /// a transition boundary. This does not automatically activate destinations.
    pub fn action_step_report(&mut self, ticks: u32, input_json: &str) -> Result<String, JsValue> {
        let before = match &self.runtime {
            BrowserRuntime::World(session) => session.session_tick(),
            _ => self.simulation().engine().tick(),
        };
        self.action_step(ticks, input_json)?;
        let after = match &self.runtime {
            BrowserRuntime::World(session) => session.session_tick(),
            _ => self.simulation().engine().tick(),
        };
        let status: serde_json::Value =
            serde_json::from_str(&self.session_status_json()?).map_err(error)?;
        Ok(serde_json::json!({"requested_ticks":ticks,"consumed_ticks":after-before,"session_status":status}).to_string())
    }

    /// Legacy compatibility input remains single-scene only; worlds use named actions.
    pub fn step(&mut self, ticks: u32, input_json: &str) -> Result<(), JsValue> {
        if ticks > 3600 {
            return Err(error("A browser step is limited to 3,600 ticks."));
        }
        let input: InputFrame = serde_json::from_str(input_json).map_err(error)?;
        match &mut self.runtime {
            BrowserRuntime::Scene(simulation) => simulation.advance(ticks, input).map_err(error),
            _ => Err(error("World sessions require named action_step inputs")),
        }
    }

    pub fn snapshot_json(&self) -> Result<String, JsValue> {
        serde_json::to_string(&self.simulation().try_snapshot().map_err(error)?).map_err(error)
    }

    pub fn checkpoint_json(&self) -> Result<String, JsValue> {
        match &self.runtime {
            BrowserRuntime::World(_) => self.save_game("checkpoint"),
            BrowserRuntime::Scene(simulation) => {
                serde_json::to_string(&simulation.try_checkpoint().map_err(error)?).map_err(error)
            }
            BrowserRuntime::Prepared(_) => Err(error(
                "A prepared scene cannot be checkpointed independently",
            )),
        }
    }

    pub fn restore_checkpoint(&mut self, json: &str) -> Result<(), JsValue> {
        if json.len() > 8 * 1024 * 1024 {
            return Err(error("Checkpoint import is limited to 8 MiB."));
        }
        if self.is_world() {
            return self.load_game(json);
        }
        let checkpoint: Checkpoint = serde_json::from_str(json).map_err(error)?;
        match &mut self.runtime {
            BrowserRuntime::Scene(simulation) => simulation.restore(checkpoint).map_err(error),
            _ => Err(error("A prepared scene is read-only")),
        }
    }

    pub fn load_scene(&mut self, json: &str) -> Result<(), JsValue> {
        if matches!(self.runtime, BrowserRuntime::Prepared(_)) {
            return Err(error("A prepared scene is read-only"));
        }
        let candidate = Self::construct(json, self.seed, self.editor_mode)?;
        self.runtime = candidate;
        self.scene_json = json.to_owned();
        Ok(())
    }

    pub fn reset(&mut self) -> Result<(), JsValue> {
        if matches!(self.runtime, BrowserRuntime::Prepared(_)) {
            return Err(error("A prepared scene is read-only"));
        }
        self.runtime = Self::construct(&self.scene_json, self.seed, self.editor_mode)?;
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
