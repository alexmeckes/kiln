//! The host owns devices; all game state and save validation stay in engine_runtime.
use super::{
    coop::{CoopJoinConfig, CoopStats, NativeCoopSession, NonBlockingTcpTransport},
    udp_coop::{NativeUdpCoopSession, UdpCoopJoinConfig, UdpCoopStats},
};
use crate::{Result, SaveStore, SlotRevisionGuard, StorageRequest, VerifiedPackage};
use engine_core::{Engine, InputState, TickProfile, ValidationPolicy, ValidationReceipt};
use engine_runtime::{
    Simulation,
    presentation::PresentationHistory,
    session::{WorldBundle, WorldSession},
};
use serde_json::{Value, json};

pub enum PlayerRuntime {
    Scene(Box<Simulation>),
    World(Box<WorldSession>),
    Coop(Box<NativeCoopSession<NonBlockingTcpTransport>>),
    UdpCoop(Box<NativeUdpCoopSession>),
}
impl PlayerRuntime {
    pub fn from_package(package: &VerifiedPackage) -> Result<Self> {
        Self::from_package_seeded(package, 1)
    }
    /// `from_package` with an explicit simulation seed (the lab's headless profile takes the
    /// seed of the desktop run it must match).
    pub fn from_package_seeded(package: &VerifiedPackage, seed: u64) -> Result<Self> {
        let manifest = content_manifest(package)?;
        let read_rig = |id: &str| {
            package
                .read_payload(&format!("assets/{id}.krig"))
                .or_else(|_| package.read_payload(&format!("assets/{id}.rig")))
                .map(|bytes| bytes.to_vec())
        };
        let runtime = if manifest["entry_kind"] == "world" {
            let mut bundle: WorldBundle =
                serde_json::from_slice(package.file("world.json")?).map_err(|e| e.to_string())?;
            for scene in bundle.scenes.values_mut() {
                engine_features::rig::hydrate_scene_rig_clips(scene, read_rig)?;
            }
            Self::World(Box::new(
                WorldSession::new(bundle, seed).map_err(|e| e.to_string())?,
            ))
        } else {
            let mut scene = engine_runtime::parse_scene(
                std::str::from_utf8(package.file("scene.json")?).map_err(|e| e.to_string())?,
            )
            .map_err(|d| serde_json::to_string(&d).unwrap_or_else(|_| "Invalid scene".into()))?;
            engine_features::rig::hydrate_scene_rig_clips(&mut scene, read_rig)?;
            Self::Scene(Box::new(Simulation::new(scene, seed)?))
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
        let mut scene = engine_runtime::parse_scene(
            std::str::from_utf8(package.file("scene.json")?).map_err(|e| e.to_string())?,
        )
        .map_err(|d| serde_json::to_string(&d).unwrap_or_else(|_| "Invalid scene".into()))?;
        engine_features::rig::hydrate_scene_rig_clips(&mut scene, |id| {
            package
                .read_payload(&format!("assets/{id}.krig"))
                .or_else(|_| package.read_payload(&format!("assets/{id}.rig")))
                .map(|bytes| bytes.to_vec())
        })?;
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
    /// Connect a single-scene runtime to a live authoritative native co-op host.
    /// Full-checkpoint co-op does not support `WorldSession` travel packages.
    pub fn into_coop(mut self, config: CoopJoinConfig) -> Result<Self> {
        self.set_validation_policy(ValidationPolicy::Full)?;
        match self {
            Self::Scene(sim) => Ok(Self::Coop(Box::new(NativeCoopSession::connect_tcp(
                config, *sim,
            )?))),
            Self::World(_) => Err(
                "Native co-op requires a single scene package; WorldSession travel is not supported in full-checkpoint co-op"
                    .into(),
            ),
            Self::Coop(_) | Self::UdpCoop(_) => {
                Err("Runtime is already connected to a co-op session".into())
            }
        }
    }
    /// Connect a single-scene runtime to a live UDP + deterministic rollback co-op session.
    pub fn into_udp_coop(mut self, config: UdpCoopJoinConfig) -> Result<Self> {
        self.set_validation_policy(ValidationPolicy::Full)?;
        match self {
            Self::Scene(sim) => Ok(Self::UdpCoop(Box::new(NativeUdpCoopSession::connect(
                config, *sim,
            )?))),
            Self::World(_) => Err(
                "Native UDP co-op requires a single scene package; WorldSession travel is not supported in UDP rollback co-op"
                    .into(),
            ),
            Self::Coop(_) | Self::UdpCoop(_) => {
                Err("Runtime is already connected to a co-op session".into())
            }
        }
    }
    pub fn is_coop(&self) -> bool {
        matches!(self, Self::Coop(_) | Self::UdpCoop(_))
    }
    pub fn coop_peer(&self) -> Option<&str> {
        match self {
            Self::Coop(session) => Some(session.stats().peer.as_str()),
            Self::UdpCoop(session) => Some(session.stats().peer.as_str()),
            _ => None,
        }
    }
    pub fn coop_stats(&self) -> Option<&CoopStats> {
        match self {
            Self::Coop(session) => Some(session.stats()),
            _ => None,
        }
    }
    pub fn coop_scene_reloads(&self) -> u64 {
        self.coop_stats().map_or(0, |stats| stats.scene_reloads)
    }
    pub fn poll_coop(&mut self) -> Result<Option<engine_runtime::network::PredictionReport>> {
        match self {
            Self::Coop(session) => session.poll_authoritative().map(Some),
            _ => Ok(None),
        }
    }
    pub fn udp_coop_stats(&self) -> Option<&UdpCoopStats> {
        match self {
            Self::UdpCoop(session) => Some(session.stats()),
            _ => None,
        }
    }
    pub fn coop_presentation(&self) -> Option<&PresentationHistory> {
        match self {
            Self::Coop(session) => Some(session.presentation()),
            Self::UdpCoop(session) => Some(session.presentation()),
            _ => None,
        }
    }
    pub fn set_coop_render_elapsed(&mut self, seconds: f32) -> Result<()> {
        match self {
            Self::Coop(session) => session.set_render_elapsed(seconds),
            Self::UdpCoop(session) => session.set_render_elapsed(seconds),
            _ => Ok(()),
        }
    }
    pub fn disconnect_coop(&mut self) -> Result<()> {
        match self {
            Self::Coop(session) => session.disconnect(),
            Self::UdpCoop(session) => session.disconnect(),
            _ => Ok(()),
        }
    }
    /// Build a validated single-scene hot-reload candidate preserving the active
    /// simulation's seed and validation policy. Never mutates `self` on failure.
    pub fn hot_reload_candidate(&self, scene: engine_model::Scene) -> Result<Self> {
        let Self::Scene(active) = self else {
            return Err(
                "Live scene hot-reload requires a single offline Scene runtime (not World or Co-op)"
                    .into(),
            );
        };
        let seed = active.engine().seed();
        let policy = active.engine().validation_policy();
        let mut candidate = Simulation::new(scene, seed)?;
        if engine_core::canonical_hash(&active.engine().catalog())?
            != engine_core::canonical_hash(&candidate.engine().catalog())?
        {
            return Err("Hot-reload scene catalog disagrees with the running application".into());
        }
        candidate.engine_mut().set_validation_policy(policy)?;
        crate::native_ui::NativeUi::validate(candidate.engine().world())?;
        crate::native_input::NativeInput::validate(candidate.engine().world())?;
        Ok(Self::Scene(Box::new(candidate)))
    }
    /// The durable progress envelope of the current state (`docs/progress-saves.md`).
    #[cfg(feature = "mobile")]
    pub fn capture_progress(&self, label: &str) -> Result<engine_runtime::progress::ProgressSave> {
        match self {
            Self::Scene(s) => s.capture_progress(label).map_err(|e| e.to_string()),
            Self::World(w) => w.capture_progress(label).map_err(|e| e.to_string()),
            Self::Coop(_) | Self::UdpCoop(_) => Err(
                "Offline progress saves are disabled during an authoritative co-op session".into(),
            ),
        }
    }
    pub fn engine(&self) -> &Engine {
        match self {
            Self::Scene(s) => s.engine(),
            Self::World(w) => w.active().engine(),
            Self::Coop(session) => session.simulation().engine(),
            Self::UdpCoop(session) => session.simulation().engine(),
        }
    }
    pub fn step(&mut self, input: InputState) -> Result<()> {
        self.step_with(input, None).0
    }
    /// Step while recording compact tick phase timings and O(1) dirty-write counters
    /// into `Engine::tick_timing_ring()` with zero heap allocations on steady-state scenes.
    pub fn step_timed(
        &mut self,
        input: &mut InputState,
        clock: &mut dyn FnMut() -> f64,
    ) -> Result<()> {
        match engine_features::needs_chunk_pages(self.engine().world()) {
            Ok(false) => {}
            Ok(true) => {
                return Err("Native runtime requires page admission before stepping".into());
            }
            Err(error) => return Err(error),
        }
        match self {
            Self::Scene(s) => s.engine_mut().step_timed_reusing_input(input, clock),
            Self::World(w) => w.step(std::mem::take(input)).map_err(|e| e.to_string()),
            Self::Coop(session) => session
                .step_actions(std::mem::take(&mut input.actions))
                .map(|_| ()),
            Self::UdpCoop(session) => session
                .step_actions(std::mem::take(&mut input.actions))
                .map(|_| ()),
        }
    }
    /// Zero-allocation summary of recent per-tick timings and dirty-write counts.
    pub fn tick_timing_summary(&self) -> engine_core::TickTimingSummary {
        self.engine().tick_timing_ring().summary()
    }
    /// `step` with a host-supplied monotonic clock (milliseconds): the same body, plus the tick's
    /// phase profile. Reads the clock and nothing else, so checkpoints are identical.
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
            (Self::Coop(session), clock) => {
                let result = session.step_actions(input.actions).map(|_| ());
                (result, clock.map(|_| TickProfile::default()))
            }
            (Self::UdpCoop(session), clock) => {
                let result = session.step_actions(input.actions).map(|_| ());
                (result, clock.map(|_| TickProfile::default()))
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
            Self::Coop(_) | Self::UdpCoop(_) => {
                return Err(
                    "Local chunk-page replacement is disabled during an authoritative co-op session"
                        .into(),
                );
            }
        };
        if matches!(candidate, Self::Scene(_)) {
            candidate.set_validation_policy(policy)?;
        }
        Ok(candidate)
    }
    /// Apply the build's default validation policy (`ValidationPolicy::for_build()`).
    pub fn apply_build_validation_policy(&mut self) -> Result<()> {
        if self.is_coop() {
            return Ok(());
        }
        self.set_validation_policy(ValidationPolicy::for_build())
    }
    /// Offline players own the policy. Network simulation always uses Full.
    pub fn set_validation_policy(&mut self, policy: ValidationPolicy) -> Result<()> {
        match self {
            Self::Scene(s) => s.engine_mut().set_validation_policy(policy),
            Self::World(w) => w.set_validation_policy(policy),
            Self::Coop(_) | Self::UdpCoop(_) if policy == ValidationPolicy::Full => Ok(()),
            Self::Coop(_) | Self::UdpCoop(_) => {
                Err("Authoritative co-op sessions run full validation only".into())
            }
        }
    }
    pub fn validation_receipt(&self) -> ValidationReceipt {
        self.engine().validation_receipt()
    }
    /// F7: complete-world validation before a save. A failure faults the session.
    pub fn validate_full(&mut self) -> Result<()> {
        match self {
            Self::Scene(s) => s.engine_mut().validate_full().map(|_| ()),
            Self::World(w) => w.validate_full().map(|_| ()).map_err(|e| e.to_string()),
            Self::Coop(_) | Self::UdpCoop(_) => Ok(()),
        }
    }
    pub fn paused(&self) -> bool {
        if self.is_coop() {
            return false;
        }
        self.engine().player_controls().is_some_and(|c| c.paused)
    }
    pub fn pause(&mut self, value: bool) -> Result<()> {
        if self.is_coop() {
            return Err("Local pause is disabled during an authoritative co-op session".into());
        }
        // The host can suspend a legacy application without changing its
        // catalog. Registered controls remain the sole simulation pause owner.
        if self.engine().player_controls().is_none() {
            return Ok(());
        }
        match self {
            Self::Scene(s) => s.engine_mut().set_player_paused(value),
            Self::World(w) => w.set_player_paused(value).map_err(|e| e.to_string()),
            Self::Coop(_) | Self::UdpCoop(_) => unreachable!(),
        }
    }
    pub fn save(&self) -> Result<Value> {
        match self {
            Self::Scene(s) => serde_json::to_value(s.save_game("Quick save")?),
            Self::World(w) => {
                serde_json::to_value(w.save_game("Quick save").map_err(|e| e.to_string())?)
            }
            Self::Coop(_) | Self::UdpCoop(_) => {
                return Err(
                    "Offline saves are disabled during an authoritative co-op session".into(),
                );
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
            Self::Coop(_) | Self::UdpCoop(_) => {
                return Err(
                    "Offline save loading is disabled during an authoritative co-op session".into(),
                );
            }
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
            "session":match self {
                Self::Scene(_) => Value::Null,
                Self::World(world) => transport(&world.snapshot()?)?,
                Self::Coop(session) => transport(session.stats())?,
                Self::UdpCoop(session) => transport(session.stats())?,
            }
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
    /// Capture the quick slot on the engine thread: a scene save as its text, a world save typed.
    /// `SlotSave::into_put` may run on any thread.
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
            Self::Scene(s) => QuickSave::Scene {
                json: s.save_game_json(clean_label)?,
                label: clean_label.to_owned(),
                build: s.engine().catalog_hash().to_owned(),
            },
            Self::World(w) => QuickSave::World(Box::new(
                w.save_game(clean_label).map_err(|e| e.to_string())?,
            )),
            Self::Coop(_) | Self::UdpCoop(_) => {
                return Err(
                    "Offline saves are disabled during an authoritative co-op session".into(),
                );
            }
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
        if self.is_coop() {
            return Err(
                "Offline save loading is disabled during an authoritative co-op session".into(),
            );
        }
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
        if self.is_coop() {
            return Err(
                "Offline save loading is disabled during an authoritative co-op session".into(),
            );
        }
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
            Self::Coop(_) | Self::UdpCoop(_) => {
                return Err(
                    "Offline save slots are disabled during an authoritative co-op session".into(),
                );
            }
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
    Scene {
        json: String,
        label: String,
        build: String,
    },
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

/// A slot save captured from the world: a scene save is already text, a world save is not.
pub struct SlotSave {
    id: String,
    slot: String,
    tick: u64,
    save: QuickSave,
}
impl SlotSave {
    /// The slot put for the store. It serializes a world save, so it belongs off the engine
    /// thread; a scene save's text moves in as it is.
    pub fn into_put(self) -> Result<StorageRequest> {
        let save = match self.save {
            QuickSave::Scene { json, label, build } => {
                let mut item = json!({
                    "id": self.id,
                    "slot": self.slot,
                    "label": label,
                    "format": "engine-save",
                    "tick": self.tick,
                    "build": build,
                    "updated_at": format!("tick-{}", self.tick),
                });
                // Moved in: `json!` would copy the text.
                item["json"] = Value::String(json);
                return Ok(StorageRequest::Put {
                    item,
                    expected_revision: SlotRevisionGuard::Unchecked,
                });
            }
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

    #[test]
    fn world_player_keeps_policy_and_rejects_invalid_quick_and_named_saves() {
        let bundle: WorldBundle = serde_json::from_str(include_str!(
            "../../../../scripts/fixtures/resource-loading.json"
        ))
        .unwrap();
        let mut builder = engine_core::EngineBuilder::new();
        builder.add_plugin(engine_features::FeaturesPlugin).unwrap();
        builder.add_restore_validator(|world| {
            if world.tick() == 1 {
                Err("invalid player state".into())
            } else {
                Ok(())
            }
        });
        let world = WorldSession::from_builder(bundle, 1, builder).unwrap();
        let mut runtime = PlayerRuntime::World(Box::new(world));
        runtime.apply_build_validation_policy().unwrap();
        assert_eq!(
            runtime.engine().validation_policy(),
            ValidationPolicy::for_build()
        );
        let periodic = ValidationPolicy::Periodic { every: 300 };
        runtime.set_validation_policy(periodic).unwrap();
        let app = "com.example.world";
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap().join("saves");
        let store = SaveStore::open(&root, app).unwrap();
        runtime.write_slot(&store, app).unwrap();
        runtime.step(InputState::default()).unwrap();
        assert!(runtime.save().is_err());
        assert!(runtime.write_slot(&store, app).is_err());
        assert!(
            runtime
                .write_named_slot(&store, app, "auto", "Auto")
                .is_err()
        );
        assert!(runtime.validate_full().is_err());
        assert!(runtime.step(InputState::default()).is_err());
        assert!(runtime.read_named_slot(&store, app, "auto").is_err());
        let recovered = runtime.read_slot(&store, app).unwrap();
        assert_eq!(recovered.engine().validation_policy(), periodic);
        assert_eq!(recovered.engine().tick(), 0);
    }

    #[test]
    fn coop_runtime_steps_rejects_offline_mutations_and_disconnects_against_live_host() {
        use engine_core::{EngineBuilder, SystemDescriptor, Transform};
        use engine_runtime::network::{
            NETWORK_INPUTS, NETWORK_OWNER, NetworkPlugin, NetworkServer, owned_action,
            transport::{NativeNetworkHost, NativeTransportConfig},
        };
        use std::collections::BTreeMap;
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        use std::thread;

        let entity_id = "c00b0000-0000-4000-8000-000000000011";
        let scene: engine_model::Scene = serde_json::from_value(json!({
            "schema_version": 1,
            "id": "c00b0000-0000-4000-8000-000000000010",
            "label": "Runtime Co-op Test",
            "entities": {
                entity_id: {
                    "label": "Alice",
                    "components": {
                        "engine.transform3d@1": Transform::default(),
                        NETWORK_OWNER: { "peer": "alice" }
                    }
                }
            }
        }))
        .unwrap();

        let make_sim = || {
            let mut builder = EngineBuilder::new();
            builder
                .set_application_identity(
                    &engine_core::canonical_hash(&"desktop-runtime-coop-v1").unwrap(),
                )
                .unwrap();
            builder.add_plugin(NetworkPlugin).unwrap();
            builder
                .register_action("move_x", "Horizontal motion", -1.0, 1.0)
                .unwrap();
            builder
                .add_system(
                    SystemDescriptor::new("test.runtime_coop_motion")
                        .reads(NETWORK_INPUTS)
                        .reads(NETWORK_OWNER)
                        .writes("engine.transform3d@1"),
                    |world, ctx| {
                        for id in world.query::<engine_runtime::network::NetworkOwner>() {
                            let dx = owned_action(world, &id, "move_x");
                            world
                                .get_mut::<Transform>(&id)
                                .ok_or("Missing entity transform")?
                                .translation[0] += dx * ctx.dt * 6.0;
                        }
                        Ok(())
                    },
                )
                .unwrap();
            Simulation::from_builder(builder, scene.clone(), 9).unwrap()
        };

        let secret = "runtime-coop-secret-alice-0000000000000000";
        let tickets = BTreeMap::from([("alice".into(), secret.to_owned())]);
        let network = NetworkServer::new(make_sim(), "runtime-coop-1".into(), tickets).unwrap();
        let host = NativeNetworkHost::bind(
            network,
            scene.clone(),
            9,
            NativeTransportConfig::new("127.0.0.1:0".parse().unwrap()),
        )
        .unwrap();
        let addr = host.local_addr();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = Arc::clone(&stop);
        let server_thread = thread::spawn(move || host.serve_until(stop_thread));

        let cfg = CoopJoinConfig::new(addr, "alice".into(), secret.to_owned(), 2).unwrap();
        let mut offline = PlayerRuntime::Scene(Box::new(make_sim()));
        offline
            .set_validation_policy(ValidationPolicy::Periodic { every: 300 })
            .unwrap();
        let mut runtime = offline.into_coop(cfg).unwrap();
        assert_eq!(runtime.engine().validation_policy(), ValidationPolicy::Full);
        assert!(runtime.is_coop());
        assert!(!runtime.paused());
        assert!(runtime.coop_presentation().is_some());
        assert_eq!(runtime.coop_stats().unwrap().peer, "alice");
        assert!(runtime.coop_stats().unwrap().connected);

        // Step live actions over TCP against NativeNetworkHost
        for _ in 0..6 {
            runtime
                .step(InputState {
                    actions: BTreeMap::from([("move_x".into(), 1.0)]),
                    messages: Vec::new(),
                })
                .unwrap();
            thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(runtime.engine().tick() > 0);
        runtime.set_coop_render_elapsed(0.016).unwrap();

        // Observation succeeds and never leaks private invitation ticket
        let obs = runtime.observation().unwrap();
        let obs_json = serde_json::to_string(&obs).unwrap();
        assert!(!obs_json.contains(secret));
        assert_eq!(obs["session"]["peer"], "alice");

        // All offline save/load/pause/policy mutations are cleanly rejected while connected
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap().join("saves");
        let app_id = "com.example.coop-runtime";
        let store = SaveStore::open(&root, app_id).unwrap();
        assert!(runtime.save().is_err());
        assert!(runtime.restored(json!({})).is_err());
        assert!(runtime.slot_save(app_id).is_err());
        assert!(runtime.write_slot(&store, app_id).is_err());
        assert!(
            runtime
                .write_named_slot(&store, app_id, "autosave", "Auto")
                .is_err()
        );
        assert!(runtime.read_slot(&store, app_id).is_err());
        assert!(runtime.restore_slot(&store, app_id).is_err());
        assert!(runtime.pause(true).is_err());
        assert!(
            runtime
                .set_validation_policy(ValidationPolicy::Periodic { every: 60 })
                .is_err()
        );
        assert!(
            runtime
                .set_validation_policy(ValidationPolicy::Full)
                .is_ok()
        );

        // Clean idempotent disconnect + shutdown
        runtime.disconnect_coop().unwrap();
        assert!(!runtime.coop_stats().unwrap().connected);
        runtime.disconnect_coop().unwrap();
        stop.store(true, Ordering::Relaxed);
        server_thread.join().unwrap().unwrap();
    }
}
