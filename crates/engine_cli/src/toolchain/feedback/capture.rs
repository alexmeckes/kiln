//! Optional native GPU observations of the original feedback execution.
use crate::{CliError, project::Project, scenario::ScenarioRuntime};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, fs, path::PathBuf};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FeedbackCapture {
    /// Input-frame boundary, which may differ from the simulation tick when paused.
    pub at: u32,
    pub output: PathBuf,
    pub width: u32,
    pub height: u32,
}

#[cfg(feature = "full-cli")]
impl FeedbackCapture {
    /// The CLI shorthand only expands requests. Normal capture admission still
    /// guards every output, boundary and size before building the worker.
    pub(crate) fn for_ui(
        observations: &[crate::scenario::UiObservation],
        directory: &std::path::Path,
    ) -> Result<Vec<Self>, CliError> {
        if observations.is_empty() {
            return Err(invalid(
                "--capture-ui requires scenario ui_observations. Use --captures for arbitrary frames.",
                json!({}),
            ));
        }
        let directory = directory
            .canonicalize()
            .map_err(|error| CliError::io(directory, error))?;
        observations.iter().enumerate().map(|(index, observation)| {
            let [width, height] = observation.viewport;
            if !observation.scroll.is_empty() || width.fract() != 0. || height.fract() != 0. {
                return Err(invalid(
                    "UI captures require whole-pixel viewports without layout-only scroll overrides",
                    json!({"index": index, "viewport": observation.viewport}),
                ));
            }
            let at = observation.at;
            Ok(Self {
                at,
                output: directory.join(format!("ui-{index:02}-at-{at}.png")),
                width: width as u32,
                height: height as u32,
            })
        }).collect()
    }
}

fn invalid(message: &str, details: Value) -> CliError {
    CliError::new("invalid_feedback_capture", message, details)
}

fn fresh_path(path: &std::path::Path) -> Result<PathBuf, CliError> {
    if !path.is_absolute() || path.as_os_str().len() > 4096 {
        return Err(invalid(
            "Capture output must be an absolute path of at most 4096 bytes",
            json!({"output":path}),
        ));
    }
    let name = path
        .file_name()
        .filter(|name| {
            std::path::Path::new(name)
                .extension()
                .is_some_and(|ext| ext == "png")
        })
        .ok_or_else(|| {
            invalid(
                "Capture output must name a PNG file",
                json!({"output":path}),
            )
        })?;
    let parent = path
        .parent()
        .unwrap()
        .canonicalize()
        .map_err(|cause| CliError::io(path, cause))?;
    if !parent.is_dir() {
        return Err(invalid(
            "Capture output parent must be an existing directory",
            json!({"output":path}),
        ));
    }
    let output = parent.join(name);
    match fs::symlink_metadata(&output) {
        Ok(_) => {
            return Err(CliError::new(
                "feedback_capture_exists",
                "Capture output already exists",
                json!({"output":output}),
            ));
        }
        Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => {}
        Err(cause) => return Err(CliError::io(&output, cause)),
    }
    Ok(output)
}

pub(crate) fn validate(requests: &[FeedbackCapture], ticks: u32) -> Result<(), CliError> {
    if requests.len() > 16 {
        return Err(invalid(
            "Native feedback permits at most 16 captures",
            json!({}),
        ));
    }
    let mut outputs = BTreeSet::new();
    for request in requests {
        if request.at > ticks
            || !(1..=2048).contains(&request.width)
            || !(1..=2048).contains(&request.height)
        {
            return Err(invalid(
                "Capture boundary must be within the scenario and dimensions must be 1–2048",
                json!({"capture":request,"ticks":ticks}),
            ));
        }
        let output = fresh_path(&request.output)?;
        let key = output.to_string_lossy().into_owned();
        let key = if cfg!(any(target_os = "windows", target_os = "macos")) {
            key.to_lowercase()
        } else {
            key
        };
        if !outputs.insert(key) {
            return Err(invalid(
                "Capture outputs must be distinct",
                json!({"output":output}),
            ));
        }
    }
    Ok(())
}

#[cfg(feature = "full-cli")]
pub(super) fn schema() -> Value {
    json!({"type":"array","maxItems":16,"items":{"type":"object","additionalProperties":false,
        "required":["at","output","width","height"],"properties":{
        "at":{"type":"integer","minimum":0},"output":{"type":"string","description":"Fresh absolute PNG path; parent directory must exist"},
        "width":{"type":"integer","minimum":1,"maximum":2048},"height":{"type":"integer","minimum":1,"maximum":2048}}}})
}

pub(crate) struct Observer {
    requests: Vec<FeedbackCapture>,
    receipts: Vec<Option<Value>>,
    #[cfg(feature = "native-capture")]
    provider: Option<Provider>,
    #[cfg(feature = "native-capture")]
    renderer: Option<engine_desktop::native_capture::NativeCapture>,
}

impl Observer {
    pub(crate) fn new(project: &Project, requests: &[FeedbackCapture]) -> Result<Self, CliError> {
        if requests.is_empty() {
            return Ok(Self::new_disabled());
        }
        #[cfg(not(feature = "native-capture"))]
        {
            let _ = project;
            Err(CliError::new(
                "native_capture_unavailable",
                "Feedback worker lacks the native-capture feature",
                json!({}),
            ))
        }
        #[cfg(feature = "native-capture")]
        {
            let mut requests = requests.to_vec();
            for request in &mut requests {
                request.output = fresh_path(&request.output)?;
            }
            let provider = Provider::new(project)?;
            Ok(Self {
                receipts: vec![None; requests.len()],
                requests,
                provider: Some(provider),
                renderer: None,
            })
        }
    }
    pub(super) fn new_disabled() -> Self {
        Self {
            requests: vec![],
            receipts: vec![],
            #[cfg(feature = "native-capture")]
            provider: None,
            #[cfg(feature = "native-capture")]
            renderer: None,
        }
    }
    pub(super) fn is_disabled(&self) -> bool {
        self.requests.is_empty()
    }
    pub(crate) fn observe(&mut self, at: u32, runtime: &ScenarioRuntime) -> Result<(), CliError> {
        #[cfg(not(feature = "native-capture"))]
        {
            let _ = (at, runtime);
            Ok(())
        }
        #[cfg(feature = "native-capture")]
        {
            use std::io::Write;
            for (index, request) in self
                .requests
                .iter()
                .enumerate()
                .filter(|(_, request)| request.at == at)
            {
                let started = std::time::Instant::now();
                let before = state_evidence(runtime)?;
                let capture_request = engine_desktop::native_capture::CaptureRequest {
                    size: [request.width, request.height],
                    ..Default::default()
                };
                capture_request.validate().map_err(capture_error)?;
                if self.renderer.is_none() {
                    self.renderer = Some(
                        engine_desktop::native_capture::NativeCapture::new(capture_request.size)
                            .map_err(capture_error)?,
                    );
                }
                let provider = self.provider.as_ref().unwrap();
                provider.verify()?;
                let engine = match runtime {
                    ScenarioRuntime::Scene(simulation) => simulation.engine(),
                    ScenarioRuntime::Session(session) => {
                        if session.status().pending.is_some() {
                            return Err(capture_error(
                                "Pending world transition cannot be captured",
                            ));
                        }
                        session.active().engine()
                    }
                };
                let captured = self
                    .renderer
                    .as_mut()
                    .unwrap()
                    .capture(engine, provider, &capture_request)
                    .map_err(capture_error)?;
                provider.verify()?;
                let after = state_evidence(runtime)?;
                if before != after {
                    return Err(CliError::new(
                        "feedback_capture_mutated_state",
                        "Capture changed complete authoritative state",
                        json!({"before":before,"after":after}),
                    ));
                }
                let png = captured.frame.png_bytes().map_err(capture_error)?;
                let mut file = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&request.output)
                    .map_err(|cause| CliError::io(&request.output, cause))?;
                file.write_all(&png)
                    .and_then(|()| file.sync_all())
                    .map_err(|cause| CliError::io(&request.output, cause))?;
                let mut receipt = captured.receipt;
                receipt["index"] = json!(index);
                receipt["at"] = json!(at);
                receipt["output"] = json!(request.output);
                receipt["png_sha256"] = json!(crate::store::digest(&png));
                receipt["state_before"] = before;
                receipt["state_after"] = after;
                receipt["state_unchanged"] = json!(true);
                receipt["elapsed_ms"] = json!(started.elapsed().as_secs_f64() * 1000.);
                self.receipts[index] = Some(receipt);
            }
            Ok(())
        }
    }
    pub(crate) fn capabilities(&self) -> Result<Value, CliError> {
        #[cfg(feature = "native-capture")]
        if let Some(renderer) = &self.renderer {
            return renderer.capabilities().map_err(capture_error);
        }
        Ok(Value::Null)
    }
    pub(crate) fn finish(&self) -> Result<Vec<Value>, CliError> {
        self.receipts
            .iter()
            .enumerate()
            .map(|(index, receipt)| {
                receipt.clone().ok_or_else(|| {
                    CliError::new(
                        "feedback_capture_missing",
                        "Scenario stopped before a requested capture boundary",
                        json!({"capture":self.requests[index]}),
                    )
                })
            })
            .collect()
    }
    pub(crate) fn verify_sources(&self) -> Result<(), CliError> {
        #[cfg(feature = "native-capture")]
        if let Some(provider) = &self.provider {
            provider.verify()?;
        }
        Ok(())
    }
}

#[cfg(feature = "native-capture")]
fn capture_error(error: impl std::fmt::Display) -> CliError {
    CliError::new("native_capture_failed", error.to_string(), json!({}))
}

#[cfg(feature = "native-capture")]
pub(crate) fn state_evidence(runtime: &ScenarioRuntime) -> Result<Value, CliError> {
    let (snapshot, checkpoint) = match runtime {
        ScenarioRuntime::Scene(simulation) => (
            crate::wire_value(
                &simulation
                    .engine()
                    .snapshot()
                    .map_err(crate::runtime_error)?,
            )?,
            crate::wire_value(
                &simulation
                    .save_game("Native feedback capture")
                    .map_err(crate::runtime_error)?,
            )?,
        ),
        ScenarioRuntime::Session(session) => (
            crate::wire_value(&session.snapshot().map_err(crate::runtime_error)?)?,
            crate::wire_value(
                &session
                    .save_game("Native feedback capture")
                    .map_err(|error| crate::runtime_error(error.to_string()))?,
            )?,
        ),
    };
    Ok(
        json!({"snapshot_sha256":crate::store::json_digest(&snapshot)?,
        "checkpoint_sha256":crate::store::json_digest(&checkpoint)?}),
    )
}

#[cfg(feature = "native-capture")]
pub(crate) struct Provider {
    project: Project,
    assets: Vec<Value>,
    consumed: std::cell::RefCell<BTreeSet<String>>,
}
#[cfg(feature = "native-capture")]
impl Provider {
    pub(crate) fn new(project: &Project) -> Result<Self, CliError> {
        Ok(Self {
            project: project.clone(),
            assets: project.assets()?,
            consumed: std::cell::RefCell::new(BTreeSet::new()),
        })
    }
    pub(crate) fn verify(&self) -> Result<(), CliError> {
        if self.assets != self.project.assets()? {
            return Err(CliError::new(
                "feedback_source_changed",
                "Capture asset catalog changed during feedback",
                json!({}),
            ));
        }
        // asset_bytes verifies content IDs against actual bytes, not timestamps.
        for asset in self.consumed.borrow().iter() {
            self.project.asset_bytes(asset)?;
        }
        Ok(())
    }
}
#[cfg(feature = "native-capture")]
impl engine_desktop::native_capture::CaptureAssetProvider for Provider {
    fn assets(&self) -> engine_desktop::Result<Vec<engine_desktop::native_capture::CaptureAsset>> {
        self.assets
            .iter()
            .map(|asset| {
                Ok(engine_desktop::native_capture::CaptureAsset {
                    asset_id: asset["asset_id"].as_str().ok_or("Missing asset ID")?.into(),
                    kind: asset["kind"].as_str().ok_or("Missing asset kind")?.into(),
                    bytes: asset["bytes"].as_u64().ok_or("Missing asset byte count")?,
                })
            })
            .collect()
    }
    fn read(&self, asset_id: &str) -> engine_desktop::Result<Vec<u8>> {
        if !self
            .assets
            .iter()
            .any(|asset| asset["asset_id"] == asset_id)
        {
            return Err("Capture requested an unobserved asset".into());
        }
        let bytes = self
            .project
            .asset_bytes(asset_id)
            .map_err(|error| error.to_string())?;
        self.consumed.borrow_mut().insert(asset_id.into());
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scenario::{PreparedScenario, ScenarioRequest};

    fn capture(output: PathBuf) -> FeedbackCapture {
        FeedbackCapture {
            at: 1,
            output,
            width: 63,
            height: 17,
        }
    }

    #[test]
    fn ui_captures_keep_request_order_and_reject_unrepresentable_layouts() {
        let temporary = tempfile::tempdir().unwrap();
        let directory = temporary.path();
        let mut rows: Vec<crate::scenario::UiObservation> = serde_json::from_value(json!([
            {"at": 5, "viewport":[390,844], "assertions":[]},
            {"at": 0, "viewport":[1280,720], "assertions":[]},
            {"at": 5, "viewport":[390,844], "assertions":[]}
        ]))
        .unwrap();
        let requests = FeedbackCapture::for_ui(&rows, directory).unwrap();
        validate(&requests, 5).unwrap();
        assert_eq!(requests[0].at, 5);
        assert_eq!([requests[0].width, requests[0].height], [390, 844]);
        assert!(requests[1].output.ends_with("ui-01-at-0.png"));
        assert!(requests[2].output.ends_with("ui-02-at-5.png"));
        assert!(FeedbackCapture::for_ui(&[], directory).is_err());
        rows[0].viewport[0] = 390.5;
        assert!(FeedbackCapture::for_ui(&rows, directory).is_err());
        rows[0].viewport[0] = 390.;
        rows[0].scroll.insert("list".into(), [0., 1.]);
        assert!(FeedbackCapture::for_ui(&rows, directory).is_err());
        assert_eq!(directory.read_dir().unwrap().count(), 0);
    }

    #[test]
    fn captures_validate_bounds_and_fresh_outputs_without_gpu_or_build() {
        let temporary = tempfile::tempdir().unwrap();
        let output = temporary.path().join("frame.png");
        let valid = capture(output.clone());
        validate(std::slice::from_ref(&valid), 1).unwrap();
        for request in [
            FeedbackCapture {
                at: 2,
                ..valid.clone()
            },
            FeedbackCapture {
                width: 0,
                ..valid.clone()
            },
            FeedbackCapture {
                height: 2049,
                ..valid.clone()
            },
            FeedbackCapture {
                output: PathBuf::from("relative.png"),
                ..valid.clone()
            },
        ] {
            assert_eq!(
                validate(&[request], 1).unwrap_err().code,
                "invalid_feedback_capture"
            );
        }
        assert_eq!(
            validate(&vec![valid.clone(); 17], 1).unwrap_err().code,
            "invalid_feedback_capture"
        );
        assert_eq!(
            validate(&[valid.clone(), valid.clone()], 1)
                .unwrap_err()
                .code,
            "invalid_feedback_capture"
        );
        fs::write(&output, b"retained").unwrap();
        assert_eq!(
            validate(&[valid], 1).unwrap_err().code,
            "feedback_capture_exists"
        );
        assert_eq!(fs::read(&output).unwrap(), b"retained");
        assert!(!temporary.path().join(".engine").exists());
    }

    #[test]
    fn cpu_observer_is_disabled_without_assets_or_gpu_and_missing_capture_fails() {
        let temporary = tempfile::tempdir().unwrap();
        let project = Project::open(temporary.path()).unwrap();
        let observer = Observer::new(&project, &[]).unwrap();
        assert!(observer.is_disabled());
        assert!(observer.finish().unwrap().is_empty());
        assert_eq!(observer.capabilities().unwrap(), Value::Null);
        observer.verify_sources().unwrap();
        let mut missing = Observer::new_disabled();
        missing
            .requests
            .push(capture(temporary.path().join("missing.png")));
        missing.receipts.push(None);
        assert_eq!(
            missing.finish().unwrap_err().code,
            "feedback_capture_missing"
        );
        assert!(!temporary.path().join("missing.png").exists());
    }

    #[test]
    fn original_boundary_observer_runs_after_pause_and_keeps_exact_continuation() {
        std::thread::spawn(|| {
            fn application() -> Result<engine_core::EngineBuilder, String> {
                let mut builder = engine_core::EngineBuilder::new();
                builder.add_plugin(engine_features::FeaturesPlugin)?;
                builder.enable_player_controls("pause")?;
                Ok(builder)
            }
            engine_runtime::install_application(application).unwrap();
            let temporary = tempfile::tempdir().unwrap();
            let scene = json!({
                "schema_version": 1,
                "id": uuid::Uuid::new_v4(),
                "label": "Boundary",
                "entities": {}
            });
            fs::write(
                temporary.path().join("main.scene.json"),
                serde_json::to_vec(&scene).unwrap(),
            )
            .unwrap();
            let project = Project::open(temporary.path()).unwrap();
            let request: ScenarioRequest = serde_json::from_value(json!({
                "path":"main.scene.json","ticks":3,"checkpoint_at":1,
                "assertions":[{"path":"/tick","op":"eq","value":2}],
                "actions":[{"actions":{}},{"actions":{}},{"actions":{}}],
                "playtest":{"pauses":[{"at":1,"paused":true},{"at":2,"paused":false}]},
                "ui_observations":[{"at":1,"viewport":[63,17],
                    "assertions":[{"path":"/viewport","op":"eq","value":[63,17]}]}]
            }))
            .unwrap();
            let prepared = PreparedScenario::observe(&project, request).unwrap();
            let original = prepared.execute_selected().unwrap();
            let mut seen = vec![];
            let observed = prepared
                .execute_selected_observed(&mut |at, runtime| {
                    let ScenarioRuntime::Scene(simulation) = runtime else {
                        panic!("scene expected")
                    };
                    seen.push((at, simulation.engine().tick()));
                    Ok(())
                })
                .unwrap();
            assert_eq!(seen, vec![(0, 0), (1, 1), (2, 1), (3, 2)]);
            assert_eq!(observed, original);
            assert_eq!(observed["continuation"]["passed"], true);
            assert_eq!(observed["continuation"]["ui_observations_match"], true);
        })
        .join()
        .unwrap();
    }

    #[cfg(feature = "native-capture")]
    #[test]
    fn capture_asset_guards_reject_catalog_changes_and_same_size_corruption() {
        use engine_desktop::native_capture::CaptureAssetProvider as _;

        let temporary = tempfile::tempdir().unwrap();
        let project = Project::open(temporary.path()).unwrap();
        let texture = include_bytes!("../../../../../test-assets/particles/atlas.png");
        let imported = project.import_asset(texture).unwrap();
        let asset_id = imported["asset_id"].as_str().unwrap();
        let path = temporary.path().join(imported["path"].as_str().unwrap());
        let provider = Provider {
            project: project.clone(),
            assets: project.assets().unwrap(),
            consumed: std::cell::RefCell::new(BTreeSet::new()),
        };
        assert_eq!(
            provider.read(asset_id).unwrap().as_slice(),
            texture.as_slice()
        );
        provider.verify().unwrap();

        let added = project
            .import_asset(include_bytes!(
                "../../../../../test-assets/environment/warm.png"
            ))
            .unwrap();
        assert_eq!(
            provider.verify().unwrap_err().code,
            "feedback_source_changed"
        );
        fs::remove_file(temporary.path().join(added["path"].as_str().unwrap())).unwrap();
        provider.verify().unwrap();
        fs::remove_file(&path).unwrap();
        assert_eq!(
            provider.verify().unwrap_err().code,
            "feedback_source_changed"
        );
        fs::write(&path, texture).unwrap();
        provider.verify().unwrap();

        let metadata = fs::metadata(&path).unwrap();
        let mut corrupted = texture.to_vec();
        *corrupted.last_mut().unwrap() ^= 1;
        fs::write(&path, &corrupted).unwrap();
        // Windows only changes timestamps through a handle opened for writing.
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(
                fs::FileTimes::new()
                    .set_accessed(metadata.accessed().unwrap())
                    .set_modified(metadata.modified().unwrap()),
            )
            .unwrap();
        assert_eq!(fs::metadata(&path).unwrap().len(), metadata.len());
        assert_eq!(
            fs::metadata(&path).unwrap().modified().unwrap(),
            metadata.modified().unwrap()
        );
        assert_eq!(provider.assets, project.assets().unwrap());
        assert_eq!(provider.verify().unwrap_err().code, "asset_corrupt");
    }

    #[test]
    fn public_capture_schema_is_explicit_and_scenario_contract_stays_separate() {
        assert!(super::super::request_schema()["properties"]["captures"].is_object());
        assert!(
            crate::scenario::request_schema()["properties"]
                .get("captures")
                .is_none()
        );
        let malformed = json!({"at":0,"output":"/tmp/frame.png","width":1,"height":1,"alpha":0.5});
        assert!(serde_json::from_value::<FeedbackCapture>(malformed).is_err());
    }
}
