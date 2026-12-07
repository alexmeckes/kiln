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
        let manifest = content_manifest(package)?;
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
        runtime.check_catalog(&manifest)?;
        Ok(runtime)
    }
    /// The mobile restore matrix step 2: a fresh entry of the packaged scene seeded from a
    /// durable progress save. `progress::prepare` runs the contract's migrations; the candidate
    /// is admitted only with that preparation's hash. Scene packages only (the mobile host
    /// rejects world sessions).
    #[cfg(feature = "mobile")]
    pub fn from_progress(
        package: &VerifiedPackage,
        save: engine_runtime::progress::ProgressSave,
    ) -> Result<(Self, engine_runtime::progress::ProgressPreparation)> {
        use engine_runtime::progress;
        let manifest = content_manifest(package)?;
        if manifest["entry_kind"] != "scene" {
            return Err("Progress restore supports scene packages only".into());
        }
        let preparation = progress::prepare(save.clone()).map_err(|e| e.to_string())?;
        let scene = engine_runtime::parse_scene(
            std::str::from_utf8(package.file("scene.json")?).map_err(|e| e.to_string())?,
        )
        .map_err(|d| serde_json::to_string(&d).unwrap_or_else(|_| "Invalid scene".into()))?;
        let simulation = progress::candidate_scene(scene, save, &preparation.preparation_hash)
            .map_err(|e| e.to_string())?;
        let runtime = Self::Scene(Box::new(simulation));
        runtime.check_catalog(&manifest)?;
        Ok((runtime, preparation))
    }
    /// A native executable is linked to precisely one factory. Never use the
    /// bundled fallback for a custom project merely because its JSON parses.
    fn check_catalog(&self, manifest: &Value) -> Result<()> {
        let expected = &manifest["game_module_bindings"]["catalog"];
        if engine_core::canonical_hash(expected)?
            != engine_core::canonical_hash(&self.engine().catalog())?
        {
            return Err(
                "Native application catalog does not match the exported game factory".into(),
            );
        }
        Ok(())
    }
    /// The durable progress envelope of the current state (`docs/progress-saves.md`).
    #[cfg(feature = "mobile")]
    pub fn capture_progress(&self, label: &str) -> Result<engine_runtime::progress::ProgressSave> {
        match self {
            Self::Scene(s) => s.capture_progress(label),
            Self::World(w) => w.capture_progress(label),
        }
        .map_err(|e| e.to_string())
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
        let policy = self.engine().validation_policy();
        let mut candidate = match self {
            Self::Scene(s) => Self::Scene(Box::new(s.chunk_page_candidate(plan, pages)?)),
            Self::World(w) => Self::World(Box::new(
                w.chunk_page_candidate(plan, pages)
                    .map_err(|e| e.to_string())?,
            )),
        };
        if matches!(candidate, Self::Scene(_)) {
            candidate.set_validation_policy(policy)?;
        }
        Ok(candidate)
    }
    /// Apply the build's default validation policy (`ValidationPolicy::for_build()`).
    /// Scene runtimes use `Periodic` in release builds and `Full` in debug builds;
    /// world sessions stay on `Full` (F5).
    pub fn apply_build_validation_policy(&mut self) -> Result<()> {
        if matches!(self, Self::Scene(_)) {
            self.set_validation_policy(ValidationPolicy::for_build())?;
        }
        Ok(())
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
        let policy = self.engine().validation_policy();
        let mut candidate = match self {
            Self::Scene(s) => Self::Scene(Box::new(
                s.saved_candidate(serde_json::from_value(save).map_err(|e| e.to_string())?)?,
            )),
            Self::World(w) => Self::World(Box::new(
                w.saved_candidate(serde_json::from_value(save).map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?,
            )),
        };
        if matches!(candidate, Self::Scene(_)) {
            candidate.set_validation_policy(policy)?;
        }
        Ok(candidate)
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
        store.execute(self.slot_save(app_id)?.into_put()?)?;
        Ok(())
    }
    /// Run full-world validation (F7) and atomically save the current state to a named slot.
    pub fn write_named_slot(
        &mut self,
        store: &SaveStore,
        app_id: &str,
        slot: &str,
        label: &str,
    ) -> Result<()> {
        validate_slot_name(slot)?;
        self.validate_full()?;
        store.execute(self.slot_save_named(app_id, slot, label)?.into_put()?)?;
        Ok(())
    }
    /// Capture the quick slot on the engine thread: the typed save and its slot identity only.
    /// Serialization (`SlotSave::into_put`) may run on any thread.
    pub fn slot_save(&self, app_id: &str) -> Result<SlotSave> {
        self.slot_save_named(app_id, "quick", "Quick save")
    }
    /// Capture a named exact checkpoint slot on the engine thread.
    pub fn slot_save_named(&self, app_id: &str, slot: &str, label: &str) -> Result<SlotSave> {
        validate_slot_name(slot)?;
        let clean_label = if label.is_empty() || label.len() > 64 {
            return Err("Save label must be 1..64 bytes".into());
        } else {
            label
        };
        let save = match self {
            Self::Scene(s) => QuickSave::Scene(Box::new(s.save_game(clean_label)?)),
            Self::World(w) => QuickSave::World(Box::new(
                w.save_game(clean_label).map_err(|e| e.to_string())?,
            )),
        };
        Ok(SlotSave {
            id: self.named_slot_id(app_id, slot)?,
            slot: slot.to_owned(),
            tick: self.engine().tick(),
            save,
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
        self.read_named_slot(store, app_id, "quick")
    }

    pub fn read_named_slot(&self, store: &SaveStore, app_id: &str, slot: &str) -> Result<Self> {
        let item = store.execute(StorageRequest::Get {
            id: self.named_slot_id(app_id, slot)?,
        })?;
        let text = item["json"]
            .as_str()
            .ok_or_else(|| format!("No save exists in slot '{slot}'"))?;
        self.restored(serde_json::from_str(text).map_err(|e| e.to_string())?)
    }

    pub(crate) fn quick_slot_id(&self, app_id: &str) -> String {
        self.named_slot_id(app_id, "quick")
            .expect("built-in 'quick' slot name is always valid")
    }

    pub(crate) fn named_slot_id(&self, app_id: &str, slot: &str) -> Result<String> {
        validate_slot_name(slot)?;
        // Match the WebView player's scene/world namespace so changing the
        // presentation backend does not orphan an application's saves.
        let namespace = match self {
            Self::Scene(scene) => scene.engine().world().scene_id().to_owned(),
            Self::World(world) => format!("world:{}", world.world_id()),
        };
        Ok(format!("desktop:{app_id}:{namespace}:{slot}"))
    }
}

/// The store id of a durable progress slot (`auto` or `previous`); the store requires the
/// `progress:{game_id}:{slot}` namespace for progress envelopes.
#[cfg(feature = "mobile")]
pub(crate) fn progress_slot_id(app_id: &str, game_id: &str, slot: &str) -> String {
    format!("desktop:{app_id}:progress:{game_id}:{slot}")
}

/// The export manifest of a native content package, checked for its binding.
fn content_manifest(package: &VerifiedPackage) -> Result<Value> {
    let manifest = engine_model::parse_unique_json(
        std::str::from_utf8(package.file("export-manifest.json")?).map_err(|e| e.to_string())?,
        8 * 1024 * 1024,
    )?;
    if manifest["format_version"] != 1
        || manifest["package_kind"] != "native_content"
        || !matches!(manifest["entry_kind"].as_str(), Some("scene" | "world"))
        || !manifest["game_module_bindings"]["catalog"].is_object()
    {
        return Err("Invalid native content manifest or application binding".into());
    }
    Ok(manifest)
}

enum QuickSave {
    Scene(Box<engine_runtime::SaveGame>),
    World(Box<engine_runtime::session::SessionSave>),
}

/// Validate a desktop checkpoint slot name (`1..=64` ASCII `[A-Za-z0-9_-]`).
pub fn validate_slot_name(slot: &str) -> Result<()> {
    if slot.is_empty()
        || slot.len() > 64
        || !slot
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    {
        return Err(format!(
            "Invalid save slot '{slot}': expected 1..64 ASCII [A-Za-z0-9_-]"
        ));
    }
    Ok(())
}

/// A slot save captured from the world, not yet serialized.
pub struct SlotSave {
    id: String,
    slot: String,
    tick: u64,
    save: QuickSave,
}
impl SlotSave {
    /// The slot put for the store; builds the JSON, so it belongs off the engine thread.
    pub fn into_put(self) -> Result<StorageRequest> {
        let save = match &self.save {
            QuickSave::Scene(save) => serde_json::to_value(save),
            QuickSave::World(save) => serde_json::to_value(save),
        }
        .map_err(|e| e.to_string())?;
        let mut item = json!({
            "id": self.id,
            "slot": self.slot,
            "label": save["label"],
            "format": save["format"],
            "tick": save["checkpoint"]["tick"],
            "build": save["checkpoint"]["catalog_hash"],
            "updated_at": format!("tick-{}", self.tick),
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
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_scene_runtime() -> PlayerRuntime {
        let scene = json!({
            "schema_version": 1,
            "id": "00000000-0000-4000-8000-000000000001",
            "label": "Policy Test",
            "entities": {}
        });
        let sim = Simulation::from_json(&scene.to_string(), 1, false).expect("valid scene");
        PlayerRuntime::Scene(Box::new(sim))
    }

    #[test]
    fn apply_build_validation_policy_and_restored_preserve_scene_policy() {
        let mut runtime = sample_scene_runtime();
        assert_eq!(runtime.engine().validation_policy(), ValidationPolicy::Full);

        runtime
            .apply_build_validation_policy()
            .expect("apply build policy");
        assert_eq!(
            runtime.engine().validation_policy(),
            ValidationPolicy::for_build()
        );

        let periodic = ValidationPolicy::Periodic { every: 300 };
        runtime
            .set_validation_policy(periodic)
            .expect("periodic scene policy");
        assert_eq!(runtime.engine().validation_policy(), periodic);

        let save = runtime.save().expect("save scene");
        let restored = runtime.restored(save).expect("restore scene");
        assert_eq!(restored.engine().validation_policy(), periodic);
    }
}
