//! Opt-in local iteration over changed scenarios. Cache entries are hints for
//! selection only. Never use one as acceptance, publication or parity evidence.
use crate::{
    CliError,
    playtest::BatchSource,
    project::Project,
    regression_suite::{self, SuitePin},
    scenario::{self, PreparedScenario, ScenarioMode},
    toolchain,
};
use engine_cli_core::{
    atomic_write_json_bounded, create_durable_directory, digest, file_digest, history_file_exists,
    json_digest, read_bounded,
};
use engine_core::effects::Effects;
use engine_features::script_vm::{SCRIPT, analyze_effects};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf, sync::OnceLock};

const CACHE_LIMIT: u64 = 512 * 1024;
const CACHE_NAME: &str = "changed-scenarios-v1.json";

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Dependencies {
    manifest: String,
    runtime: String,
    scenario: String,
    source: String,
    assets: String,
    effects: String,
}

impl Dependencies {
    fn changes(&self, prior: Option<&Self>) -> Vec<&'static str> {
        let Some(prior) = prior else {
            return vec!["no_passing_baseline"];
        };
        let mut changed = vec![];
        for (name, a, b) in [
            ("manifest", &self.manifest, &prior.manifest),
            ("runtime", &self.runtime, &prior.runtime),
            ("scenario", &self.scenario, &prior.scenario),
            ("source", &self.source, &prior.source),
            ("assets", &self.assets, &prior.assets),
            ("effects", &self.effects, &prior.effects),
        ] {
            if a != b {
                changed.push(name);
            }
        }
        changed
    }
}

type Entries = BTreeMap<String, Dependencies>;
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Baseline {
    version: u32,
    entries: Entries,
    checksum: String,
}

fn cache_path(project: &Project) -> Result<PathBuf, CliError> {
    let engine = project.root().join(".engine");
    create_durable_directory(&engine)?;
    let dir = engine.join("evidence");
    create_durable_directory(&dir)?;
    let path = dir.join(CACHE_NAME);
    history_file_exists(&path)?;
    Ok(path)
}

fn load_baseline(project: &Project) -> Result<(Entries, &'static str), CliError> {
    let path = cache_path(project)?;
    if !history_file_exists(&path)? {
        return Ok((Entries::new(), "absent"));
    }
    let bytes = match read_bounded(&path, CACHE_LIMIT) {
        Ok(bytes) => bytes,
        Err(e) if e.code == "size_limit" => return Ok((Entries::new(), "invalid")),
        Err(e) => return Err(e),
    };
    if let Ok(saved) = serde_json::from_slice::<Baseline>(&bytes)
        && saved.version == 1
        && saved.entries.len() <= 128
        && saved.checksum == json_digest(&(saved.version, &saved.entries))?
    {
        return Ok((saved.entries, "valid"));
    }
    Ok((Entries::new(), "invalid"))
}

// The executable includes the script VM and driver, both outside a game's
// simulation identity. with_selected verifies the published executable's
// digest on both sides of evaluation. For the stock CLI, hash once per process.
pub(super) fn runtime_identity(
    project: &Project,
    build: Option<&Value>,
) -> Result<String, CliError> {
    static PROGRAM: OnceLock<Result<String, String>> = OnceLock::new();
    let program = match build {
        Some(verified) => verified["provenance"]["payloads"]["native"]
            .as_str()
            .ok_or_else(|| crate::runtime_error("Missing verified native digest".into()))?,
        None => PROGRAM
            .get_or_init(|| {
                let path = std::env::current_exe().map_err(|e| e.to_string())?;
                file_digest(&path).map_err(|e| e.message)
            })
            .as_deref()
            .map_err(|reason| crate::runtime_error(reason.to_owned()))?,
    };
    let identities = crate::wire_value(
        &engine_runtime::application_identities().map_err(crate::runtime_error)?,
    )?;
    if let Some(build) = build
        && (build["identities"]["simulation"] != identities["simulation"]
            || build["identities"]["authoring"] != identities["authoring"])
    {
        return Err(CliError::new(
            "application_identity_mismatch",
            "Selected build and registered application differ",
            json!({}),
        ));
    }
    json_digest(&(
        project.root(),
        program,
        identities,
        build.map(|b| &b["build_id"]),
    ))
}

struct SceneInputs {
    first: usize,
    source: BatchSource,
    assets: String,
    effects: Effects,
    streaming: bool,
}

impl SceneInputs {
    fn observe(
        project: &Project,
        case: &scenario::ScenarioRequest,
        first: usize,
    ) -> Result<(Self, PreparedScenario), CliError> {
        let (source, loaded) = BatchSource::observe(project, Some(&case.path))?;
        let mut effects = Effects::default();
        let mut streaming = false;
        for entity in loaded.model.entities.values() {
            let components = &entity.components;
            streaming |= components.contains_key(engine_features::terrain::stream::TERRAIN_STREAM)
                || components.contains_key(engine_features::chunked_tiles::CHUNKED_LEVEL_MAP);
            if let Some(script) = components.get(SCRIPT) {
                match script["source"]
                    .as_str()
                    .and_then(|s| analyze_effects(s).ok())
                {
                    Some(found) => effects.include(&found),
                    None => effects.opaque = true,
                }
            }
        }
        let assets = json_digest(&source.assets)?;
        let prepared = PreparedScenario::from_observed_scene(project, case.clone(), loaded)?;
        Ok((
            Self {
                first,
                source,
                assets,
                effects,
                streaming,
            },
            prepared,
        ))
    }
}

/// Pin all inputs together. No gameplay callback runs under a source lock.
struct Inputs {
    suite: SuitePin,
    scenes: BTreeMap<String, SceneInputs>,
    prepared: Vec<PreparedScenario>,
    runtime: String,
    manifest: String,
}

impl Inputs {
    fn observe(
        project: &Project,
        build: Option<&Value>,
    ) -> Result<(Self, Entries, &'static str), CliError> {
        let (suite, manifest, prior, status) = {
            let _guard = project.observation_guard()?;
            let suite = regression_suite::observe_declared(project.root())?;
            let manifest = project.manifest_revision()?.ok_or_else(|| {
                CliError::new(
                    "manifest_required",
                    "Changed-scenario checks require engine.toml and declared tests",
                    json!({}),
                )
            })?;
            if suite.scenarios.is_empty() {
                return Err(CliError::new(
                    "no_scenarios",
                    "Declare at least one scenario in engine.toml",
                    json!({}),
                ));
            }
            if suite
                .scenarios
                .iter()
                .map(|s| u64::from(s.request.ticks))
                .sum::<u64>()
                > 100_000
            {
                return Err(CliError::new(
                    "tick_limit",
                    "Changed-scenario feedback accepts up to 100000 declared inputs. Run the full suite for larger projects.",
                    json!({}),
                ));
            }
            let (prior, status) = load_baseline(project)?;
            (suite, manifest, prior, status)
        };
        let runtime = runtime_identity(project, build)?;
        let mut scenes = BTreeMap::<String, SceneInputs>::new();
        let mut prepared = Vec::<PreparedScenario>::new();
        for item in &suite.scenarios {
            let case = &item.request;
            scenario::validate_request(case)?;
            let scenario = if case.mode == ScenarioMode::Session {
                PreparedScenario::observe(project, case.clone())?
            } else if let Some(scene) = scenes.get(&case.path) {
                let mut shared = prepared[scene.first].clone();
                shared.request = case.clone();
                shared
            } else {
                let (scene, prepared) = SceneInputs::observe(project, case, prepared.len())?;
                scenes.insert(case.path.clone(), scene);
                prepared
            };
            prepared.push(scenario);
        }
        let inputs = Self {
            suite,
            scenes,
            prepared,
            runtime,
            manifest,
        };
        inputs.verify(project)?;
        Ok((inputs, prior, status))
    }

    fn verify(&self, project: &Project) -> Result<(), CliError> {
        let _guard = project.observation_guard()?;
        let current = regression_suite::observe_declared(project.root())?;
        if current.suite_id != self.suite.suite_id
            || project.manifest_revision()?.as_ref() != Some(&self.manifest)
        {
            return Err(CliError::new(
                "test_suite_conflict",
                "Declared tests changed during iteration. Rerun the suite.",
                json!({}),
            ));
        }
        PreparedScenario::verify_batch_sources(project, &self.prepared)?;
        for scene in self.scenes.values() {
            scene.source.verify(project)?;
        }
        Ok(())
    }
}

struct Pending {
    inputs: Inputs,
    entries: Entries,
    report: Value,
}

impl Pending {
    fn publish(self, project: &Project) -> Result<Value, CliError> {
        let _guard = project.observation_guard()?;
        self.inputs.verify(project)?;
        let path = cache_path(project)?;
        let baseline = Baseline {
            version: 1,
            checksum: json_digest(&(1, &self.entries))?,
            entries: self.entries,
        };
        atomic_write_json_bounded(&path, &baseline, CACHE_LIMIT, || {
            CliError::new(
                "baseline_too_large",
                "Changed-scenario baseline exceeds 512 KiB",
                json!({}),
            )
        })?;
        Ok(self.report)
    }
}

fn evaluate(project: &Project, build: Option<&Value>) -> Result<Pending, CliError> {
    let (inputs, prior, status) = Inputs::observe(project, build)?;
    let mut entries = Entries::new();
    let mut cases = Vec::new();
    let mut passed = true;
    let mut executed = 0;
    for (case, prepared) in inputs.suite.scenarios.iter().zip(&inputs.prepared) {
        let key = digest(case.path().as_bytes());
        let scene = inputs.scenes.get(&case.request.path);
        let dependencies = Dependencies {
            manifest: inputs.manifest.clone(),
            runtime: inputs.runtime.clone(),
            scenario: case.revision().to_owned(),
            source: json_digest(prepared.identity())?,
            assets: scene.map(|s| s.assets.clone()).unwrap_or_default(),
            effects: json_digest(&scene.map(|s| &s.effects))?,
        };
        let mut changes = dependencies.changes(prior.get(&key));
        // A read set cannot be inferred safely for these cases. Static effects
        // can disqualify reuse, but never allow a changed scene to be skipped.
        let always = match scene {
            _ if case.request.mode == ScenarioMode::Session => Some("session"),
            _ if case.request.platform.is_some() => Some("platform"),
            _ if case
                .request
                .playtest
                .as_ref()
                .is_some_and(|p| p.checkpoint.is_some()) =>
            {
                Some("checkpoint")
            }
            _ if engine_runtime::has_application() && build.is_none() => Some("embedded_factory"),
            Some(scene) if scene.streaming => Some("streaming"),
            Some(scene) if scene.effects.opaque => Some("opaque_script"),
            _ => None,
        };
        if let Some(reason) = always {
            changes.push(reason);
        }
        let mut row = json!({"path":case.path(),"scene":case.request.path,"reasons":changes,
            "dependency_digest":json_digest(&dependencies)?,
            "asset_count":scene.map(|s|s.source.assets.len()),"script_effects":scene.map(|s|&s.effects)});
        if changes.is_empty() {
            row["status"] = json!("unchanged");
            entries.insert(key, dependencies);
        } else {
            executed += 1;
            let result = prepared.execute_compact_default()?;
            if result["passed"] == true {
                if always.is_none() {
                    entries.insert(key, dependencies);
                }
            } else {
                passed = false;
            }
            row["status"] = json!("executed");
            row["result"] = result;
        }
        cases.push(row);
    }
    if inputs.runtime != runtime_identity(project, build)? {
        return Err(CliError::new(
            "test_build_conflict",
            "The runtime changed during iteration",
            json!({}),
        ));
    }
    let report = json!({"scope":"changed_scenarios","passed":passed,"full_acceptance":false,
        "rust_tests":"skipped","wasm":"skipped","baseline":status,
        "suite_id":inputs.suite.suite_id,"case_count":cases.len(),"executed":executed,
        "skipped":cases.len()-executed,"cases":cases});
    Ok(Pending {
        inputs,
        entries,
        report,
    })
}

pub(crate) fn selected(project: &Project) -> Result<Value, CliError> {
    crate::playtest::with_selected(project, |build| evaluate(project, Some(build)))?
        .publish(project)
}

impl Project {
    /// Local feedback only. Normal test, verify and change publication never
    /// accept these selection hints or skip cases based on them.
    pub fn test_changed(&self) -> Result<Value, CliError> {
        if !engine_runtime::has_application()
            && let Some(result) =
                toolchain::dispatch_read_only(self.root(), "test_changed", json!({}))
        {
            return result;
        }
        evaluate(self, None)?.publish(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn an_edit_after_execution_prevents_publication_even_when_all_cases_passed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("engine.toml"),
            r#"format_version = 1
name = "Changed case"
runtime = "scripted"
entry_scene = "main.scene.json"
tests = ["case.json"]
"#,
        )
        .unwrap();
        fs::write(
            root.join("main.scene.json"),
            json!({
                "schema_version":1,"id":"baa00000-0000-4000-8000-000000000000",
                "label":"Test","entities":{}
            })
            .to_string(),
        )
        .unwrap();
        let case = root.join("case.json");
        let test = json!({"path":"main.scene.json", "ticks":1,
            "assertions":[{"path":"/tick","op":"eq","value":1}]});
        fs::write(&case, test.to_string()).unwrap();
        let project = Project::open(root).unwrap();
        let pending = evaluate(&project, None).unwrap();
        assert_eq!(pending.report["passed"], true);
        fs::write(case, format!("{test}\n")).unwrap();
        assert_eq!(
            pending.publish(&project).unwrap_err().code,
            "test_suite_conflict"
        );
        assert!(!cache_path(&project).unwrap().exists());
        let fresh = project.test_changed().unwrap();
        assert_eq!(fresh["executed"], 1);
        assert_eq!(fresh["baseline"], "absent");
    }
}
