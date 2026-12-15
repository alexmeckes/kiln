//! Transport-independent named-input execution and state assertions.
use crate::{CliError, project::Project, store::SceneStore, wire_value};
use engine_core::{InputState, ValidationPolicy};
use engine_runtime::Simulation;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;

pub(crate) mod device;
mod numeric;
pub(crate) mod platform;
mod preparation;
pub(crate) mod response;
mod ui;
pub use numeric::NumericMode;
pub use platform::PlatformScenario;
pub use response::ScenarioResponse;
pub(crate) use response::compact_result;
pub use ui::UiObservation;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ScenarioRequest {
    pub path: String,
    #[serde(default)]
    pub mode: ScenarioMode,
    pub ticks: u32,
    #[serde(default = "default_seed")]
    pub seed: u64,
    #[serde(default, deserialize_with = "deserialize_actions")]
    pub actions: Vec<InputState>,
    /// Complete physical observations, mapped against the live world each tick.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "device::deserialize",
        serialize_with = "device::serialize"
    )]
    pub device_inputs: Option<Vec<engine_features::InputSample>>,
    pub assertions: Vec<Assertion>,
    /// Immutable live layout queries at input-frame boundaries, after controls.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ui_observations: Vec<UiObservation>,
    /// Input-frame boundary for an exact JSON save/restore continuation proof.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint_at: Option<u32>,
    /// Opt-in browser recording. Exact checkpoints retain normal compatibility guards.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playtest: Option<PlaytestScenario>,
    /// The mock platform host around every input frame. The result carries the resolved
    /// tape; assertions, continuation and parity run on it (`docs/scenario-inputs.md`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<PlatformScenario>,
    /// Output selection never changes execution, assertions or continuation checks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response: Option<ScenarioResponse>,
}

/// Validate structural/wire bounds of a scenario `InputState` without
/// hardcoding `[-1, 1]` on action values, so registered custom action ranges
/// (e.g. `[0.0, 2048.0]`) are validated by `Engine::step` against the game's
/// action registry rather than rejected prematurely during scenario admission.
fn validate_scenario_input_state(state: &InputState) -> Result<(), String> {
    if state.messages.len() > 32 {
        return Err("Input admits at most 32 ordered messages per tick".into());
    }
    let mut bytes = 0usize;
    for message in &state.messages {
        if message.channel.is_empty()
            || message.channel.len() > 96
            || message.channel.chars().any(char::is_control)
            || !engine_model::is_canonical_uuid(&message.entity)
        {
            return Err("Input messages need bounded channels and canonical entity UUIDs".into());
        }
        engine_core::canonical_hash(&message.payload)?;
        bytes += crate::store::json_byte_len(&message.payload).map_err(|e| e.message)?;
        if bytes > 64 * 1024 {
            return Err("Input message payloads exceed 64 KiB".into());
        }
    }
    if state.actions.len() > 128
        || state
            .actions
            .iter()
            .any(|(k, v)| k.is_empty() || k.len() > 96 || !v.is_finite())
    {
        return Err(
            "Input actions must have non-empty names (<= 96 bytes) and finite values; at most 128 named actions.".into(),
        );
    }
    if crate::store::json_byte_len(state).map_err(|e| e.message)? > 64 * 1024 {
        return Err("Input envelope exceeds 64 KiB".into());
    }
    Ok(())
}

/// Expand compact holds once at admission. Messages are boundary events, so a
/// held frame delivers them only on its first tick, exactly like Engine::advance.
fn deserialize_actions<'de, D: Deserializer<'de>>(input: D) -> Result<Vec<InputState>, D::Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Frame {
        actions: std::collections::BTreeMap<String, f32>,
        #[serde(default)]
        messages: Vec<engine_core::InputMessage>,
        #[serde(default = "one")]
        hold: u32,
    }
    fn one() -> u32 {
        1
    }
    let frames = Vec::<Frame>::deserialize(input)?;
    let mut result = Vec::new();
    let mut bytes = 0usize;
    for frame in frames {
        if frame.hold == 0 || frame.hold > 100_000 || result.len() + frame.hold as usize > 100_000 {
            return Err(serde::de::Error::custom(
                "Input holds must expand to at most 100000 frames; each hold must be positive",
            ));
        }
        let mut state = InputState {
            actions: frame.actions,
            messages: frame.messages,
        };
        validate_scenario_input_state(&state).map_err(serde::de::Error::custom)?;
        let first_bytes =
            crate::store::json_byte_len(&state).map_err(|e| serde::de::Error::custom(e.message))?;
        let held = InputState {
            actions: state.actions.clone(),
            messages: vec![],
        };
        let held_bytes =
            crate::store::json_byte_len(&held).map_err(|e| serde::de::Error::custom(e.message))?;
        bytes = bytes
            .saturating_add(first_bytes)
            .saturating_add(held_bytes.saturating_mul(frame.hold as usize - 1));
        if bytes > 16 * 1024 * 1024 {
            return Err(serde::de::Error::custom(
                "Expanded scenario inputs exceed 16 MiB",
            ));
        }
        result.push(state.clone());
        state.messages.clear();
        result.extend(std::iter::repeat_n(state, frame.hold as usize - 1));
    }
    Ok(result)
}

/// A bounded action recording can become an ordinary declared regression case.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlaytestScenario {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<engine_core::Checkpoint>,
    /// Hashes after boundary controls, including the initial and final boundaries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hashes: Option<Vec<String>>,
    #[serde(default)]
    pub pauses: Vec<PlaytestPause>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlaytestPause {
    pub at: u32,
    pub paused: bool,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum ScenarioMode {
    #[default]
    Scene,
    Session,
}
fn default_seed() -> u64 {
    1
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Assertion {
    pub path: String,
    pub op: Operator,
    // Factory dispatch reserializes requests. Keep an omitted operand distinct
    // from explicit null (which is meaningful for equality assertions).
    #[serde(
        default,
        deserialize_with = "present_value",
        skip_serializing_if = "Option::is_none"
    )]
    pub value: Option<Value>,
    /// Optional second JSON pointer in the same snapshot to compare against instead of `value`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other: Option<String>,
    /// Compare as big numbers (`"big"`); see `docs/big-numbers.md`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub numeric: Option<NumericMode>,
}
fn present_value<'de, D: Deserializer<'de>>(input: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(input).map(Some)
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Operator {
    Eq,
    Ne,
    Lt,
    Lte,
    Gt,
    Gte,
    Exists,
    Contains,
}

/// Pin authored inputs once so repeated measurements cannot silently observe a
/// different document or world between runs. Runtime construction remains fresh.
#[derive(Clone)]
pub(crate) struct PreparedScenario {
    project: Project,
    pub request: ScenarioRequest,
    source: Arc<ScenarioSource>,
    metadata: Value,
    /// Validation policy of every scene engine this scenario starts (`Full` unless a
    /// native feedback request opted in). Never part of the request or its identity.
    validation: ValidationPolicy,
}

pub(crate) enum ScenarioSource {
    Scene(engine_model::Scene),
    Session(engine_runtime::session::WorldBundle),
}

pub(crate) enum ScenarioRuntime {
    Scene(Box<Simulation>),
    Session(Box<engine_runtime::session::WorldSession>),
}

/// One execution is shared by ordinary assertions and opt-in profiling. Timing
/// consumers may observe the runtime, but completion/fault semantics live here.
pub(crate) struct ScenarioRun {
    project: Project,
    pub runtime: ScenarioRuntime,
    metadata: Value,
    pub fault: Option<Value>,
    ui_observations: Vec<Value>,
    ui_start_boundary: u32,
    pages_admitted: bool,
}

pub(crate) fn validate_request(request: &ScenarioRequest) -> Result<(), CliError> {
    if request.ticks > 100_000 || request.actions.len() > request.ticks as usize {
        return Err(CliError::new(
            "tick_limit",
            "Scenarios permit at most 100000 ticks and no extra input frames",
            json!({}),
        ));
    }
    platform::validate(request)?;
    device::validate_tape(
        request.device_inputs.as_deref(),
        &request.actions,
        request.ticks,
    )?;
    if request.device_inputs.is_some() && request.playtest.is_some() {
        return Err(CliError::new(
            "invalid_device_inputs",
            "Playtest recordings contain logical inputs; device_inputs cannot be combined with playtest",
            json!({}),
        ));
    }
    if request.checkpoint_at.is_some_and(|at| at > request.ticks) {
        return Err(CliError::new(
            "checkpoint_boundary",
            "checkpoint_at must be within the scenario input frames",
            json!({}),
        ));
    }
    if let Some(tape) = &request.playtest {
        let invalid = tape
            .checkpoint
            .as_ref()
            .is_some_and(|c| c.seed != request.seed)
            || request.mode != ScenarioMode::Scene
            || request.ticks > 3600
            || request.actions.len() != request.ticks as usize
            || tape.pauses.len() > 256
            || tape.pauses.iter().any(|p| p.at > request.ticks)
            || tape.pauses.windows(2).any(|p| p[0].at > p[1].at)
            || tape.hashes.as_ref().is_some_and(|h| {
                h.len() != request.ticks as usize + 1
                    || h.iter()
                        .any(|v| v.len() != 64 || !v.bytes().all(|c| c.is_ascii_hexdigit()))
            });
        if invalid {
            return Err(CliError::new(
                "invalid_playtest",
                "Playtests require a single scene, at most 3600 complete input frames, 256 ordered pause controls and one hash per boundary",
                json!({}),
            ));
        }
    }
    if let Some(response) = &request.response {
        response.validate()?;
    }
    validate_assertions(&request.assertions)?;
    ui::validate(request)?;
    for action in &request.actions {
        validate_scenario_input_state(action)
            .map_err(|error| CliError::new("invalid_actions", error, json!({})))?;
    }
    Ok(())
}

impl PreparedScenario {
    pub fn identity(&self) -> &Value {
        &self.metadata
    }

    /// Borrow the same pinned inputs used by scenario execution. Read-only
    /// progress preparation must not reread a newer scene before admission.
    pub(crate) fn source(&self) -> &ScenarioSource {
        &self.source
    }

    pub fn load(project: &Project, request: ScenarioRequest) -> Result<Self, CliError> {
        Self::load_with(project, request, false)
    }

    pub fn observe(project: &Project, request: ScenarioRequest) -> Result<Self, CliError> {
        Self::load_with(project, request, true)
    }

    /// Observe an already-validated request while the caller already holds
    /// `project.observation_guard()`, avoiding duplicate 100k-frame validation
    /// and nested guard checks across batch admissions.
    pub(crate) fn observe_validated_locked(
        project: &Project,
        request: ScenarioRequest,
    ) -> Result<Self, CliError> {
        Self::load_validated_locked(project, request, true)
    }

    /// Wrap an already-read scene model without reopening or reparsing the file.
    pub(crate) fn from_observed_scene(
        project: &Project,
        request: ScenarioRequest,
        loaded: crate::store::LoadedSceneModel,
    ) -> Result<Self, CliError> {
        validate_request(&request)?;
        let metadata = json!({
            "document_revision": loaded.document_revision,
            "scene_revision": loaded.model.revision(),
        });
        Ok(Self {
            project: project.clone(),
            request,
            source: Arc::new(ScenarioSource::Scene(loaded.model)),
            metadata,
            validation: ValidationPolicy::Full,
        })
    }

    fn load_with(
        project: &Project,
        request: ScenarioRequest,
        observation_only: bool,
    ) -> Result<Self, CliError> {
        validate_request(&request)?;
        let _guard = if observation_only {
            project.observation_guard()?
        } else {
            project.authored_guard()?
        };
        Self::load_validated_locked(project, request, observation_only)
    }

    fn load_validated_locked(
        project: &Project,
        request: ScenarioRequest,
        observation_only: bool,
    ) -> Result<Self, CliError> {
        let (source, metadata) = match request.mode {
            ScenarioMode::Scene => {
                let path = project.scene_path(&request.path)?;
                let store = if observation_only {
                    SceneStore::open_for_observation(&path)?
                } else {
                    SceneStore::open(&path)?
                };
                let loaded = store.read_scene_model()?;
                let metadata = json!({
                    "document_revision": loaded.document_revision,
                    "scene_revision": loaded.model.revision(),
                });
                (ScenarioSource::Scene(loaded.model), metadata)
            }
            ScenarioMode::Session => {
                let world = if observation_only {
                    project.observe_world(&request.path)?
                } else {
                    project.resolve_world(&request.path)?
                };
                let graph = world.report(&request.path)?;
                let metadata = json!({
                    "mode": "session",
                    "document_revision": graph["document_revision"],
                    "world_id": graph["world_id"],
                    "world_revision": graph["world_revision"],
                    "scenes": graph["scenes"],
                });
                (ScenarioSource::Session(world.bundle), metadata)
            }
        };
        Ok(Self {
            project: project.clone(),
            request,
            source: Arc::new(source),
            metadata,
            validation: ValidationPolicy::Full,
        })
    }

    pub(crate) fn set_validation(&mut self, policy: ValidationPolicy) {
        self.validation = policy;
    }

    pub fn start(&self) -> Result<ScenarioRun, CliError> {
        let runtime = match self.source.as_ref() {
            ScenarioSource::Scene(scene) => ScenarioRuntime::Scene(Box::new(
                match self
                    .request
                    .playtest
                    .as_ref()
                    .and_then(|t| t.checkpoint.as_ref())
                {
                    Some(checkpoint) => {
                        Simulation::from_checkpoint(scene.clone(), checkpoint.clone())
                    }
                    None => Simulation::new(scene.clone(), self.request.seed),
                }
                .map_err(crate::runtime_error)?,
            )),
            ScenarioSource::Session(bundle) => ScenarioRuntime::Session(Box::new(
                engine_runtime::session::WorldSession::new(bundle.clone(), self.request.seed)
                    .map_err(|error| CliError::new(&error.code, error.message, error.details))?,
            )),
        };
        let mut runtime = runtime;
        if self.validation != ValidationPolicy::Full
            && let ScenarioRuntime::Scene(simulation) = &mut runtime
        {
            simulation
                .engine_mut()
                .set_validation_policy(self.validation)
                .map_err(crate::runtime_error)?;
        }
        let mut run = ScenarioRun {
            project: self.project.clone(),
            runtime,
            metadata: self.metadata.clone(),
            fault: None,
            ui_observations: vec![],
            ui_start_boundary: 0,
            pages_admitted: false,
        };
        run.admit_pages().map_err(|fault| {
            CliError::new("chunk_pages", "Initial source page admission failed", fault)
        })?;
        Ok(run)
    }

    pub(crate) fn execute_selected(&self) -> Result<Value, CliError> {
        self.execute_selected_observed(&mut |_, _| Ok(()))
    }

    pub fn execute(&self) -> Result<Value, CliError> {
        self.execute_observed(&mut |_, _| Ok(()))
    }

    /// Execute with compact selection applied even when the authored request left
    /// `response` unset (preserving any authored compact `paths`).
    pub(crate) fn execute_compact_default(&self) -> Result<Value, CliError> {
        let compact = match &self.request.response {
            Some(ScenarioResponse::Compact { paths }) => ScenarioResponse::Compact {
                paths: paths.clone(),
            },
            _ => ScenarioResponse::Compact { paths: Vec::new() },
        };
        if self.request.platform.is_some() {
            let full = self.execute()?;
            return response::select(full, Some(&compact));
        }
        let ScenarioResponse::Compact { paths } = &compact else {
            unreachable!()
        };
        self.execute_compact_observed(paths, &mut |_, _| Ok(()))
    }

    /// Execute once and return compact output when the scenario passes, or the
    /// request's configured full/selected output when it fails — avoiding a second
    /// full simulation run for failing feedback-batch cases.
    pub(crate) fn execute_compact_if_passing(&self) -> Result<Value, CliError> {
        self.execute_compact_if_passing_observed(&mut |_, _| Ok(()))
    }

    pub(crate) fn execute_compact_if_passing_observed(
        &self,
        observer: &mut impl FnMut(u32, &ScenarioRuntime) -> Result<(), CliError>,
    ) -> Result<Value, CliError> {
        let compact_paths: &[String] = match &self.request.response {
            Some(ScenarioResponse::Compact { paths }) => paths.as_slice(),
            _ => &[],
        };
        if self.request.platform.is_some() {
            let full = self.execute_observed(observer)?;
            return if full["passed"] == true {
                response::compact_result(&full, compact_paths)
            } else {
                response::select(full, self.request.response.as_ref())
            };
        }
        let materialize_save = !matches!(
            self.request.response,
            Some(ScenarioResponse::Compact { .. })
        );
        let (mut run, mut continuation, save) = self.drive_observed(materialize_save, observer)?;
        if let Some(compact_result) =
            run.try_finish_compact(&self.request, compact_paths, continuation.as_mut(), true)?
        {
            return Ok(compact_result);
        }
        let full = self.finalize_full(run, continuation, save)?;
        if full["passed"] == true {
            response::compact_result(&full, compact_paths)
        } else {
            response::select(full, self.request.response.as_ref())
        }
    }

    /// Observe only the original run after controls, save creation and UI queries.
    /// The immutable runtime reference prevents observers from ticking or restoring it.
    pub(crate) fn execute_selected_observed(
        &self,
        observer: &mut impl FnMut(u32, &ScenarioRuntime) -> Result<(), CliError>,
    ) -> Result<Value, CliError> {
        if self.request.platform.is_none()
            && let Some(ScenarioResponse::Compact { paths }) = &self.request.response
        {
            return self.execute_compact_observed(paths, observer);
        }
        response::select(
            self.execute_observed(observer)?,
            self.request.response.as_ref(),
        )
    }

    /// Run a warmup/reference comparison avoiding full snapshot DOM materialization
    /// when state_hash, presentation_hash, fault, and targeted assertions all match.
    pub(crate) fn execute_against_reference(
        &self,
        reference: &Value,
        reference_presentation_hash: Option<&str>,
    ) -> Result<(Value, bool), CliError> {
        if self.request.platform.is_some()
            || self.request.checkpoint_at.is_some()
            || !self.request.ui_observations.is_empty()
            || self.request.playtest.is_some()
            || reference_presentation_hash.is_none()
            || !reference["fault"].is_null()
        {
            let result = self.execute()?;
            let matches = result["snapshot"] == reference["snapshot"]
                && result["fault"] == reference["fault"];
            return Ok((result, matches));
        }
        let mut run = self.start()?;
        for boundary in 0..self.request.ticks {
            let input = run.runtime.input_at(&self.request, boundary as usize)?;
            if !run.step(input) {
                break;
            }
        }
        if self.validation != ValidationPolicy::Full {
            run.close_validation();
        }
        run.finish_for_profile(&self.request, reference, None, reference_presentation_hash)
    }

    fn execute_compact_observed(
        &self,
        paths: &[String],
        observer: &mut impl FnMut(u32, &ScenarioRuntime) -> Result<(), CliError>,
    ) -> Result<Value, CliError> {
        let (mut run, mut continuation, save) = self.drive_observed(false, observer)?;
        if let Some(compact_result) =
            run.try_finish_compact(&self.request, paths, continuation.as_mut(), false)?
        {
            return Ok(compact_result);
        }
        // Any broad pointer, runtime fault, or hash divergence falls back transparently
        // to full snapshot materialization without re-stepping the simulation.
        let full = self.finalize_full(run, continuation, save)?;
        response::compact_result(&full, paths)
    }

    pub(crate) fn execute_observed(
        &self,
        observer: &mut impl FnMut(u32, &ScenarioRuntime) -> Result<(), CliError>,
    ) -> Result<Value, CliError> {
        // Every scenario caller converges here. The mock pass runs on its own run; the
        // observer, UI observations, assertions and continuation belong to the resolved run.
        if let Some(platform) = &self.request.platform {
            return platform::execute(self, platform, observer);
        }
        let materialize_save = !matches!(
            self.request.response,
            Some(ScenarioResponse::Compact { .. })
        );
        let (run, continuation, save) = self.drive_observed(materialize_save, observer)?;
        self.finalize_full(run, continuation, save)
    }

    fn drive_observed(
        &self,
        materialize_save: bool,
        observer: &mut impl FnMut(u32, &ScenarioRuntime) -> Result<(), CliError>,
    ) -> Result<(ScenarioRun, Option<ScenarioRun>, Value), CliError> {
        let mut run = self.start()?;
        let mut continuation: Option<ScenarioRun> = None;
        let mut save = Value::Null;
        // One budget covers both retained executions, including assertion evidence.
        // Reserve framing and bounded summaries as well as the encoded rows.
        let mut ui_bytes = 4096usize;
        for boundary in 0..=self.request.ticks {
            if let Some(tape) = &self.request.playtest {
                for pause in tape.pauses.iter().filter(|p| p.at == boundary) {
                    run.runtime.set_playtest_pause(pause.paused)?;
                    if let Some(restored) = &mut continuation {
                        restored.runtime.set_playtest_pause(pause.paused)?;
                    }
                }
                if let Some(expected) = tape.hashes.as_ref().map(|h| &h[boundary as usize]) {
                    let ScenarioRuntime::Scene(simulation) = &run.runtime else {
                        unreachable!()
                    };
                    let actual = simulation
                        .engine()
                        .state_hash()
                        .map_err(crate::runtime_error)?;
                    if &actual != expected {
                        run.fault = Some(
                            json!({"code":"playtest_divergence", "input_boundary":boundary, "tick":simulation.engine().tick(), "expected":expected, "actual":actual}),
                        );
                        break;
                    }
                }
            }
            if self.request.checkpoint_at == Some(boundary) {
                let (saved, runtime) = run.runtime.saved_continuation(materialize_save)?;
                save = saved;
                continuation = Some(ScenarioRun {
                    project: self.project.clone(),
                    runtime,
                    metadata: self.metadata.clone(),
                    fault: None,
                    ui_observations: vec![],
                    ui_start_boundary: boundary,
                    pages_admitted: true,
                });
            }
            if !self.request.ui_observations.is_empty() {
                run.observe_ui(&self.request, boundary, &mut ui_bytes)?;
                if let Some(restored) = &mut continuation {
                    restored.observe_ui(&self.request, boundary, &mut ui_bytes)?;
                }
            }
            observer(boundary, &run.runtime)?;
            if boundary == self.request.ticks {
                break;
            }
            let input = run.runtime.input_at(&self.request, boundary as usize)?;
            if !run.step(input) {
                break;
            }
            if let Some(restored) = &mut continuation {
                let input = restored
                    .runtime
                    .input_at(&self.request, boundary as usize)?;
                if !restored.step(input) {
                    break;
                }
            }
        }
        if self.validation != ValidationPolicy::Full {
            run.close_validation();
            if let Some(restored) = &mut continuation {
                restored.close_validation();
            }
        }
        Ok((run, continuation, save))
    }

    fn finalize_full(
        &self,
        run: ScenarioRun,
        continuation: Option<ScenarioRun>,
        save: Value,
    ) -> Result<Value, CliError> {
        let mut result = run.finish(&self.request)?;
        if let Some(restored) = continuation {
            let checkpoint = self.request.checkpoint_at.unwrap();
            let mut restored = restored.finish_state(&self.request)?;
            let mut passed = restored["passed"] == true
                && semantic_equal(&result["snapshot"], &restored["snapshot"]);
            let mut evidence = json!({
                "checkpoint_at": checkpoint,
                "continued_input_frames": self.request.ticks - checkpoint
            });
            evidence["save"] = save;
            evidence["restored_snapshot"] = restored["snapshot"].take();
            evidence["fault"] = restored["fault"].take();
            if !self.request.ui_observations.is_empty() {
                let matches = ui::continuation_matches(
                    &result["ui_observations"],
                    &restored["ui_observations"],
                    checkpoint,
                ) && restored["ui_observation_summary"]["missing"] == 0;
                evidence["restored_ui_observations"] = restored["ui_observations"].take();
                evidence["restored_ui_observation_summary"] =
                    restored["ui_observation_summary"].take();
                evidence["ui_observations_match"] = Value::Bool(matches);
                passed &= matches;
            }
            evidence["passed"] = Value::Bool(passed);
            result["continuation"] = evidence;
            result["passed"] = Value::Bool(result["passed"] == true && passed);
        }
        Ok(result)
    }
}

impl ScenarioRuntime {
    pub(crate) fn input_at(
        &self,
        request: &ScenarioRequest,
        index: usize,
    ) -> Result<InputState, CliError> {
        if request.device_inputs.is_none() && request.actions.is_empty() {
            return Ok(InputState::default());
        }
        let world = match self {
            Self::Scene(simulation) => simulation.engine().world(),
            Self::Session(session) => session.active().engine().world(),
        };
        device::input_at(
            world,
            request.device_inputs.as_deref(),
            &request.actions,
            index,
        )
    }
    fn set_playtest_pause(&mut self, paused: bool) -> Result<(), CliError> {
        let Self::Scene(simulation) = self else {
            return Err(CliError::new(
                "invalid_playtest",
                "Playtests require a single scene",
                json!({}),
            ));
        };
        simulation
            .engine_mut()
            .set_player_paused(paused)
            .map_err(crate::runtime_error)
    }

    fn saved_continuation(&self, materialize_save: bool) -> Result<(Value, Self), CliError> {
        // Exercise the serialized public save envelope, not an in-memory clone.
        match self {
            Self::Scene(simulation) => {
                let save = simulation
                    .save_game("Scenario continuation")
                    .map_err(|error| crate::runtime_error(error.to_string()))?;
                let json = serde_json::to_string(&save)
                    .map_err(|error| crate::runtime_error(error.to_string()))?;
                let restored = simulation
                    .saved_candidate(
                        serde_json::from_str(&json)
                            .map_err(|error| crate::runtime_error(error.to_string()))?,
                    )
                    .map_err(|error| crate::runtime_error(error.to_string()))?;
                let save_value = if materialize_save {
                    serde_json::from_str(&json)
                        .map_err(|error| crate::runtime_error(error.to_string()))?
                } else {
                    Value::Null
                };
                Ok((save_value, Self::Scene(Box::new(restored))))
            }
            Self::Session(session) => {
                let save = session
                    .save_game("Scenario continuation")
                    .map_err(|error| crate::runtime_error(error.to_string()))?;
                let json = serde_json::to_string(&save)
                    .map_err(|error| crate::runtime_error(error.to_string()))?;
                let restored = session
                    .saved_candidate(
                        serde_json::from_str(&json)
                            .map_err(|error| crate::runtime_error(error.to_string()))?,
                    )
                    .map_err(|error| crate::runtime_error(error.to_string()))?;
                let save_value = if materialize_save {
                    serde_json::from_str(&json)
                        .map_err(|error| crate::runtime_error(error.to_string()))?
                } else {
                    Value::Null
                };
                Ok((save_value, Self::Session(Box::new(restored))))
            }
        }
    }
    pub(crate) fn admit_pages(&mut self, project: &Project) -> Result<(), Value> {
        let engine = match &*self {
            Self::Scene(s) => s.engine(),
            Self::Session(s) => s.active().engine(),
        };
        let world = engine.world();
        if !world.has_component_type::<engine_features::terrain::stream::TerrainStream>()
            && !world.has_component_type::<engine_features::ChunkedLevelMap>()
        {
            return Ok(());
        }
        if !engine_features::needs_chunk_pages(world).map_err(Value::String)? {
            return Ok(());
        }
        let plan = engine_features::chunk_page_plan(engine).map_err(Value::String)?;
        let assets: std::collections::BTreeSet<_> = plan
            .owners
            .iter()
            .flat_map(|p| p.assets.iter())
            .chain(plan.terrain.iter().flat_map(|p| p.assets.iter()))
            .collect();
        let pages = assets
            .into_iter()
            .map(|id| {
                let bytes = project
                    .asset_bytes(id)
                    .map_err(|e| json!({"code":e.code,"message":e.message,"details":e.details}))?;
                let text = String::from_utf8(bytes).map_err(|e| Value::String(e.to_string()))?;
                Ok((id.clone(), text))
            })
            .collect::<Result<_, Value>>()?;
        match self {
            Self::Scene(s) => {
                **s = s
                    .chunk_page_candidate(&plan, &pages)
                    .map_err(Value::String)?
            }
            Self::Session(s) => {
                **s = s
                    .chunk_page_candidate(&plan, &pages)
                    .map_err(session_fault)?
            }
        }
        Ok(())
    }
    /// Streaming authoritative state hash without allocating a full snapshot DOM.
    pub(crate) fn state_hash(&self) -> Result<String, String> {
        match self {
            Self::Scene(simulation) => simulation.engine().state_hash(),
            Self::Session(session) => session.state_hash(),
        }
    }

    /// Streaming canonical hash of the published presentation rows (`entities`).
    pub(crate) fn presentation_hash(&self) -> Result<String, CliError> {
        let rows = match self {
            Self::Scene(simulation) => simulation.engine().presentation_ref(),
            Self::Session(session) => session.active().engine().presentation_ref(),
        };
        engine_core::canonical_hash(&rows).map_err(crate::runtime_error)
    }

    pub(crate) fn tick_value(&self) -> Value {
        match self {
            Self::Scene(simulation) => json!(simulation.engine().tick()),
            Self::Session(session) => json!(session.session_tick()),
        }
    }

    /// Targeted live pointer read. Returns `Ok(None)` when `path` is broad/unsupported
    /// and the caller should fall back to full snapshot materialization.
    pub(crate) fn read_pointer(
        &self,
        session_hash: &mut Option<String>,
        active_hash: &mut Option<String>,
        path: &str,
    ) -> Result<Option<Option<Value>>, String> {
        match self {
            Self::Scene(simulation) => read_engine_pointer(simulation.engine(), active_hash, path),
            Self::Session(session) => {
                read_session_pointer(session, session_hash, active_hash, path)
            }
        }
    }

    /// Native scenarios and progress verification share transition admission.
    pub(crate) fn step(&mut self, input: InputState) -> Result<(), Value> {
        match self {
            ScenarioRuntime::Scene(simulation) => {
                simulation.engine_mut().step(input).map_err(Value::String)
            }
            ScenarioRuntime::Session(session) => session
                .step(input)
                .map_err(session_fault)
                .and_then(|()| activate_session(session)),
        }
    }
}

impl ScenarioRun {
    fn observe_ui(
        &mut self,
        request: &ScenarioRequest,
        boundary: u32,
        bytes: &mut usize,
    ) -> Result<(), CliError> {
        ui::observe(
            &self.runtime,
            request,
            boundary,
            &mut self.ui_observations,
            bytes,
        )
    }
    pub(crate) fn admit_pages(&mut self) -> Result<(), Value> {
        self.runtime.admit_pages(&self.project)?;
        self.pages_admitted = true;
        Ok(())
    }
    pub fn step(&mut self, input: InputState) -> bool {
        let pre = if self.pages_admitted {
            Ok(())
        } else {
            self.admit_pages()
        };
        let result = pre
            .and_then(|()| self.runtime.step(input))
            .and_then(|()| self.admit_pages());
        self.accept_step(result)
    }

    pub fn accept_step(&mut self, result: Result<(), Value>) -> bool {
        match result {
            Ok(()) => true,
            Err(error) => {
                self.fault = Some(error);
                false
            }
        }
    }

    /// Complete-world check of a non-Full scene run before its result is read: the last
    /// steps after a forced point saw only component-local checks. A failure is the
    /// run's fault, as a faulting step records it. Full runs never call this.
    pub(crate) fn close_validation(&mut self) {
        if self.fault.is_some() {
            return;
        }
        if let ScenarioRuntime::Scene(simulation) = &mut self.runtime
            && simulation.engine().validation_policy() != ValidationPolicy::Full
            && let Err(error) = simulation.engine_mut().validate_full()
        {
            self.fault = Some(Value::String(error));
        }
    }

    pub fn finish(mut self, request: &ScenarioRequest) -> Result<Value, CliError> {
        self.metadata["catalog"] = match &self.runtime {
            ScenarioRuntime::Scene(simulation) => simulation.catalog(),
            ScenarioRuntime::Session(session) => session.active().catalog(),
        };
        self.finish_state(request)
    }

    /// Fast-path compact finish using streaming `state_hash()` + targeted live pointer reads.
    /// Returns `Ok(None)` without mutating `self`/`continuation` whenever a fault, broad pointer,
    /// or continuation hash mismatch requires full snapshot materialization.
    fn try_finish_compact(
        &mut self,
        request: &ScenarioRequest,
        paths: &[String],
        continuation: Option<&mut ScenarioRun>,
        only_if_passing: bool,
    ) -> Result<Option<Value>, CliError> {
        if self.fault.is_some() || (only_if_passing && !request.ui_observations.is_empty()) {
            return Ok(None);
        }
        let Ok(state_hash) = self.runtime.state_hash() else {
            return Ok(None);
        };
        let mut session_hash = match &self.runtime {
            ScenarioRuntime::Scene(_) => None,
            ScenarioRuntime::Session(_) => Some(state_hash.clone()),
        };
        let mut active_hash = match &self.runtime {
            ScenarioRuntime::Scene(_) => Some(state_hash.clone()),
            ScenarioRuntime::Session(_) => None,
        };
        let Some(assertions) = evaluate_live_assertions(&request.assertions, false, |path| {
            self.runtime
                .read_pointer(&mut session_hash, &mut active_hash, path)
        })
        .ok()
        .flatten() else {
            return Ok(None);
        };
        if only_if_passing && assertions.iter().any(|a| a["passed"] != true) {
            return Ok(None);
        }
        let mut fields = Vec::with_capacity(paths.len());
        for path in paths {
            match self
                .runtime
                .read_pointer(&mut session_hash, &mut active_hash, path)
            {
                Ok(Some(val)) => fields.push((path.clone(), val)),
                _ => return Ok(None),
            }
        }
        // Validate continuation before mutating any state so fallback stays clean.
        let continuation_data = if let Some(restored) = continuation.as_deref() {
            if restored.fault.is_some() {
                return Ok(None);
            }
            let Ok(restored_hash) = restored.runtime.state_hash() else {
                return Ok(None);
            };
            if restored_hash != state_hash {
                return Ok(None);
            }
            let orig_pres = self.runtime.presentation_hash()?;
            let restored_pres = restored.runtime.presentation_hash()?;
            if orig_pres != restored_pres {
                return Ok(None);
            }
            let mut r_session_hash = match &restored.runtime {
                ScenarioRuntime::Scene(_) => None,
                ScenarioRuntime::Session(_) => Some(restored_hash.clone()),
            };
            let mut r_active_hash = match &restored.runtime {
                ScenarioRuntime::Scene(_) => Some(restored_hash.clone()),
                ScenarioRuntime::Session(_) => None,
            };
            let Some(r_assertions) = evaluate_live_assertions(&request.assertions, false, |path| {
                restored
                    .runtime
                    .read_pointer(&mut r_session_hash, &mut r_active_hash, path)
            })
            .ok()
            .flatten() else {
                return Ok(None);
            };
            if only_if_passing && r_assertions.iter().any(|a| a["passed"] != true) {
                return Ok(None);
            }
            Some(r_assertions)
        } else {
            None
        };

        let mut metadata = std::mem::replace(&mut self.metadata, Value::Null);
        let ui_obs = std::mem::take(&mut self.ui_observations);
        let ui_passed = ui::finish(&mut metadata, request, self.ui_start_boundary, ui_obs);
        let mut passed = ui_passed && assertions.iter().all(|a| a["passed"] == true);
        metadata["passed"] = Value::Bool(passed);
        metadata["assertions"] = Value::Array(assertions);
        metadata["tick"] = self.runtime.tick_value();
        metadata["requested_ticks"] = Value::from(request.ticks);
        metadata["seed"] = Value::from(request.seed);
        metadata["state_hash"] = Value::String(state_hash);
        metadata["fault"] = Value::Null;
        if let (Some(restored), Some(r_assertions)) = (continuation, continuation_data) {
            let checkpoint = request.checkpoint_at.unwrap();
            let mut r_meta = std::mem::replace(&mut restored.metadata, Value::Null);
            let r_ui_obs = std::mem::take(&mut restored.ui_observations);
            let r_ui_passed =
                ui::finish(&mut r_meta, request, restored.ui_start_boundary, r_ui_obs);
            let mut cont_passed = r_ui_passed && r_assertions.iter().all(|a| a["passed"] == true);
            let mut evidence = json!({
                "checkpoint_at": checkpoint,
                "continued_input_frames": request.ticks - checkpoint,
                "fault": Value::Null,
            });
            if !request.ui_observations.is_empty() {
                let matches = ui::continuation_matches(
                    &metadata["ui_observations"],
                    &r_meta["ui_observations"],
                    checkpoint,
                ) && r_meta["ui_observation_summary"]["missing"] == 0;
                evidence["restored_ui_observations"] = r_meta["ui_observations"].take();
                evidence["restored_ui_observation_summary"] =
                    r_meta["ui_observation_summary"].take();
                evidence["ui_observations_match"] = Value::Bool(matches);
                cont_passed &= matches;
            }
            evidence["passed"] = Value::Bool(cont_passed);
            metadata["continuation"] = evidence;
            passed &= cont_passed;
            metadata["passed"] = Value::Bool(passed);
        }
        Ok(Some(response::compact_result_with_fields(
            &metadata,
            Some(&fields),
            paths,
        )?))
    }

    /// Profile warmup/measured finish: avoids full snapshot DOM materialization when
    /// `state_hash`, `presentation_hash`, `fault`, and targeted assertions all match `reference`.
    pub(crate) fn finish_for_profile(
        mut self,
        request: &ScenarioRequest,
        reference: &Value,
        reference_snapshot_digest: Option<&str>,
        reference_presentation_hash: Option<&str>,
    ) -> Result<(Value, bool), CliError> {
        if self.fault.is_none()
            && reference["fault"].is_null()
            && request.ui_observations.is_empty()
            && let Some(ref_pres) = reference_presentation_hash
            && let Some(ref_state_hash) = reference["state_hash"].as_str()
            && let Ok(state_hash) = self.runtime.state_hash()
            && state_hash == ref_state_hash
            && self.runtime.presentation_hash()? == ref_pres
        {
            let mut session_hash = match &self.runtime {
                ScenarioRuntime::Scene(_) => None,
                ScenarioRuntime::Session(_) => Some(state_hash.clone()),
            };
            let mut active_hash = match &self.runtime {
                ScenarioRuntime::Scene(_) => Some(state_hash.clone()),
                ScenarioRuntime::Session(_) => None,
            };
            if let Ok(Some(assertions)) =
                evaluate_live_assertions(&request.assertions, false, |path| {
                    self.runtime
                        .read_pointer(&mut session_hash, &mut active_hash, path)
                })
            {
                let passed = assertions.iter().all(|a| a["passed"] == true);
                self.metadata["passed"] = Value::Bool(passed);
                self.metadata["assertions"] = Value::Array(assertions);
                self.metadata["tick"] = self.runtime.tick_value();
                self.metadata["requested_ticks"] = Value::from(request.ticks);
                self.metadata["seed"] = Value::from(request.seed);
                self.metadata["state_hash"] = Value::String(state_hash);
                self.metadata["fault"] = Value::Null;
                if let Some(digest) = reference_snapshot_digest {
                    self.metadata["snapshot_digest"] = Value::String(digest.to_owned());
                }
                return Ok((self.metadata, true));
            }
        }
        let result = self.finish(request)?;
        let matches =
            result["snapshot"] == reference["snapshot"] && result["fault"] == reference["fault"];
        Ok((result, matches))
    }

    // The restored run contributes its full snapshot, verdict and UI evidence.
    // Only the original run publishes the application catalog.
    fn finish_state(mut self, request: &ScenarioRequest) -> Result<Value, CliError> {
        let (snapshot, tick) = match &self.runtime {
            ScenarioRuntime::Scene(simulation) => {
                let snapshot = match simulation.engine().snapshot() {
                    Ok(snapshot) => wire_value(&snapshot)?,
                    Err(error) => {
                        self.fault = Some(Value::String(error));
                        Value::Null
                    }
                };
                if self.fault.is_none() {
                    self.fault = snapshot["fault"].as_str().map(|s| Value::String(s.into()));
                }
                (snapshot, json!(simulation.engine().tick()))
            }
            ScenarioRuntime::Session(session) => {
                let snapshot = match session.snapshot() {
                    Ok(snapshot) => wire_value(&snapshot)?,
                    Err(error) => {
                        self.fault =
                            Some(json!({"code":"session_snapshot_failed","message":error}));
                        Value::Null
                    }
                };
                if self.fault.is_none()
                    && let Some(message) = snapshot["active"]["fault"].as_str()
                {
                    self.fault = Some(json!({"code":"runtime_fault","message":message}));
                }
                self.metadata["session_status"] = wire_value(&session.status())?;
                let tick = snapshot["session_tick"].clone();
                (snapshot, tick)
            }
        };
        let assertions = evaluate_assertions(&snapshot, &request.assertions, self.fault.is_some());
        let ui_passed = ui::finish(
            &mut self.metadata,
            request,
            self.ui_start_boundary,
            self.ui_observations,
        );
        let passed =
            self.fault.is_none() && ui_passed && assertions.iter().all(|a| a["passed"] == true);
        self.metadata["passed"] = Value::Bool(passed);
        self.metadata["assertions"] = Value::Array(assertions);
        self.metadata["tick"] = tick;
        self.metadata["requested_ticks"] = Value::from(request.ticks);
        self.metadata["seed"] = Value::from(request.seed);
        self.metadata["state_hash"] = snapshot["state_hash"].clone();
        self.metadata["fault"] = self.fault.unwrap_or(Value::Null);
        self.metadata["snapshot"] = snapshot;
        Ok(self.metadata)
    }
}

pub(crate) fn session_fault(error: engine_runtime::session::SessionError) -> Value {
    // SessionError contains only serializable protocol data.
    serde_json::to_value(error).expect("session fault serializes")
}

/// Native execution has no GPU/audio admission stage. Both scenario and profile
/// use this same activation rule after a successful logical tick.
pub(crate) fn activate_session(
    session: &mut engine_runtime::session::WorldSession,
) -> Result<(), Value> {
    if session.status().pending.is_some() {
        session.activate_pending().map_err(session_fault)
    } else {
        Ok(())
    }
}

pub fn run(project: &Project, request: ScenarioRequest) -> Result<Value, CliError> {
    let prepared = PreparedScenario::load(project, request)?;
    prepared.execute_selected()
}

fn valid_pointer(path: &str) -> bool {
    path.len() <= 4096 && (path.is_empty() || path.starts_with('/')) && valid_escapes(path)
}

pub(crate) fn validate_assertions(assertions: &[Assertion]) -> Result<(), CliError> {
    if assertions.is_empty() || assertions.len() > 128 {
        return Err(CliError::new(
            "assertion_limit",
            "Scenarios require between 1 and 128 assertions",
            json!({}),
        ));
    }
    for assertion in assertions {
        if !valid_pointer(&assertion.path) {
            return Err(CliError::new(
                "invalid_assertion",
                "Assertion path must be a JSON pointer of at most 4096 bytes",
                json!({"path":assertion.path}),
            ));
        }
        if let Some(other) = &assertion.other {
            if assertion.value.is_some() {
                return Err(CliError::new(
                    "invalid_assertion",
                    "Assertion cannot specify both value and other",
                    json!({"path":assertion.path,"op":assertion.op,"other":other}),
                ));
            }
            if matches!(assertion.op, Operator::Exists) {
                return Err(CliError::new(
                    "invalid_assertion",
                    "exists does not accept an other pointer",
                    json!({"path":assertion.path,"op":assertion.op,"other":other}),
                ));
            }
            if !valid_pointer(other) {
                return Err(CliError::new(
                    "invalid_assertion",
                    "Assertion other path must be a JSON pointer of at most 4096 bytes",
                    json!({"path":assertion.path,"other":other}),
                ));
            }
        }
        if let Some(mode) = assertion.numeric {
            mode.validate(assertion)?;
            continue;
        }
        if assertion.other.is_some() {
            continue;
        }
        let valid = match assertion.op {
            Operator::Exists => assertion.value.as_ref().is_none_or(Value::is_boolean),
            Operator::Eq | Operator::Ne | Operator::Contains => assertion.value.is_some(),
            Operator::Lt | Operator::Lte | Operator::Gt | Operator::Gte => {
                assertion.value.as_ref().is_some_and(Value::is_number)
            }
        };
        if !valid {
            return Err(CliError::new(
                "invalid_assertion",
                "eq, ne and contains require a value or other pointer; numeric comparisons require a number or other pointer; exists accepts an optional boolean",
                json!({"path":assertion.path,"op":assertion.op}),
            ));
        }
    }
    Ok(())
}

pub(crate) fn evaluate_assertions(
    snapshot: &Value,
    assertions: &[Assertion],
    faulted: bool,
) -> Vec<Value> {
    assertions
        .iter()
        .map(|assertion| {
            let actual = snapshot.pointer(&assertion.path);
            let other_actual = assertion
                .other
                .as_deref()
                .map(|other| snapshot.pointer(other));
            evaluate_assertion_values(assertion, actual, other_actual, faulted)
        })
        .collect()
}

pub(crate) fn evaluate_live_assertions<F>(
    assertions: &[Assertion],
    faulted: bool,
    mut resolve: F,
) -> Result<Option<Vec<Value>>, String>
where
    F: FnMut(&str) -> Result<Option<Option<Value>>, String>,
{
    let mut rows = Vec::with_capacity(assertions.len());
    for assertion in assertions {
        let Some(actual) = resolve(&assertion.path)? else {
            return Ok(None);
        };
        let other_actual = match assertion.other.as_deref() {
            Some(other) => {
                let Some(val) = resolve(other)? else {
                    return Ok(None);
                };
                Some(val)
            }
            None => None,
        };
        rows.push(evaluate_assertion_values(
            assertion,
            actual.as_ref(),
            other_actual.as_ref().map(|v| v.as_ref()),
            faulted,
        ));
    }
    Ok(Some(rows))
}

fn evaluate_assertion_values(
    assertion: &Assertion,
    actual: Option<&Value>,
    other_actual: Option<Option<&Value>>,
    faulted: bool,
) -> Value {
    let expected = match (&assertion.other, other_actual) {
        (Some(_), Some(value)) => value.cloned().unwrap_or(Value::Null),
        _ => match assertion.op {
            Operator::Exists => assertion.value.clone().unwrap_or(json!(true)),
            _ => assertion.value.clone().unwrap_or(Value::Null),
        },
    };
    let rhs: Option<&Value> = match other_actual {
        Some(found) => found,
        None => Some(&expected),
    };
    let matches = match assertion.numeric {
        Some(mode) => rhs.is_some_and(|rhs| mode.holds(actual, rhs, &assertion.op)),
        None => match assertion.op {
            Operator::Exists => actual.is_some() == expected.as_bool().unwrap(),
            Operator::Eq => actual
                .zip(rhs)
                .is_some_and(|(actual, expected)| semantic_equal(actual, expected)),
            Operator::Ne => actual
                .zip(rhs)
                .is_some_and(|(actual, expected)| !semantic_equal(actual, expected)),
            Operator::Contains => actual
                .zip(rhs)
                .is_some_and(|(actual, needle)| match actual {
                    Value::Array(items) => items.iter().any(|item| semantic_equal(item, needle)),
                    Value::String(haystack) => {
                        needle.as_str().is_some_and(|sub| haystack.contains(sub))
                    }
                    _ => false,
                }),
            Operator::Lt | Operator::Lte | Operator::Gt | Operator::Gte => actual
                .and_then(Value::as_f64)
                .zip(rhs.and_then(Value::as_f64))
                .is_some_and(|(actual, expected)| match assertion.op {
                    Operator::Lt => actual < expected,
                    Operator::Lte => actual <= expected,
                    Operator::Gt => actual > expected,
                    Operator::Gte => actual >= expected,
                    _ => false,
                }),
        },
    };
    let mut row = json!({
        "path": assertion.path,
        "op": assertion.op,
        "expected": expected,
        "actual": actual,
        "actual_exists": actual.is_some(),
        "passed": !faulted && matches,
    });
    if let Some(other) = &assertion.other {
        row["other"] = json!(other);
        row["other_exists"] = json!(other_actual.flatten().is_some());
    }
    if let Some(mode) = assertion.numeric {
        row["numeric"] = json!(mode);
    }
    row
}

fn unescape_pointer_segment(raw: &str) -> Option<std::borrow::Cow<'_, str>> {
    if !raw.contains('~') {
        return Some(std::borrow::Cow::Borrowed(raw));
    }
    let mut decoded = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '~' {
            match chars.next() {
                Some('0') => decoded.push('~'),
                Some('1') => decoded.push('/'),
                _ => return None,
            }
        } else {
            decoded.push(c);
        }
    }
    Some(std::borrow::Cow::Owned(decoded))
}

fn split_pointer_head(path: &str) -> Option<(std::borrow::Cow<'_, str>, &str)> {
    let rest = path.strip_prefix('/')?;
    let (raw, tail) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    Some((unescape_pointer_segment(raw)?, tail))
}

fn wire_value_str<T: Serialize + ?Sized>(value: &T) -> Result<Value, String> {
    let text = serde_json::to_string(value).map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

/// Static check whether `path` is guaranteed to be handled by targeted live reads
/// without ever requiring a full `snapshot()` materialization.
pub(crate) fn is_targeted_pointer(is_session: bool, path: &str) -> bool {
    let Some((head, tail)) = split_pointer_head(path) else {
        return false;
    };
    if is_session {
        return match head.as_ref() {
            "world_id"
            | "world_revision"
            | "active_scene"
            | "session_tick"
            | "transition_sequence"
            | "state_hash" => true,
            "active" => is_targeted_pointer(false, tail),
            _ => false,
        };
    }
    match head.as_ref() {
        "tick" | "seed" | "scene_revision" | "state_hash" | "fault" | "events" => true,
        "resources" => split_pointer_head(tail).is_some(),
        "scene" => {
            let Some((field, field_tail)) = split_pointer_head(tail) else {
                return false;
            };
            match field.as_ref() {
                "schema_version" | "id" => true,
                "entities" => {
                    let Some((_, entity_tail)) = split_pointer_head(field_tail) else {
                        return false;
                    };
                    let Some((member, member_tail)) = split_pointer_head(entity_tail) else {
                        return false;
                    };
                    match member.as_ref() {
                        "label" | "parent" => true,
                        "components" => split_pointer_head(member_tail).is_some(),
                        _ => true,
                    }
                }
                _ => false,
            }
        }
        _ => false,
    }
}

/// Targeted live pointer read against a non-faulted `Engine`.
/// - `Ok(Some(Some(v)))`: pointer exists with value `v`.
/// - `Ok(Some(None))`: pointer does not exist in snapshot.
/// - `Ok(None)`: broad/unsupported pointer; caller must fall back to full `snapshot()`.
pub(crate) fn read_engine_pointer(
    engine: &engine_core::Engine,
    state_hash: &mut Option<String>,
    path: &str,
) -> Result<Option<Option<Value>>, String> {
    let Some((head, tail)) = split_pointer_head(path) else {
        return Ok(None);
    };
    match head.as_ref() {
        "tick" => Ok(Some(if tail.is_empty() {
            Some(Value::from(engine.tick()))
        } else {
            None
        })),
        "seed" => Ok(Some(if tail.is_empty() {
            Some(Value::from(engine.seed()))
        } else {
            None
        })),
        "scene_revision" => Ok(Some(if tail.is_empty() {
            Some(Value::String(engine.scene_revision().to_owned()))
        } else {
            None
        })),
        "state_hash" => {
            if !tail.is_empty() {
                return Ok(Some(None));
            }
            if state_hash.is_none() {
                *state_hash = Some(engine.state_hash()?);
            }
            Ok(Some(Some(Value::String(
                state_hash.as_ref().unwrap().clone(),
            ))))
        }
        "fault" => Ok(Some(if tail.is_empty() {
            Some(Value::Null)
        } else {
            None
        })),
        "events" => {
            let events = wire_value_str(engine.world().events())?;
            Ok(Some(events.pointer(tail).cloned()))
        }
        "resources" => {
            let Some((name, sub)) = split_pointer_head(tail) else {
                return Ok(None);
            };
            match engine.world().checked_resource_json(&name) {
                Ok(val) => {
                    let val = wire_value_str(&val)?;
                    Ok(Some(val.pointer(sub).cloned()))
                }
                Err(msg)
                    if msg.starts_with("Unknown resource ")
                        || msg.starts_with("Missing resource ") =>
                {
                    Ok(Some(None))
                }
                Err(other) => Err(other),
            }
        }
        "scene" => {
            let Some((scene_field, scene_tail)) = split_pointer_head(tail) else {
                return Ok(None);
            };
            match scene_field.as_ref() {
                "schema_version" => Ok(Some(if scene_tail.is_empty() {
                    Some(Value::from(1u32))
                } else {
                    None
                })),
                "id" => Ok(Some(if scene_tail.is_empty() {
                    Some(Value::String(engine.world().scene_id().to_owned()))
                } else {
                    None
                })),
                "entities" => {
                    let Some((entity_id, entity_tail)) = split_pointer_head(scene_tail) else {
                        return Ok(None);
                    };
                    if !engine.world().contains(&entity_id) {
                        return Ok(Some(None));
                    }
                    let Some((member, member_tail)) = split_pointer_head(entity_tail) else {
                        return Ok(None);
                    };
                    match member.as_ref() {
                        "label" => Ok(Some(if member_tail.is_empty() {
                            engine
                                .world()
                                .label(&entity_id)
                                .map(|s| Value::String(s.to_owned()))
                        } else {
                            None
                        })),
                        "parent" => Ok(Some(if member_tail.is_empty() {
                            Some(
                                engine
                                    .world()
                                    .parent(&entity_id)
                                    .map_or(Value::Null, |p| Value::String(p.to_owned())),
                            )
                        } else {
                            None
                        })),
                        "components" => {
                            let Some((comp_name, comp_tail)) = split_pointer_head(member_tail)
                            else {
                                return Ok(None);
                            };
                            match engine.world().component_json(&entity_id, &comp_name) {
                                Ok(Some(val)) => {
                                    let val = wire_value_str(&val)?;
                                    Ok(Some(val.pointer(comp_tail).cloned()))
                                }
                                Ok(None) => Ok(Some(None)),
                                Err(msg)
                                    if msg.starts_with("Unknown component ")
                                        || msg.starts_with("Unknown entity ") =>
                                {
                                    Ok(Some(None))
                                }
                                Err(other) => Err(other),
                            }
                        }
                        _ => Ok(Some(None)),
                    }
                }
                _ => Ok(None),
            }
        }
        _ => Ok(None),
    }
}

/// Targeted live pointer read against a non-faulted `WorldSession`.
pub(crate) fn read_session_pointer(
    session: &engine_runtime::session::WorldSession,
    session_state_hash: &mut Option<String>,
    active_state_hash: &mut Option<String>,
    path: &str,
) -> Result<Option<Option<Value>>, String> {
    let Some((head, tail)) = split_pointer_head(path) else {
        return Ok(None);
    };
    let status = session.status();
    match head.as_ref() {
        "world_id" => Ok(Some(if tail.is_empty() {
            Some(Value::String(status.world_id))
        } else {
            None
        })),
        "world_revision" => Ok(Some(if tail.is_empty() {
            Some(Value::String(status.world_revision))
        } else {
            None
        })),
        "active_scene" => Ok(Some(if tail.is_empty() {
            Some(Value::String(status.active_scene))
        } else {
            None
        })),
        "session_tick" => Ok(Some(if tail.is_empty() {
            Some(Value::from(status.session_tick))
        } else {
            None
        })),
        "transition_sequence" => Ok(Some(if tail.is_empty() {
            Some(Value::from(status.transition_sequence))
        } else {
            None
        })),
        "state_hash" => {
            if !tail.is_empty() {
                return Ok(Some(None));
            }
            if session_state_hash.is_none() {
                *session_state_hash = Some(session.state_hash()?);
            }
            Ok(Some(Some(Value::String(
                session_state_hash.as_ref().unwrap().clone(),
            ))))
        }
        "active" => read_engine_pointer(session.active().engine(), active_state_hash, tail),
        _ => Ok(None),
    }
}

fn valid_escapes(path: &str) -> bool {
    let mut chars = path.chars();
    while let Some(c) = chars.next() {
        if c == '~' && !matches!(chars.next(), Some('0' | '1')) {
            return false;
        }
    }
    true
}

pub fn request_schema() -> Value {
    let mut actions = crate::schema::input_frames_schema(100_000);
    actions["description"] = json!(
        "One input frame per tick, or hold repeats its actions for 1..100000 ticks. Messages deliver only on the first held tick. Expanded input is limited to 100000 frames and 16 MiB. Missing frames are neutral; names must be registered."
    );
    actions["items"]["properties"]["hold"] =
        json!({"type":"integer","minimum":1,"maximum":100000,"default":1});
    let assertions_schema = json!({
        "type": "array",
        "minItems": 1,
        "maxItems": 128,
        "items": {
            "type": "object",
            "additionalProperties": false,
            "required": [
                "path",
                "op"
            ],
            "properties": {
                "path": {
                    "type": "string",
                    "maxLength": 4096,
                    "description": "JSON pointer into generic snapshot, e.g. /scene/entities/<uuid>/components/engine.transform3d@1/translation/1"
                },
                "op": {
                    "enum": [
                        "eq",
                        "ne",
                        "lt",
                        "lte",
                        "gt",
                        "gte",
                        "exists",
                        "contains"
                    ]
                },
                "value": {
                },
                "other": {
                    "type": "string",
                    "maxLength": 4096,
                    "description": "Optional second JSON pointer in the same snapshot to compare against instead of a literal value (supported for eq, ne, lt, lte, gt, gte, contains)."
                },
                "numeric": {
                    "enum": ["big"],
                    "description": "Compare as engine.bignum@1 values (eq, ne, lt, lte, gt, gte). The operand is a value string like 1.5e300 (at most 64 characters, within BigNum range), a non-negative number, or an other JSON pointer."
                }
            },
            "allOf": [
                {
                    "if": {
                        "properties": {
                            "op": {
                                "enum": ["eq", "ne", "contains"]
                            }
                        }
                    },
                    "then": {
                        "oneOf": [
                            {"required": ["value"]},
                            {"required": ["other"]}
                        ]
                    }
                },
                {
                    "if": {
                        "properties": {
                            "op": {
                                "enum": [
                                    "lt",
                                    "lte",
                                    "gt",
                                    "gte"
                                ]
                            }
                        },
                        "not": {"required": ["numeric"]}
                    },
                    "then": {
                        "oneOf": [
                            {
                                "required": ["value"],
                                "properties": {
                                    "value": {
                                        "type": "number"
                                    }
                                }
                            },
                            {
                                "required": ["other"]
                            }
                        ]
                    }
                },
                {
                    "if": {"required": ["numeric"]},
                    "then": {
                        "properties": {
                            "op": {"enum": ["eq", "ne", "lt", "lte", "gt", "gte"]}
                        },
                        "oneOf": [
                            {
                                "required": ["value"],
                                "properties": {
                                    "value": {"oneOf": [
                                        {"type": "string", "maxLength": 64, "pattern": "^[0-9]+(\\.[0-9]+)?([eE][+-]?[0-9]+)?$"},
                                        {"type": "number", "minimum": 0}
                                    ]}
                                }
                            },
                            {
                                "required": ["other"]
                            }
                        ]
                    }
                },
                {
                    "if": {
                        "properties": {
                            "op": {
                                "const": "exists"
                            }
                        }
                    },
                    "then": {
                        "not": {"required": ["other"]},
                        "properties": {
                            "value": {
                                "type": "boolean"
                            }
                        }
                    }
                }
            ]
        }
    });
    let mut schema = json!({
        "type": "object",
        "additionalProperties": false,
        "required": [
            "path",
            "ticks",
            "assertions"
        ],
        "properties": {
            "response": {"description":"Output selection only. Omit or use full for complete replay/parity evidence. Compact is bounded to 64 KiB encoded JSON with explicit omissions.","oneOf":[
                {"type":"object","additionalProperties":false,"required":["mode"],"properties":{"mode":{"const":"full"}}},
                {"type":"object","additionalProperties":false,"required":["mode"],"properties":{"mode":{"const":"compact"},"paths":{"type":"array","maxItems":32,"items":{"type":"string","maxLength":1024,"description":"JSON pointer into final snapshot; UTF-8 byte limit 1024"}}}}
            ]},
            "playtest": {"type":"object","additionalProperties":false,"properties":{
                "checkpoint":{"type":"object","description":"Optional complete compatible checkpoint; omit for fresh startup regression."},
                "hashes":{"type":"array","maxItems":3601,"items":{"type":"string","pattern":"^[a-fA-F0-9]{64}$"},"description":"Optional exact state hashes after controls at every input boundary; omit for assertion-based regression."},
                "pauses":{"type":"array","maxItems":256,"items":{"type":"object","additionalProperties":false,"required":["at","paused"],"properties":{"at":{"type":"integer","minimum":0,"maximum":3600},"paused":{"type":"boolean"}}}}
            }},
            "checkpoint_at": {"type":"integer","minimum":0,"maximum":100000,"description":"Optional input-frame boundary (0..ticks) for serialized native save/restore and exact continuation. Result includes continuation.save and restored_snapshot. Paused input frames need not advance the simulation clock."},
            "mode": {
                "enum": ["scene", "session"],
                "default": "scene",
                "description": "Session mode resolves the complete world graph and activates successful scene transitions between ticks. Assertions address SessionSnapshot; /active contains the current scene's full state."
            },
            "path": {
                "type": "string",
                "description": "Project-relative scene path; session mode requires a world root"
            },
            "ticks": {
                "type": "integer",
                "minimum": 0,
                "maximum": 100000
            },
            "seed": {
                "type": "integer",
                "minimum": 0,
                "maximum": u32::MAX,
                "default": 1
            },
            "device_inputs": {
                "type":"array", "maxItems":100000,
                "description":"Alternative to actions; each sample is mapped by the current world InputMaps at its tick. Missing frames are neutral. Holds retain keys/buttons/axes/positions but deliver mouse_delta and wheel only once. Expanded limit: 100000 frames and 16 MiB; each sample at most 64 KiB. Cannot combine with playtest.",
                "items":{"type":"object","additionalProperties":false,"required":["sample"],"properties":{
                    "hold":{"type":"integer","minimum":1,"maximum":100000,"default":1},
                    "sample":{"type":"object","additionalProperties":false,"properties":{
                        "keys":{"type":"array","maxItems":256,"items":{"type":"string","maxLength":64}},
                        "mouse_buttons":{"type":"array","maxItems":8,"items":{"type":"integer","minimum":0,"maximum":7}},
                        "mouse_delta":{"type":"array","minItems":2,"maxItems":2,"items":{"type":"number","minimum":-10000,"maximum":10000}},
                        "wheel":{"type":"number","minimum":-10000,"maximum":10000},
                        "pointer_world":{"description":"Optional world XY point; finite coordinates within ±10000."},
                        "pointer_ray":{"description":"Optional recorded world ray: bounded origin and unit direction; see pointer-input.md."},
                        "gamepads":{"type":"array","maxItems":8,"description":"Bounded InputSample gamepad buttons (32) and axes (16)."}
                    }}
                }}
            },
            "actions": actions,
            "assertions": assertions_schema
        }
    });
    let mut assertions = schema["properties"]["assertions"].clone();
    assertions["items"]["properties"]["path"]["description"] = json!(
        "JSON pointer into the complete live UI layout report, e.g. /elements/<uuid>/text/plain_text, /elements/<uuid>/visible, /elements/<uuid>/clip or /elements/<uuid>/interactive"
    );
    schema["properties"]["ui_observations"] = ui::request_schema(assertions);
    schema["properties"]["platform"] = platform::schema();
    schema
}

// Match the engine's browser-compatible JSON identity: 1 and 1.0 (also
// nested values and signed zero) are equal without introducing an epsilon.
pub(crate) fn semantic_equal(actual: &Value, expected: &Value) -> bool {
    actual == expected
        || engine_core::canonical_hash(actual)
            .ok()
            .zip(engine_core::canonical_hash(expected).ok())
            .is_some_and(|(actual, expected)| actual == expected)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compact_holds_expand_actions_but_not_ordered_messages() {
        let authored = json!({
            "path":"scene.json", "ticks":4, "assertions":[],
            "actions":[
                {"actions":{"move":1.}, "hold":3, "messages":[{
                    "channel":"test.edit@1",
                    "entity":"70000000-0000-4000-8000-000000000001",
                    "payload":{"value":1}
                }]},
                {"actions":{}}
            ]
        });
        let request: ScenarioRequest = serde_json::from_value(authored.clone()).unwrap();
        assert_eq!(request.actions.len(), 4);
        assert_eq!(request.actions[0].messages.len(), 1);
        for index in [1, 2] {
            assert!(request.actions[index].messages.is_empty());
            assert_eq!(request.actions[index].action("move"), 1.);
        }
        assert_eq!(request.actions[3].action("move"), 0.);
        let dispatched: ScenarioRequest =
            serde_json::from_value(serde_json::to_value(&request).unwrap()).unwrap();
        assert_eq!(dispatched.actions, request.actions);
        for hold in [0, 100001] {
            let mut invalid = authored.clone();
            invalid["actions"][0]["hold"] = json!(hold);
            assert!(serde_json::from_value::<ScenarioRequest>(invalid).is_err());
        }
    }

    #[test]
    fn factory_dispatch_preserves_missing_operands_and_explicit_null() {
        for authored in [
            json!({"path":"/tick","op":"exists"}),
            json!({"path":"/missing","op":"exists","value":false}),
            json!({"path":"/fault","op":"eq","value":null}),
        ] {
            let assertion: Assertion = serde_json::from_value(authored.clone()).unwrap();
            let wire = serde_json::to_value(assertion).unwrap();
            assert_eq!(wire, authored);
            let dispatched: Assertion = serde_json::from_value(wire).unwrap();
            assert!(validate_assertions(&[dispatched]).is_ok());
        }
    }

    #[test]
    fn equality_matches_numeric_semantics_recursively_without_tolerance() {
        assert!(semantic_equal(&json!(-2.0), &json!(-2)));
        assert!(semantic_equal(
            &json!({"values":[1.0,-0.0]}),
            &json!({"values":[1,0]})
        ));
        assert!(!semantic_equal(&json!(1.0000001), &json!(1)));
        assert!(!semantic_equal(
            &json!(9_007_199_254_740_993u64),
            &json!(9_007_199_254_740_992u64)
        ));
    }

    #[derive(engine_core::Component, Clone, Serialize, Deserialize)]
    struct TailLink {
        target: String,
    }
    const TAIL_LINK: &str = "test.en32_tail_link@1";
    const TAIL_A: &str = "a3200000-0000-4000-8000-000000000001";
    const TAIL_B: &str = "a3200000-0000-4000-8000-000000000002";
    const TAIL_BAD: &str = "a3200000-0000-4000-8000-0000000000ff";
    static TAIL_WRITE_AT: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(u64::MAX);

    fn tail_driver(
        world: &mut engine_core::EngineWorld,
        ctx: &engine_core::TickContext,
    ) -> Result<(), String> {
        if TAIL_WRITE_AT.load(std::sync::atomic::Ordering::SeqCst) == ctx.tick {
            world.get_mut::<TailLink>(TAIL_A).unwrap().target = TAIL_BAD.into();
        }
        Ok(())
    }
    fn tail_links(scene: &engine_model::Scene) -> Vec<engine_model::Diagnostic> {
        scene
            .entities
            .iter()
            .filter_map(|(id, entity)| {
                let target = entity.components.get(TAIL_LINK)?["target"].as_str()?;
                (!scene.entities.contains_key(target))
                    .then(|| engine_model::Diagnostic::new("test_link", id.as_str(), "Missing"))
            })
            .collect()
    }
    /// A scene run whose only cross-entity rule (a link target must exist) is checked by
    /// the scene validator, which periodic validation runs only at forced points.
    fn tail_run(policy: ValidationPolicy, write_at: u64) -> (ScenarioRun, tempfile::TempDir) {
        TAIL_WRITE_AT.store(write_at, std::sync::atomic::Ordering::SeqCst);
        let mut builder = engine_core::EngineBuilder::new();
        builder
            .register_component::<TailLink>(TAIL_LINK, json!({}), |_| Ok(()))
            .unwrap();
        builder
            .model_registry_mut()
            .register_scene_validator("test.en32_tail_links", tail_links)
            .unwrap();
        builder
            .add_system(
                engine_core::SystemDescriptor::new("test.en32_tail"),
                tail_driver,
            )
            .unwrap();
        let entity = |components: Value| {
            let mut components = components.as_object().unwrap().clone();
            components.insert(
                "engine.transform3d@1".into(),
                json!(engine_core::Transform::default()),
            );
            serde_json::from_value::<engine_model::EntityDef>(
                json!({"label":"Tail","parent":null,"components":components}),
            )
            .unwrap()
        };
        let scene = engine_model::Scene {
            schema_version: 1,
            id: "a3200000-0000-4000-8000-000000000000".into(),
            label: "Tail".into(),
            entities: [
                (TAIL_A.into(), entity(json!({TAIL_LINK:{"target":TAIL_B}}))),
                (TAIL_B.into(), entity(json!({}))),
            ]
            .into(),
        };
        let mut simulation = Simulation::from_builder(builder, scene, 7).unwrap();
        simulation
            .engine_mut()
            .set_validation_policy(policy)
            .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let run = ScenarioRun {
            project: Project::open(directory.path()).unwrap(),
            runtime: ScenarioRuntime::Scene(Box::new(simulation)),
            metadata: json!({}),
            fault: None,
            ui_observations: vec![],
            ui_start_boundary: 0,
            pages_admitted: false,
        };
        (run, directory)
    }
    fn tail_fault(run: &ScenarioRun) -> Option<String> {
        let ScenarioRuntime::Scene(simulation) = &run.runtime else {
            unreachable!()
        };
        simulation.engine().snapshot().unwrap().fault
    }

    #[test]
    fn periodic_tail_violation_fails_the_run() {
        let periodic = ValidationPolicy::Periodic { every: 7 };
        // 10 steps (ticks 0..=9): not a multiple of 7, the write lands after the forced step.
        let (mut run, _directory) = tail_run(periodic, 8);
        for _ in 0..10 {
            assert!(run.step(InputState::default()));
        }
        assert!(run.fault.is_none(), "the periodic tail is unvalidated");
        run.close_validation();
        assert!(run.fault.is_some());
        assert!(tail_fault(&run).is_some());
        // Full faults at the write tick.
        let (mut run, _directory) = tail_run(ValidationPolicy::Full, 8);
        let completed = (0..10)
            .take_while(|_| run.step(InputState::default()))
            .count();
        assert_eq!(completed, 8);
        assert!(run.fault.is_some());
        // A clean periodic run passes the closing check and leaves the schedule synced.
        let (mut run, _directory) = tail_run(periodic, u64::MAX);
        for _ in 0..10 {
            assert!(run.step(InputState::default()));
        }
        run.close_validation();
        assert!(run.fault.is_none());
        let ScenarioRuntime::Scene(simulation) = &run.runtime else {
            unreachable!()
        };
        // `validate_full` leaves the step-call counter alone (the schedule never depends on
        // save timing); it records the check at the current tick.
        let receipt = simulation.engine().validation_receipt();
        assert_eq!(receipt.last_full_tick, simulation.engine().tick());
        assert_eq!(receipt.last_reason, engine_core::ForcedValidation::Explicit);
    }

    #[test]
    fn periodic_policy_reaches_start_and_continuation() {
        let directory = tempfile::tempdir().unwrap();
        let scene =
            json!({"schema_version":1,"id":uuid::Uuid::new_v4(),"label":"Policy","entities":{}});
        std::fs::write(
            directory.path().join("main.scene.json"),
            serde_json::to_vec(&scene).unwrap(),
        )
        .unwrap();
        let project = Project::open(directory.path()).unwrap();
        let checkpoint = Simulation::new(serde_json::from_value(scene).unwrap(), 9)
            .unwrap()
            .try_checkpoint()
            .unwrap();
        let policy = ValidationPolicy::Periodic { every: 7 };
        for playtest in [None, Some(json!({"checkpoint":checkpoint}))] {
            let mut request = json!({"path":"main.scene.json","ticks":2,"seed":9,
                "actions":[{"actions":{}},{"actions":{}}],
                "assertions":[{"path":"/tick","op":"eq","value":2}]});
            if let Some(playtest) = playtest {
                request["playtest"] = playtest;
            }
            let mut prepared =
                PreparedScenario::observe(&project, serde_json::from_value(request).unwrap())
                    .unwrap();
            let policy_of = |run: &ScenarioRun| {
                let ScenarioRuntime::Scene(simulation) = &run.runtime else {
                    unreachable!()
                };
                simulation.engine().validation_policy()
            };
            assert_eq!(
                policy_of(&prepared.start().unwrap()),
                ValidationPolicy::Full
            );
            prepared.set_validation(policy);
            let run = prepared.start().unwrap();
            assert_eq!(policy_of(&run), policy);
            let (_, continued) = run.runtime.saved_continuation(true).unwrap();
            let ScenarioRuntime::Scene(simulation) = &continued else {
                unreachable!()
            };
            assert_eq!(simulation.engine().validation_policy(), policy);
        }
    }

    #[test]
    fn assertions_support_ne_contains_and_pointer_to_pointer_other() {
        let snapshot = json!({
            "tick": 10,
            "seed": 42,
            "prev_seed": 7,
            "count": 12,
            "cap": 20,
            "offer": ["sword", "shield", "potion"],
            "numbers": [1, 2.0, 3],
            "title": "Kinetic Workshop",
            "big_a": "1.5e100",
            "big_b": "2.0e100",
        });
        let assertions: Vec<Assertion> = serde_json::from_value(json!([
            {"path": "/seed", "op": "ne", "value": 7},
            {"path": "/seed", "op": "ne", "other": "/prev_seed"},
            {"path": "/seed", "op": "ne", "value": 42},
            {"path": "/count", "op": "lte", "other": "/cap"},
            {"path": "/cap", "op": "lt", "other": "/count"},
            {"path": "/offer", "op": "contains", "value": "shield"},
            {"path": "/offer", "op": "contains", "value": "banished"},
            {"path": "/numbers", "op": "contains", "value": 2},
            {"path": "/title", "op": "contains", "value": "Workshop"},
            {"path": "/big_a", "op": "lt", "other": "/big_b", "numeric": "big"},
            {"path": "/big_a", "op": "ne", "other": "/big_b", "numeric": "big"},
            {"path": "/count", "op": "eq", "other": "/missing_field"},
        ]))
        .unwrap();
        validate_assertions(&assertions).unwrap();
        let rows = evaluate_assertions(&snapshot, &assertions, false);
        let passed: Vec<bool> = rows
            .iter()
            .map(|r| r["passed"].as_bool().unwrap())
            .collect();
        assert_eq!(
            passed,
            vec![
                true, true, false, true, false, true, false, true, true, true, true, false
            ]
        );
        assert_eq!(rows[3]["other"], "/cap");
        assert_eq!(rows[3]["other_exists"], true);
        assert_eq!(rows[3]["expected"], 20);
        assert_eq!(rows[11]["other_exists"], false);

        // Reject invalid combinations: both value & other, exists with other, bad pointer.
        for bad in [
            json!([{"path": "/a", "op": "eq", "value": 1, "other": "/b"}]),
            json!([{"path": "/a", "op": "exists", "other": "/b"}]),
            json!([{"path": "/a", "op": "lte", "other": "no_leading_slash"}]),
            json!([{"path": "/a", "op": "contains", "value": "x", "numeric": "big"}]),
        ] {
            let parsed: Vec<Assertion> = serde_json::from_value(bad).unwrap();
            assert_eq!(
                validate_assertions(&parsed).unwrap_err().code,
                "invalid_assertion"
            );
        }
    }

    #[test]
    fn scenario_admission_allows_custom_finite_action_ranges_beyond_unit_interval() {
        let request: ScenarioRequest = serde_json::from_value(json!({
            "path": "main.scene.json",
            "ticks": 2,
            "actions": [
                {"actions": {"spawn_count": 500.0}, "hold": 2}
            ],
            "assertions": [{"path": "/tick", "op": "eq", "value": 2}]
        }))
        .unwrap();
        validate_request(&request).unwrap();
        assert_eq!(request.actions.len(), 2);
        assert_eq!(request.actions[0].action("spawn_count"), 500.0);
    }

    #[test]
    fn targeted_pointer_reads_match_full_snapshot_and_fallback_on_broad_pointers() {
        let parent_id = uuid::Uuid::new_v4().to_string();
        let child_id = uuid::Uuid::new_v4().to_string();
        let missing_id = uuid::Uuid::new_v4().to_string();
        let scene_json = json!({
            "schema_version": 1,
            "id": uuid::Uuid::new_v4().to_string(),
            "label": "Targeted Read Fixture",
            "entities": {
                &parent_id: {
                    "label": "Parent",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {
                            "translation": [1.5, 2.25, -3.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        }
                    }
                },
                &child_id: {
                    "label": "Child",
                    "parent": &parent_id,
                    "components": {}
                }
            }
        });
        let scene = engine_model::Scene::from_json(&scene_json.to_string()).unwrap();
        let mut sim = Simulation::new(scene, 7).unwrap();
        sim.engine_mut().step(InputState::default()).unwrap();
        let full_snap = wire_value(&sim.engine().snapshot().unwrap()).unwrap();
        let mut cached_hash = None;

        let targeted_paths = [
            "/tick".to_string(),
            "/seed".to_string(),
            "/scene_revision".to_string(),
            "/state_hash".to_string(),
            "/fault".to_string(),
            "/scene/schema_version".to_string(),
            "/scene/id".to_string(),
            "/events".to_string(),
            format!("/scene/entities/{parent_id}/label"),
            format!("/scene/entities/{parent_id}/parent"),
            format!("/scene/entities/{child_id}/label"),
            format!("/scene/entities/{child_id}/parent"),
            format!("/scene/entities/{parent_id}/components/engine.transform3d@1"),
            format!("/scene/entities/{parent_id}/components/engine.transform3d@1/translation/1"),
            format!("/scene/entities/{child_id}/components/engine.transform3d@1"),
            format!("/scene/entities/{parent_id}/components/unknown.comp@1"),
            format!("/scene/entities/{missing_id}"),
            format!("/scene/entities/{missing_id}/label"),
            format!("/scene/entities/{parent_id}/unknown_field"),
            "/resources/unknown.resource@1".to_string(),
        ];
        for path in &targeted_paths {
            let actual = read_engine_pointer(sim.engine(), &mut cached_hash, path)
                .unwrap()
                .unwrap_or_else(|| panic!("expected targeted read for {path}"));
            let expected = full_snap.pointer(path).cloned();
            assert_eq!(actual, expected, "mismatch on pointer {path}");
        }
        assert_eq!(
            cached_hash.as_deref(),
            full_snap["state_hash"].as_str(),
            "streaming state_hash must match snapshot state_hash"
        );

        let broad_paths = [
            "".to_string(),
            "/scene".to_string(),
            "/scene/entities".to_string(),
            format!("/scene/entities/{parent_id}"),
            format!("/scene/entities/{parent_id}/components"),
            "/resources".to_string(),
            "/entities".to_string(),
        ];
        for path in &broad_paths {
            assert_eq!(
                read_engine_pointer(sim.engine(), &mut cached_hash, path).unwrap(),
                None,
                "broad pointer {path} must trigger full-snapshot fallback"
            );
        }
    }

    #[test]
    fn compact_scenario_fast_path_matches_full_projection_with_continuation() {
        let dir = tempfile::tempdir().unwrap();
        let entity_id = uuid::Uuid::new_v4().to_string();
        let scene_path = dir.path().join("main.scene.json");
        let scene = json!({
            "schema_version": 1,
            "id": uuid::Uuid::new_v4().to_string(),
            "label": "Compact Fast Path",
            "entities": {
                &entity_id: {
                    "label": "Anchor",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {
                            "translation": [3.0, 4.0, 5.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        }
                    }
                }
            }
        });
        std::fs::write(&scene_path, serde_json::to_vec(&scene).unwrap()).unwrap();
        let project = Project::open(dir.path()).unwrap();
        let paths = vec![
            "/tick".to_string(),
            format!("/scene/entities/{entity_id}/components/engine.transform3d@1/translation/0"),
            "/resources/missing@1".to_string(),
        ];
        let request: ScenarioRequest = serde_json::from_value(json!({
            "path": "main.scene.json",
            "ticks": 4,
            "seed": 11,
            "checkpoint_at": 2,
            "assertions": [
                {"path": "/tick", "op": "eq", "value": 4},
                {"path": format!("/scene/entities/{entity_id}/components/engine.transform3d@1/translation/2"), "op": "eq", "value": 5.0}
            ],
            "response": {"mode": "compact", "paths": paths}
        }))
        .unwrap();
        let prepared = PreparedScenario::load(&project, request).unwrap();
        let full = prepared.execute().unwrap();
        let expected_compact = response::compact_result(&full, &paths).unwrap();
        let actual_compact = prepared.execute_selected().unwrap();
        assert_eq!(actual_compact, expected_compact);
        assert_eq!(actual_compact["passed"], true);
        assert_eq!(actual_compact["continuation"]["passed"], true);
    }
}
