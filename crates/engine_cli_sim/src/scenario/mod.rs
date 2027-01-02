//! Transport-independent named-input execution and state assertions.
use crate::{CliError, wire_value};
use engine_core::{InputState, ValidationPolicy};
use engine_runtime::Simulation;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use std::sync::{Arc, OnceLock};

pub mod device;
#[cfg(feature = "full")]
pub mod explore;
pub mod invariants;
pub use invariants::Invariant;
mod numeric;
pub mod platform;
mod preparation;
pub mod response;
mod ui;
pub use numeric::NumericMode;
pub use platform::PlatformScenario;
pub use response::ScenarioResponse;
pub use response::compact_result;
pub use ui::UiObservation;

pub type AssetBytesLoader = Arc<dyn Fn(&str) -> Result<Vec<u8>, CliError> + Send + Sync>;

pub trait ScenarioProjectHost {
    fn asset_loader(&self) -> AssetBytesLoader;
    fn observation_guard_box(&self) -> Result<Box<dyn std::any::Any>, CliError>;
    fn authored_guard_box(&self) -> Result<Box<dyn std::any::Any>, CliError>;
    fn load_scenario_source_locked(
        &self,
        request: &ScenarioRequest,
        observation_only: bool,
    ) -> Result<(ScenarioSource, Value), CliError>;
    fn current_source_identity(&self, request: &ScenarioRequest) -> Result<Value, CliError>;
}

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
    /// Named expectations sampled after controls at every input boundary.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub invariants: Vec<Invariant>,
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

impl PlaytestScenario {
    /// Controls precede the state hash at every input boundary, including
    /// boundary zero and the boundary after the final input.
    pub(crate) fn apply_boundary(
        &self,
        engine: &mut engine_core::Engine,
        boundary: u32,
    ) -> Result<Option<Value>, CliError> {
        for pause in self.pauses.iter().filter(|p| p.at == boundary) {
            engine
                .set_player_paused(pause.paused)
                .map_err(crate::runtime_error)?;
        }
        self.check_hash(engine, boundary)
    }

    fn check_hash(
        &self,
        engine: &engine_core::Engine,
        boundary: u32,
    ) -> Result<Option<Value>, CliError> {
        if let Some(hashes) = &self.hashes {
            let expected = hashes.get(boundary as usize).ok_or_else(|| {
                CliError::new(
                    "invalid_playtest",
                    "Missing hash at the requested boundary",
                    json!({"input_boundary":boundary}),
                )
            })?;
            let actual = engine.state_hash().map_err(crate::runtime_error)?;
            if &actual != expected {
                return Ok(Some(json!({"code":"playtest_divergence",
                    "input_boundary":boundary,"tick":engine.tick(),"expected":expected,"actual":actual})));
            }
        }
        Ok(None)
    }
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

// Initialized on first ordinary scene start, outside the project observation
// lock. Only duplicate sources in one batch share decoded data. A startup
// failure belongs to that seed and must never be cached here.
type BatchScene = Arc<OnceLock<Result<engine_core::PreparedScene, String>>>;

/// Pin authored inputs once so repeated measurements cannot silently observe a
/// different document or world between runs. Runtime construction remains fresh.
#[derive(Clone)]
pub struct PreparedScenario {
    assets: AssetBytesLoader,
    pub request: ScenarioRequest,
    source: Arc<ScenarioSource>,
    batch_scene: Option<BatchScene>,
    metadata: Value,
    /// Full unless profiling or scene feedback opts in. This host setting
    /// stays outside the scenario request and its identity.
    validation: ValidationPolicy,
}

pub enum ScenarioSource {
    Scene(engine_model::Scene),
    Session(engine_runtime::session::WorldBundle),
}

pub enum ScenarioRuntime {
    Scene(Box<Simulation>),
    Session(Box<engine_runtime::session::WorldSession>),
}

/// One execution is shared by ordinary assertions and opt-in profiling. Timing
/// consumers may observe the runtime, but completion/fault semantics live here.
pub struct ScenarioRun {
    pub assets: AssetBytesLoader,
    pub runtime: ScenarioRuntime,
    pub metadata: Value,
    pub fault: Option<Value>,
    pub ui_observations: Vec<Value>,
    pub ui_start_boundary: u32,
    pub pages_admitted: bool,
}

pub fn validate_request(request: &ScenarioRequest) -> Result<(), CliError> {
    validate_replay_inputs(request)?;
    validate_assertions(&request.assertions).map_err(|mut error| {
        if request.assertions.is_empty() {
            error.details = json!({
                "example_assertions":[{"path":"/state_hash","op":"exists"}],
                "hint":"Use an exists assertion to read the actual value without predicting it. response.paths still needs an assertion. For a trace, use kiln why --scenario FILE --pointer PATH."
            });
        }
        error
    })?;
    invariants::validate(&request.invariants, request.ticks)?;
    ui::validate(request)
}

/// A causal query can inspect a tape without requiring a passing assertion.
/// Keep its input, checkpoint, pause, platform and hash bounds identical.
pub fn validate_replay_inputs(request: &ScenarioRequest) -> Result<(), CliError> {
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
    pub fn source(&self) -> &ScenarioSource {
        &self.source
    }

    pub fn source_arc(&self) -> &Arc<ScenarioSource> {
        &self.source
    }

    pub fn load(
        project: &impl ScenarioProjectHost,
        request: ScenarioRequest,
    ) -> Result<Self, CliError> {
        Self::load_with(project, request, false)
    }

    pub fn observe(
        project: &impl ScenarioProjectHost,
        request: ScenarioRequest,
    ) -> Result<Self, CliError> {
        Self::load_with(project, request, true)
    }

    /// Observe an already-validated request while the caller already holds
    /// `project.observation_guard()`, avoiding duplicate 100k-frame validation
    /// and nested guard checks across batch admissions.
    pub fn observe_validated_locked(
        project: &impl ScenarioProjectHost,
        request: ScenarioRequest,
    ) -> Result<Self, CliError> {
        Self::load_validated_locked(project, request, true)
    }

    /// Wrap an already-read scene model without reopening or reparsing the file.
    pub fn from_observed_scene(
        project: &impl ScenarioProjectHost,
        request: ScenarioRequest,
        loaded: crate::store::LoadedSceneModel,
    ) -> Result<Self, CliError> {
        validate_request(&request)?;
        let metadata = json!({
            "document_revision": loaded.document_revision,
            "scene_revision": loaded.model.revision(),
        });
        Ok(Self {
            assets: project.asset_loader(),
            request,
            source: Arc::new(ScenarioSource::Scene(loaded.model)),
            batch_scene: None,
            metadata,
            validation: ValidationPolicy::Full,
        })
    }

    /// A transaction validator has already pinned and hydrated this candidate.
    /// The source may not exist on disk. Never fall through to a live scene.
    #[cfg(feature = "full")]
    pub fn from_pinned_source(
        request: ScenarioRequest,
        source: ScenarioSource,
        document_revision: String,
        assets: AssetBytesLoader,
    ) -> Result<Self, CliError> {
        validate_request(&request)?;
        if matches!(source, ScenarioSource::Scene(_)) != (request.mode == ScenarioMode::Scene) {
            return Err(CliError::new(
                "scenario_source_mismatch",
                "Pinned scenario mode differs",
                json!({}),
            ));
        }
        Ok(Self {
            assets,
            request,
            source: Arc::new(source),
            batch_scene: None,
            metadata: json!({"document_revision":document_revision}),
            validation: ValidationPolicy::Full,
        })
    }

    fn load_with(
        project: &impl ScenarioProjectHost,
        request: ScenarioRequest,
        observation_only: bool,
    ) -> Result<Self, CliError> {
        validate_request(&request)?;
        let _guard = if observation_only {
            project.observation_guard_box()?
        } else {
            project.authored_guard_box()?
        };
        Self::load_validated_locked(project, request, observation_only)
    }

    fn load_validated_locked(
        project: &impl ScenarioProjectHost,
        request: ScenarioRequest,
        observation_only: bool,
    ) -> Result<Self, CliError> {
        let (source, metadata) = project.load_scenario_source_locked(&request, observation_only)?;
        Ok(Self {
            assets: project.asset_loader(),
            request,
            source: Arc::new(source),
            batch_scene: None,
            metadata,
            validation: ValidationPolicy::Full,
        })
    }

    pub fn set_validation(&mut self, policy: ValidationPolicy) {
        self.validation = policy;
    }

    /// Reuse the bundled runtime's immutable registration across repeated starts
    /// of this pinned scene. Application factories still run for each start.
    pub fn enable_repeated_starts(&mut self) {
        self.batch_scene.get_or_insert_default();
    }

    pub fn start(&self) -> Result<ScenarioRun, CliError> {
        let runtime = match self.source.as_ref() {
            ScenarioSource::Scene(scene) => {
                let seed = self.request.seed;
                let checkpoint = self
                    .request
                    .playtest
                    .as_ref()
                    .and_then(|t| t.checkpoint.as_ref());
                let sim = match (checkpoint, &self.batch_scene) {
                    (save, Some(entry))
                        if engine_runtime::installed_application().is_none()
                            && seed <= u64::from(u32::MAX) =>
                    {
                        entry
                            .get_or_init(|| Simulation::prepare_scene(scene.clone()))
                            .as_ref()
                            .map_err(Clone::clone)
                            .and_then(|prepared| match save {
                                Some(save) => prepared.restore_checkpoint(save.clone()),
                                None => prepared.build(seed),
                            })
                            .map(Simulation::from_engine)
                    }
                    (Some(save), _) => Simulation::from_checkpoint(scene.clone(), save.clone()),
                    (None, _) => Simulation::new(scene.clone(), seed),
                };
                ScenarioRuntime::Scene(Box::new(sim.map_err(crate::runtime_error)?))
            }
            ScenarioSource::Session(bundle) => ScenarioRuntime::Session(Box::new(
                engine_runtime::session::WorldSession::new(bundle.clone(), self.request.seed)
                    .map_err(|error| CliError::new(&error.code, error.message, error.details))?,
            )),
        };
        let mut runtime = runtime;
        if self.validation != ValidationPolicy::Full {
            match &mut runtime {
                ScenarioRuntime::Scene(sim) => {
                    sim.engine_mut().set_validation_policy(self.validation)
                }
                ScenarioRuntime::Session(session) => session.set_validation_policy(self.validation),
            }
            .map_err(crate::runtime_error)?;
        }
        let mut run = ScenarioRun {
            assets: self.assets.clone(),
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

    pub fn execute_selected(&self) -> Result<Value, CliError> {
        self.execute_selected_observed(&mut |_, _| Ok(()))
    }

    pub fn execute(&self) -> Result<Value, CliError> {
        self.execute_observed(&mut |_, _| Ok(()))
    }

    /// Execute with compact selection applied even when the authored request left
    /// `response` unset (preserving any authored compact `paths`).
    pub fn execute_compact_default(&self) -> Result<Value, CliError> {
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
    pub fn execute_compact_if_passing(&self) -> Result<Value, CliError> {
        self.execute_compact_if_passing_observed(&mut |_, _| Ok(()))
    }

    pub fn execute_compact_if_passing_observed(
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
    pub fn execute_selected_observed(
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
    pub fn execute_against_reference(
        &self,
        reference: &Value,
        reference_presentation_hash: Option<&str>,
    ) -> Result<(Value, bool), CliError> {
        if self.request.platform.is_some()
            || self.request.checkpoint_at.is_some()
            || !self.request.invariants.is_empty()
            || !self.request.ui_observations.is_empty()
            || self.request.playtest.is_some()
            || reference_presentation_hash.is_none()
            || !reference["fault"].is_null()
        {
            let result = self.execute()?;
            let matches = result["snapshot"] == reference["snapshot"]
                && result["fault"] == reference["fault"]
                && result["invariants"] == reference["invariants"];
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

    pub fn execute_observed(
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
        let mut monitor = (!self.request.invariants.is_empty()).then(invariants::Monitor::default);
        for boundary in 0..=self.request.ticks {
            if let Some(tape) = &self.request.playtest {
                let ScenarioRuntime::Scene(simulation) = &mut run.runtime else {
                    unreachable!()
                };
                if let Some(fault) = tape.apply_boundary(simulation.engine_mut(), boundary)? {
                    run.fault = Some(fault);
                    break;
                }
            }
            if self.request.checkpoint_at == Some(boundary) {
                let (saved, runtime) = run.runtime.saved_continuation(materialize_save)?;
                save = saved;
                continuation = Some(ScenarioRun {
                    assets: self.assets.clone(),
                    runtime,
                    metadata: self.metadata.clone(),
                    fault: None,
                    ui_observations: vec![],
                    ui_start_boundary: boundary,
                    pages_admitted: true,
                });
            }
            if let (Some(tape), Some(restored)) = (&self.request.playtest, &mut continuation) {
                let ScenarioRuntime::Scene(simulation) = &mut restored.runtime else {
                    unreachable!()
                };
                // The save already includes controls from its own boundary.
                // Compare immediately, before a later input can mask a bad restore.
                let fault = if self.request.checkpoint_at == Some(boundary) {
                    tape.check_hash(simulation.engine(), boundary)?
                } else {
                    tape.apply_boundary(simulation.engine_mut(), boundary)?
                };
                if fault.is_some() {
                    restored.fault = fault;
                    break;
                }
            }
            if !self.request.ui_observations.is_empty() {
                run.observe_ui(&self.request, boundary, &mut ui_bytes)?;
                if let Some(restored) = &mut continuation {
                    restored.observe_ui(&self.request, boundary, &mut ui_bytes)?;
                }
            }
            if let Some(monitor) = &mut monitor {
                monitor.sample(&self.request, boundary, &run, continuation.as_ref())?;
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
        if let Some(monitor) = monitor {
            monitor.finish(&self.request, &mut run);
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
            // Both runs may fail the very same gameplay assertion. Report state
            // agreement independently, even then. A missing snapshot proves nothing.
            let state_matches = (!result["snapshot"].is_null() && !restored["snapshot"].is_null())
                .then(|| semantic_equal(&result["snapshot"], &restored["snapshot"]));
            let mut passed = restored["passed"] == true && state_matches == Some(true);
            let mut evidence = json!({
                "checkpoint_at": checkpoint,
                "state_matches": state_matches,
                "restored_passed": restored["passed"],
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
            if !self.request.invariants.is_empty() {
                let matched = result["invariants"]["restore_divergence"].is_null()
                    && result["invariants"]["boundaries"] == self.request.ticks + 1;
                evidence["invariant_states_match"] = json!(matched);
                passed &= matched;
            }
            evidence["passed"] = Value::Bool(passed);
            result["continuation"] = evidence;
            result["passed"] = Value::Bool(result["passed"] == true && passed);
        }
        Ok(result)
    }
}

impl ScenarioRuntime {
    pub fn input_at(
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
    pub fn saved_continuation(&self, materialize_save: bool) -> Result<(Value, Self), CliError> {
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
    pub fn admit_pages(&mut self, assets: &AssetBytesLoader) -> Result<(), Value> {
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
        let asset_ids: std::collections::BTreeSet<_> = plan
            .owners
            .iter()
            .flat_map(|p| p.assets.iter())
            .chain(plan.terrain.iter().flat_map(|p| p.assets.iter()))
            .collect();
        let pages = asset_ids
            .into_iter()
            .map(|id| {
                let bytes = assets(id)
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
    pub fn state_hash(&self) -> Result<String, String> {
        match self {
            Self::Scene(simulation) => simulation.engine().state_hash(),
            Self::Session(session) => session.state_hash(),
        }
    }

    /// Streaming canonical hash of the published presentation rows (`entities`).
    pub fn presentation_hash(&self) -> Result<String, CliError> {
        let rows = match self {
            Self::Scene(simulation) => simulation.engine().presentation_ref(),
            Self::Session(session) => session.active().engine().presentation_ref(),
        };
        engine_core::canonical_hash(&rows).map_err(crate::runtime_error)
    }

    pub fn tick_value(&self) -> Value {
        match self {
            Self::Scene(simulation) => json!(simulation.engine().tick()),
            Self::Session(session) => json!(session.session_tick()),
        }
    }

    /// Targeted live pointer read. Returns `Ok(None)` when `path` is broad/unsupported
    /// and the caller should fall back to full snapshot materialization.
    pub fn read_pointer(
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
    pub fn step(&mut self, input: InputState) -> Result<(), Value> {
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
    pub fn admit_pages(&mut self) -> Result<(), Value> {
        self.runtime.admit_pages(&self.assets)?;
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

    /// Complete-world check of a non-Full run before its result is read: the last
    /// steps after a forced point saw only component-local checks. A failure is the
    /// run's fault, as a faulting step records it. Full runs never call this.
    pub fn close_validation(&mut self) {
        if self.fault.is_some() {
            return;
        }
        self.fault = match &mut self.runtime {
            ScenarioRuntime::Scene(sim)
                if sim.engine().validation_policy() != ValidationPolicy::Full =>
            {
                sim.engine_mut().validate_full().err().map(Value::String)
            }
            ScenarioRuntime::Session(session)
                if session.active().engine().validation_policy() != ValidationPolicy::Full =>
            {
                session.validate_full().err().map(session_fault)
            }
            _ => None,
        };
    }

    pub fn finish(mut self, request: &ScenarioRequest) -> Result<Value, CliError> {
        self.metadata["catalog"] = match &self.runtime {
            ScenarioRuntime::Scene(simulation) => simulation.catalog(),
            ScenarioRuntime::Session(session) => session.active().catalog(),
        };
        let mut result = self.finish_state(request)?;
        if !request.invariants.is_empty() && result["invariants"]["passed"] != true {
            result["passed"] = Value::Bool(false);
        }
        Ok(result)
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
        if !request.invariants.is_empty()
            || self.fault.is_some()
            || (only_if_passing && !request.ui_observations.is_empty())
        {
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
                // Both simulation and presentation hashes matched above.
                "state_matches": true,
                "restored_passed": cont_passed,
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
    pub fn finish_for_profile(
        mut self,
        request: &ScenarioRequest,
        reference: &Value,
        reference_snapshot_digest: Option<&str>,
        reference_presentation_hash: Option<&str>,
    ) -> Result<(Value, bool), CliError> {
        if self.fault.is_none()
            && reference["fault"].is_null()
            && request.ui_observations.is_empty()
            && request.invariants.is_empty()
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
        let matches = result["snapshot"] == reference["snapshot"]
            && result["fault"] == reference["fault"]
            && result["invariants"] == reference["invariants"];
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

pub fn session_fault(error: engine_runtime::session::SessionError) -> Value {
    // SessionError contains only serializable protocol data.
    serde_json::to_value(error).expect("session fault serializes")
}

/// Native execution has no GPU/audio admission stage. Both scenario and profile
/// use this same activation rule after a successful logical tick.
pub fn activate_session(session: &mut engine_runtime::session::WorldSession) -> Result<(), Value> {
    if session.status().pending.is_some() {
        session.activate_pending().map_err(session_fault)
    } else {
        Ok(())
    }
}

pub fn run(
    project: &impl ScenarioProjectHost,
    request: ScenarioRequest,
) -> Result<Value, CliError> {
    let prepared = PreparedScenario::load(project, request)?;
    prepared.execute_selected()
}

fn valid_pointer(path: &str) -> bool {
    path.len() <= 4096 && (path.is_empty() || path.starts_with('/')) && valid_escapes(path)
}

pub fn validate_assertions(assertions: &[Assertion]) -> Result<(), CliError> {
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

pub fn evaluate_assertions(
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

pub fn evaluate_live_assertions<F>(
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

mod pointers;
#[cfg(feature = "full")]
pub use pointers::is_targeted_pointer;
#[cfg(feature = "full")]
pub use pointers::request_schema;
use pointers::valid_escapes;
pub use pointers::{read_engine_pointer, read_session_pointer};

// Match the engine's browser-compatible JSON identity: 1 and 1.0 (also
// nested values and signed zero) are equal without introducing an epsilon.
pub fn semantic_equal(actual: &Value, expected: &Value) -> bool {
    actual == expected
        || engine_core::canonical_hash(actual)
            .ok()
            .zip(engine_core::canonical_hash(expected).ok())
            .is_some_and(|(actual, expected)| actual == expected)
}
