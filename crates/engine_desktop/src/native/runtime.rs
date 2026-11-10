//! The host owns devices; all game state and save validation stay in engine_runtime.
use crate::{Result, SaveStore, SlotRevisionGuard, StorageRequest, VerifiedPackage};
use engine_core::{Engine, InputState, TickProfile, ValidationPolicy, ValidationReceipt};
use engine_runtime::{
    Simulation,
    session::{WorldBundle, WorldSession},
};
use serde_json::{Value, json};

pub enum PlayerRuntime {
    Scene(Box<Simulation>),
    World(Box<WorldSession>),
}
impl PlayerRuntime {
    pub fn from_package(package: &VerifiedPackage) -> Result<Self> {
        Self::from_package_seeded(package, 1)
    }
    /// `from_package` with an explicit simulation seed (the lab's headless profile takes the
    /// seed of the desktop run it must match).
    pub fn from_package_seeded(package: &VerifiedPackage, seed: u64) -> Result<Self> {
        let manifest = engine_model::parse_unique_json(
            std::str::from_utf8(package.file("export-manifest.json")?)
                .map_err(|e| e.to_string())?,
            8 * 1024 * 1024,
        )?;
        if manifest["format_version"] != 1
            || manifest["package_kind"] != "native_content"
            || !matches!(manifest["entry_kind"].as_str(), Some("scene" | "world"))
            || !manifest["game_module_bindings"]["catalog"].is_object()
        {
            return Err("Invalid native content manifest or application binding".into());
        }
        let runtime = if manifest["entry_kind"] == "world" {
            let bundle: WorldBundle =
                serde_json::from_slice(package.file("world.json")?).map_err(|e| e.to_string())?;
            Self::World(Box::new(
                WorldSession::new(bundle, seed).map_err(|e| e.to_string())?,
            ))
        } else {
            Self::Scene(Box::new(Simulation::from_json(
                std::str::from_utf8(package.file("scene.json")?).map_err(|e| e.to_string())?,
                seed,
                false,
            )?))
        };
        // A native executable is linked to precisely one factory. Never use the
        // bundled fallback for a custom project merely because its JSON parses.
        let expected = &manifest["game_module_bindings"]["catalog"];
        if engine_core::canonical_hash(expected)?
            != engine_core::canonical_hash(&runtime.engine().catalog())?
        {
            return Err(
                "Native application catalog does not match the exported game factory".into(),
            );
        }
        Ok(runtime)
    }
    pub fn engine(&self) -> &Engine {
        match self {
            Self::Scene(s) => s.engine(),
            Self::World(w) => w.active().engine(),
        }
    }
    pub fn step(&mut self, input: InputState) -> Result<()> {
        self.step_with(input, None).0
    }
    /// `step` with a host-supplied monotonic clock (milliseconds): the same body, plus the tick's
    /// phase profile. Reads the clock and nothing else, so checkpoints are identical (EI-058).
    pub fn step_profiled(
        &mut self,
        input: InputState,
        clock: &mut dyn FnMut() -> f64,
    ) -> (Result<()>, TickProfile) {
        let (result, profile) = self.step_with(input, Some(clock));
        (result, profile.unwrap_or_default())
    }
    /// The one step body: the chunk-page check (and its error string) and the Scene/World match
    /// live here once.
    fn step_with(
        &mut self,
        input: InputState,
        clock: Option<&mut dyn FnMut() -> f64>,
    ) -> (Result<()>, Option<TickProfile>) {
        match engine_features::needs_chunk_pages(self.engine().world()) {
            Ok(false) => {}
            Ok(true) => {
                return (
                    Err("Native runtime requires page admission before stepping".into()),
                    None,
                );
            }
            Err(error) => return (Err(error), None),
        }
        match (self, clock) {
            (Self::Scene(s), None) => (s.engine_mut().step(input), None),
            (Self::Scene(s), Some(clock)) => {
                let (result, profile) = s.engine_mut().step_profiled(input, clock);
                (result, Some(profile))
            }
            (Self::World(w), None) => (w.step(input).map_err(|e| e.to_string()), None),
            (Self::World(w), Some(clock)) => {
                let (result, profile) = w.step_profiled(input, clock);
                (
                    result.map_err(|e| e.to_string()),
                    Some(profile.tick.unwrap_or_default()),
                )
            }
        }
    }
    pub fn chunk_page_candidate(
        &self,
        plan: &engine_features::ChunkPagePlan,
        pages: &std::collections::BTreeMap<String, String>,
    ) -> Result<Self> {
        match self {
            Self::Scene(s) => Ok(Self::Scene(Box::new(s.chunk_page_candidate(plan, pages)?))),
            Self::World(w) => Ok(Self::World(Box::new(
                w.chunk_page_candidate(plan, pages)
                    .map_err(|e| e.to_string())?,
            ))),
        }
    }
    /// The release validation policy (`docs/validation-policy.md`). Scene runtimes only:
    /// world sessions run `Full` (F5), so they accept only `Full`.
    pub fn set_validation_policy(&mut self, policy: ValidationPolicy) -> Result<()> {
        match self {
            Self::Scene(s) => s.engine_mut().set_validation_policy(policy),
            Self::World(_) if policy == ValidationPolicy::Full => Ok(()),
            Self::World(_) => Err("World sessions run full validation only".into()),
        }
    }
    pub fn validation_receipt(&self) -> ValidationReceipt {
        self.engine().validation_receipt()
    }
    /// F7: complete-world validation before a save; a failure faults the session. World
    /// sessions validate every step already.
    pub fn validate_full(&mut self) -> Result<()> {
        match self {
            Self::Scene(s) => s.engine_mut().validate_full().map(|_| ()),
            Self::World(_) => Ok(()),
        }
    }
    pub fn paused(&self) -> bool {
        self.engine().player_controls().is_some_and(|c| c.paused)
    }
    pub fn pause(&mut self, value: bool) -> Result<()> {
        // The host can suspend a legacy application without changing its
        // catalog. Registered controls remain the sole simulation pause owner.
        if self.engine().player_controls().is_none() {
            return Ok(());
        }
        match self {
            Self::Scene(s) => s.engine_mut().set_player_paused(value),
            Self::World(w) => w.set_player_paused(value).map_err(|e| e.to_string()),
        }
    }
    pub fn save(&self) -> Result<Value> {
        match self {
            Self::Scene(s) => serde_json::to_value(s.save_game("Quick save")?),
            Self::World(w) => {
                serde_json::to_value(w.save_game("Quick save").map_err(|e| e.to_string())?)
            }
        }
        .map_err(|e| e.to_string())
    }
    pub fn restored(&self, save: Value) -> Result<Self> {
        match self {
            Self::Scene(s) => Ok(Self::Scene(Box::new(s.saved_candidate(
                serde_json::from_value(save).map_err(|e| e.to_string())?,
            )?))),
            Self::World(w) => Ok(Self::World(Box::new(
                w.saved_candidate(serde_json::from_value(save).map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?,
            ))),
        }
    }
    pub fn observation(&self) -> Result<Value> {
        // Match the browser's typed JSON serialization. to_value/json! widens
        // f32 presentation fields first (0.65 becomes 0.6499999761581421), which
        // falsely reports native/Wasm divergence despite identical float bits.
        fn transport(value: &impl serde::Serialize) -> Result<Value> {
            serde_json::from_str(&serde_json::to_string(value).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())
        }
        Ok(json!({
            "checkpoint":transport(&self.engine().checkpoint()?)?,
            "snapshot":transport(&self.engine().snapshot()?)?,
            "session":match self {Self::Scene(_)=>Value::Null,Self::World(world)=>transport(&world.snapshot()?)?}
        }))
    }

    pub fn write_slot(&self, store: &SaveStore, app_id: &str) -> Result<()> {
        store.execute(self.slot_put(app_id)?)?;
        Ok(())
    }
    /// The quick-slot put with the save already serialized: the engine thread builds it, and
    /// any thread may execute it against the store.
    pub fn slot_put(&self, app_id: &str) -> Result<StorageRequest> {
        let save = self.save()?;
        let mut item = json!({
            "id": self.quick_slot_id(app_id),
            "slot": "quick",
            "label": save["label"],
            "format": save["format"],
            "tick": save["checkpoint"]["tick"],
            "build": save["checkpoint"]["catalog_hash"],
            "updated_at": format!("tick-{}", self.engine().tick()),
            "json": serde_json::to_string(&save).map_err(|e| e.to_string())?,
        });
        if save["format"] == "engine-session-save" {
            for field in ["world_id", "active_scene", "session_tick"] {
                item[field] = save[field].clone();
            }
        }
        Ok(StorageRequest::Put {
            item,
            expected_revision: SlotRevisionGuard::Unchecked,
        })
    }
    /// A missing slot is a fresh launch; a corrupt/incompatible slot is an error.
    /// Never overwrite an unreadable checkpoint by silently starting over.
    pub fn restore_slot(&self, store: &SaveStore, app_id: &str) -> Result<Option<Self>> {
        let item = store.execute(StorageRequest::Get {
            id: self.quick_slot_id(app_id),
        })?;
        if item.is_null() {
            return Ok(None);
        }
        let text = item["json"].as_str().ok_or("Invalid quick save record")?;
        self.restored(serde_json::from_str(text).map_err(|e| e.to_string())?)
            .map(Some)
    }

    pub fn read_slot(&self, store: &SaveStore, app_id: &str) -> Result<Self> {
        let item = store.execute(StorageRequest::Get {
            id: self.quick_slot_id(app_id),
        })?;
        let text = item["json"].as_str().ok_or("No quick save exists")?;
        self.restored(serde_json::from_str(text).map_err(|e| e.to_string())?)
    }

    fn quick_slot_id(&self, app_id: &str) -> String {
        // Match the WebView player's scene/world namespace so changing the
        // presentation backend does not orphan an application's quick save.
        let namespace = match self {
            Self::Scene(scene) => scene.engine().world().scene_id().to_owned(),
            Self::World(world) => format!("world:{}", world.world_id()),
        };
        format!("desktop:{app_id}:{namespace}:quick")
    }
}
