use super::*;
use crate::{
    image_diff::ImageDiffOptions,
    scenario::{self, Assertion, PreparedScenario, ScenarioRuntime},
    toolchain::feedback::capture::{Provider, state_evidence},
};
use engine_desktop::native_capture::NativeCapture;
use evidence::{Frame, Record};
use std::collections::BTreeSet;

fn gpu_error(e: impl std::fmt::Display) -> CliError {
    CliError::new(
        "visual_capture_failed",
        e.to_string(),
        json!({"rendered":false,"hint":"Use a native adapter or a supported software GPU. Layout-only reports cannot satisfy visual checks."}),
    )
}

fn matches(runtime: &ScenarioRuntime, rule: &Assertion) -> Result<bool, CliError> {
    let rules = std::slice::from_ref(rule);
    let (mut session, mut active) = (None, None);
    let rows = scenario::evaluate_live_assertions(rules, false, |path| {
        runtime.read_pointer(&mut session, &mut active, path)
    })
    .map_err(crate::runtime_error)?;
    let rows = if let Some(rows) = rows {
        rows
    } else {
        let snapshot = match runtime {
            ScenarioRuntime::Scene(sim) => {
                wire_value(&sim.engine().snapshot().map_err(crate::runtime_error)?)?
            }
            ScenarioRuntime::Session(world) => {
                wire_value(&world.snapshot().map_err(crate::runtime_error)?)?
            }
        };
        scenario::evaluate_assertions(&snapshot, rules, false)
    };
    Ok(rows[0]["passed"] == true)
}

fn events(
    case: &VisualCase,
    found: &mut BTreeMap<String, u32>,
    at: u32,
    runtime: &ScenarioRuntime,
) -> Result<(), CliError> {
    for point in &case.checkpoints {
        if !found.contains_key(&point.name)
            && let Some(rule) = &point.when
            && matches(runtime, rule)?
        {
            found.insert(point.name.clone(), at);
        }
    }
    Ok(())
}

/// Freeze the first matching input before rendering, so its predecessor
/// can be sampled without submitting every tick to the GPU. Detect a changed
/// trigger on replay rather than silently moving the requested observation.
fn locate(
    case: &VisualCase,
    prepared: &PreparedScenario,
) -> Result<BTreeMap<String, u32>, CliError> {
    let mut found: BTreeMap<_, _> = case
        .checkpoints
        .iter()
        .filter_map(|p| p.at.map(|at| (p.name.clone(), at)))
        .collect();
    if found.len() < case.checkpoints.len() {
        prepared.execute_compact_if_passing_observed(&mut |at, runtime| {
            events(case, &mut found, at, runtime)
        })?;
    }
    Ok(found)
}

fn window(at: u32, end: u32) -> impl Iterator<Item = u32> {
    at.saturating_sub(1)..=at.saturating_add(1).min(end)
}

struct Capture<'a> {
    project: &'a Project,
    provider: Provider,
    renderer: NativeCapture,
    record: Record,
    checks: BTreeMap<String, Vec<Value>>,
    case: &'a VisualCase,
}

impl Capture<'_> {
    fn observe(&mut self, at: u32, runtime: &ScenarioRuntime) -> Result<(), CliError> {
        let record = &mut self.record;
        let viewport = record.viewport;
        let case = self.case;
        let points: Vec<_> = case
            .checkpoints
            .iter()
            .filter(|p| record.checkpoints.get(&p.name) == Some(&at))
            .collect();
        let ids = targets(points.iter().flat_map(|p| case.rules(p)));
        if ids.len() > 4 {
            return Err(invalid(
                "Coincident checkpoints may inspect at most four distinct entities",
            ));
        }
        let engine = match runtime {
            ScenarioRuntime::Scene(sim) => sim.engine(),
            ScenarioRuntime::Session(world) => {
                if world.status().pending.is_some() {
                    return Err(gpu_error("World transition has no completed frame"));
                }
                world.active().engine()
            }
        };
        let before = state_evidence(runtime)?;
        self.provider.verify()?;
        let shot = self
            .renderer
            .capture_inspected(engine, &self.provider, viewport, &ids)
            .map_err(gpu_error)?;
        let elements = measure::elements(self.project, engine, &shot, viewport)?;
        for point in points {
            let checks = case
                .rules(point)
                .map(|rule| measure::check(rule, &elements, viewport))
                .collect();
            self.checks.insert(point.name.clone(), checks);
        }
        self.provider.verify()?;
        if before != state_evidence(runtime)? {
            return Err(gpu_error("A capture changed the snapshot or save state"));
        }
        let png = shot.capture.frame.png_bytes().map_err(gpu_error)?;
        record.frames.push(Frame {
            at,
            tick: engine.tick(),
            camera: shot.capture.receipt["camera"].clone(),
            png_sha256: evidence::store(self.project.root(), &png, "png")?,
            pixel_sha256: shot.capture.frame.pixel_sha256(),
            state_hash: runtime.state_hash().map_err(crate::runtime_error)?,
            snapshot_sha256: before["snapshot_sha256"].as_str().unwrap().into(),
            checkpoint_sha256: before["checkpoint_sha256"].as_str().unwrap().into(),
        });
        Ok(())
    }
}

pub(super) fn run(
    batch: Source<'_>,
    policy: &VisualPlan,
    case: &VisualCase,
    prepared: &PreparedScenario,
    expected: Option<(u32, &str)>,
) -> Result<Value, CliError> {
    let project = batch.project;
    let root = project.root();
    let viewport = case.viewport.unwrap_or(policy.viewport);
    let scenario = &prepared.request;
    let anchors = locate(case, prepared)?;
    let requested: BTreeSet<_> = anchors
        .values()
        .flat_map(|&at| window(at, scenario.ticks))
        .collect();
    let renderer = NativeCapture::new_with_options(viewport, policy.software).map_err(gpu_error)?;
    let caps = renderer.capabilities().map_err(gpu_error)?;
    let provider = Provider::new(project)?;
    let record = Record {
        schema: "kiln.visual.frames@1".into(),
        path: scenario.path.clone(),
        seed: scenario.seed,
        tape_id: evidence::tape_id(scenario)?,
        scenario: scenario.clone(),
        source_id: json_digest(prepared.identity())?,
        runtime: batch.runtime.to_owned(),
        document_revision: prepared.identity()["document_revision"]
            .as_str()
            .map(str::to_owned),
        viewport,
        renderer: json!({"host":"native","backend":caps["backend"],"adapter":caps["adapter"],
            "adapter_kind":caps["adapter_kind"],"ui":"shared_native_ui","alpha":1}),
        checkpoints: anchors.clone(),
        frames: vec![],
    };
    let mut capture = Capture {
        project,
        provider,
        renderer,
        record,
        checks: BTreeMap::new(),
        case,
    };
    let mut rechecked = BTreeMap::new();
    let mut script_fault = None;
    let result = prepared.execute_compact_if_passing_observed(&mut |at, runtime| {
        if script_fault.is_none() {
            script_fault = super::super::script_error(runtime, at, None);
        }
        events(case, &mut rechecked, at, runtime)?;
        if requested.contains(&at) {
            capture.observe(at, runtime)?;
        }
        Ok(())
    })?;
    let record = capture.record;
    if case
        .checkpoints
        .iter()
        .any(|p| p.when.is_some() && anchors.get(&p.name) != rechecked.get(&p.name))
    {
        return Err(gpu_error("Visual event timing changed during exact replay"));
    }
    if let Some((at, hash)) = expected
        && !record
            .frames
            .iter()
            .any(|f| f.at == at && f.state_hash == hash)
    {
        return Err(gpu_error(
            "Frame at the gameplay failure did not reproduce the verified state",
        ));
    }
    let gameplay_passed = result["passed"] == true && script_fault.is_none();
    let mut passed = gameplay_passed;
    let mut checkpoints = vec![];
    for point in &case.checkpoints {
        let mut row = json!({"name":point.name,"passed":false});
        if let Some(&at) = anchors.get(&point.name) {
            let checks = capture.checks.remove(&point.name);
            let complete =
                window(at, scenario.ticks).all(|i| record.frames.iter().any(|f| f.at == i));
            row["at"] = json!(at);
            row["window"] = json!({"before":at.checked_sub(1),"at":at,"after":(at<scenario.ticks).then_some(at+1)});
            row["passed"] = json!(
                complete
                    && checks
                        .as_ref()
                        .is_some_and(|r| r.iter().all(|c| c["passed"] == true))
            );
            row["checks"] = json!(checks);
            if !complete {
                row["reason"] = json!("missing_frame");
            }
        } else {
            row["reason"] = json!("event_not_reached");
        }
        passed &= row["passed"] == true;
        checkpoints.push(row);
    }
    let mut report = json!({"schema":"kiln.visual.check@1","case":case.name,
        "viewport":viewport,"renderer":record.renderer,"tape_id":record.tape_id,"seed":record.seed,
        "path":record.path,"source_id":record.source_id,"document_revision":record.document_revision,"runtime":record.runtime,
        "gameplay_passed":gameplay_passed,"checkpoints":checkpoints,"frames":record.public_frames()});
    if !gameplay_passed {
        report["gameplay_failure"] = super::super::check::failure(&result);
        if let Some(fault) = script_fault {
            report["script_error"] = fault;
        }
    }
    if !record.frames.is_empty() {
        let id = record.save(root)?;
        report["evidence_id"] = json!(id);
        report["manifest"] = json!(evidence::relative(&id, "json"));
    }
    if let Some(b) = &case.baseline {
        let previous = Record::load(root, &b.id)?;
        let mut diff = record.compare(
            root,
            &previous,
            &ImageDiffOptions {
                channel_tolerance: b.channel_tolerance,
                max_diff_percent: Some(b.max_diff_percent),
                heatmap: None,
            },
        )?;
        diff["id"] = json!(b.id);
        passed &= diff["passed"] == true;
        report["baseline"] = diff;
    }
    report["passed"] = json!(passed);
    report["verdict"] = json!(if passed { "passed" } else { "visual_failure" });
    if !passed {
        let first = checkpoints
            .iter()
            .filter(|p| p["passed"] != true)
            .filter_map(|p| p["at"].as_u64())
            .min()
            .or_else(|| {
                report["baseline"]["frames"]
                    .as_array()?
                    .iter()
                    .find(|f| f["diff"]["matched"] == false)?["at"]
                    .as_u64()
            });
        report["visual_counterexample"] = json!({"at":first,"frames":report["frames"],
            "scenario":scenario,"reason":if first.is_some() {"failed_check"}else{"no_matching_frame"}});
    }
    Ok(report)
}
