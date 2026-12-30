//! Stream real scenario histories into a small set of candidate predicates.
//! A target present only after initialization starts at boundary one. Later
//! gaps, counterevidence or a fault veto a rule instead of weakening it.
use super::*;
use crate::scenario::{
    self, Assertion, Invariant, Operator, ScenarioMode, ScenarioRequest, ScenarioRuntime,
};
use std::collections::BTreeSet;

const MAX_FIELDS: usize = 256;
const MAX_PREDICATES: usize = 512;
// Scene components are visible before a game's first script step. Leave
// room for late-created globals, even in a scene with many numeric fields.
const RESERVED_FIELDS: usize = 32;
const GLOBALS: &str = "/resources/engine.script_state@1/globals";

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Suggest {
    pub scene: Option<String>,
    pub scenarios: Vec<ScenarioRequest>,
    pub paths: Vec<String>,
    pub limit: usize,
}

impl Default for Suggest {
    fn default() -> Self {
        Self {
            scene: None,
            scenarios: vec![],
            paths: vec![],
            limit: 24,
        }
    }
}

impl Suggest {
    pub(super) fn validate(&self) -> Result<(), CliError> {
        if !(1..=32).contains(&self.limit) || self.scenarios.len() > 16 || self.paths.len() > 32 {
            return Err(invalid(
                "Suggest accepts 1..32 results per scene, 16 extra histories and 32 focus paths",
            ));
        }
        for path in &self.paths {
            scenario::validate_assertions(&[assertion(path, Operator::Exists, json!(true))])?;
            if path.len() > 512 {
                return Err(invalid("Focus paths must fit in 512 bytes"));
            }
        }
        for case in &self.scenarios {
            scenario::validate_request(case)?;
            if case.mode != ScenarioMode::Scene
                || self.scene.as_ref().is_some_and(|s| s != &case.path)
            {
                return Err(invalid(
                    "Supply single-scene histories matching the requested scene",
                ));
            }
        }
        Ok(())
    }

    pub(super) fn run(self, batch: &mut Batch) -> Result<Value, CliError> {
        let mut groups = BTreeMap::<String, Vec<(String, ScenarioRequest)>>::new();
        let mut skipped = vec![];
        for item in &batch.suite.scenarios {
            if self.scene.as_ref().is_some_and(|s| s != &item.request.path) {
                continue;
            }
            if item.request.mode != ScenarioMode::Scene {
                skipped.push(item.path().to_string());
                continue;
            }
            groups
                .entry(item.request.path.clone())
                .or_default()
                .push((item.path().to_string(), item.request.clone()));
        }
        for (index, case) in self.scenarios.into_iter().enumerate() {
            groups
                .entry(case.path.clone())
                .or_default()
                .push((format!("input/{}", index + 1), case));
        }
        if groups.is_empty() {
            let scene =
                crate::playtest::resolve_scene_path(batch.project.root(), self.scene.as_deref())?;
            let idle = serde_json::from_value(json!({"path":scene,"ticks":30,
                "assertions":[{"path":"/fault","op":"eq","value":null}]}))
            .map_err(crate::serialization_error)?;
            groups.insert(scene, vec![("idle".to_string(), idle)]);
        }
        if groups.len() > 16
            || groups
                .values()
                .flatten()
                .map(|(_, c)| u64::from(c.ticks) + 1)
                .sum::<u64>()
                > 4096
        {
            return Err(invalid(
                "Discovery accepts up to 16 scenes and 4096 observed boundaries. Select one scene or shorten the histories.",
            ));
        }
        let catalog = engine_runtime::application_catalog_shared().map_err(crate::runtime_error)?;
        let requested: BTreeSet<_> = self.paths.iter().map(String::as_str).collect();
        let mut scenes = vec![];
        let mut passed = true;
        for (path, cases) in groups {
            let mut mine = Mine::default();
            for field in &self.paths {
                mine.field(field, true, 0);
            }
            for (_, case) in &cases {
                for rule in &case.invariants {
                    if rule.when.is_none() {
                        mine.existing.insert(json_digest(&rule.check)?);
                    }
                }
                for check in &case.assertions {
                    if matches!(
                        check.path.as_str(),
                        "/tick" | "/fault" | "/state_hash" | "/seed" | "/scene_revision"
                    ) {
                        continue;
                    }
                    mine.field(&check.path, true, 0);
                    mine.predicate(check.clone(), "test", 0)?;
                }
            }
            let mut histories = vec![];
            let mut faulted = false;
            let mut histories_pass = true;
            for (index, (name, case)) in cases.iter().enumerate() {
                let prepared = batch.prepare(case)?;
                let start = mine.samples;
                let mut script_fault = None;
                let result = prepared.execute_observed(&mut |at, runtime| {
                    if script_fault.is_none() {
                        script_fault = script_error(runtime, at, None);
                    }
                    let ScenarioRuntime::Scene(simulation) = runtime else {
                        unreachable!()
                    };
                    let snapshot = wire_value(
                        &simulation
                            .engine()
                            .snapshot()
                            .map_err(crate::runtime_error)?,
                    )?;
                    if index == 0 && at <= 1 {
                        mine.discover(&snapshot, &catalog["components"], at)?;
                    }
                    mine.sample(at, &snapshot);
                    Ok(())
                })?;
                let fault = !result["fault"].is_null() || script_fault.is_some();
                let valid = result["passed"] == true && !fault;
                histories_pass &= valid;
                passed &= valid;
                faulted |= fault;
                let mut history = json!({"case":name,"boundaries":mine.samples-start,
                    "passed":valid,"state_hash":result["state_hash"],"faulted":fault});
                if let Some(error) = script_fault {
                    history["script_error"] = error;
                }
                histories.push(history);
            }
            let rules = if faulted {
                vec![]
            } else {
                mine.finish(
                    cases.len(),
                    self.limit,
                    cases.iter().map(|(_, c)| c.ticks).min().unwrap_or_default(),
                    histories_pass,
                    &requested,
                )?
            };
            scenes.push(json!({"path":path,"histories":histories,"suggestions":rules,
                "faulted":faulted,"analysis_limited":mine.limited,"observed_boundaries":mine.samples}));
        }
        Ok(
            json!({"schema":"kiln.loop.suggestions@1","advisory":true,"passed":passed,
            "suite_id":batch.suite.suite_id,"scenes":scenes,"skipped_sessions":skipped}),
        )
    }
}

fn assertion(path: &str, op: Operator, value: Value) -> Assertion {
    Assertion {
        path: path.to_owned(),
        op,
        value: Some(value),
        other: None,
        numeric: None,
    }
}

#[derive(Default)]
struct Mine {
    fields: BTreeMap<String, Field>,
    predicates: BTreeMap<String, Predicate>,
    existing: BTreeSet<String>,
    samples: usize,
    limited: bool,
}

#[derive(Default)]
struct Field {
    focus: bool,
    from: u32,
    invalid: bool,
    low: Option<Value>,
    high: Option<Value>,
}

struct Predicate {
    check: Assertion,
    sources: BTreeSet<&'static str>,
    from: u32,
    rejected: bool,
}

impl Mine {
    fn field(&mut self, path: &str, focus: bool, from: u32) {
        if self.fields.contains_key(path) {
            return;
        }
        if self.fields.len() == MAX_FIELDS || path.len() > 512 {
            self.limited = true;
            return;
        }
        self.fields.insert(
            path.to_owned(),
            Field {
                focus,
                from,
                ..Field::default()
            },
        );
    }

    fn predicate(
        &mut self,
        check: Assertion,
        source: &'static str,
        from: u32,
    ) -> Result<(), CliError> {
        let key = json_digest(&check)?;
        if self.existing.contains(&key) {
            return Ok(());
        }
        if let Some(prior) = self.predicates.get_mut(&key) {
            prior.sources.insert(source);
        } else if self.predicates.len() < MAX_PREDICATES && json_byte_len(&check)? <= 3072 {
            self.predicates.insert(
                key,
                Predicate {
                    check,
                    sources: BTreeSet::from([source]),
                    from,
                    rejected: false,
                },
            );
        } else {
            self.limited = true;
        }
        Ok(())
    }

    fn discover(&mut self, snapshot: &Value, catalog: &Value, at: u32) -> Result<(), CliError> {
        if let Some(globals) = snapshot.pointer(GLOBALS).and_then(Value::as_object) {
            self.resources(GLOBALS, globals, at)?;
        }
        for (kind, state) in snapshot["resources"].as_object().into_iter().flatten() {
            if !kind.starts_with("engine.")
                && let Some(fields) = state.as_object()
            {
                self.resources(&format!("/resources/{}", token(kind)), fields, at)?;
            }
        }
        for (id, entity) in snapshot["scene"]["entities"]
            .as_object()
            .into_iter()
            .flatten()
        {
            for (kind, data) in entity["components"].as_object().into_iter().flatten() {
                let prefix = format!("/scene/entities/{id}/components/{}", token(kind));
                for (name, value) in data.as_object().into_iter().flatten() {
                    if self.fields.len() >= MAX_FIELDS - RESERVED_FIELDS {
                        self.limited = true;
                        return Ok(());
                    }
                    let field = &catalog[kind]["fields"][name];
                    let path = format!("{prefix}/{}", token(name));
                    if value.is_number() {
                        self.numeric(&path, field, at)?;
                    } else if let Some(array) = value.as_array()
                        && field["type"] == "number_array"
                    {
                        for (i, _) in array.iter().enumerate().take(16) {
                            self.numeric(&format!("{path}/{i}"), field, at)?;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn numeric(&mut self, path: &str, field: &Value, at: u32) -> Result<(), CliError> {
        self.field(path, false, at);
        for (key, op) in [("minimum", Operator::Gte), ("maximum", Operator::Lte)] {
            if field[key].is_number() {
                self.predicate(assertion(path, op, field[key].clone()), "schema", at)?;
            }
        }
        Ok(())
    }

    fn resources(
        &mut self,
        prefix: &str,
        fields: &serde_json::Map<String, Value>,
        at: u32,
    ) -> Result<(), CliError> {
        for (name, value) in fields {
            if self.fields.len() == MAX_FIELDS {
                self.limited = true;
                break;
            }
            if !value.is_number() && !value.is_boolean() && !value.is_string() {
                continue;
            }
            let path = format!("{prefix}/{}", token(name));
            self.field(&path, true, at);
            for other in [
                format!("max_{name}"),
                format!("{name}_max"),
                format!("{name}_limit"),
            ] {
                if value.is_number() && fields.get(&other).is_some_and(Value::is_number) {
                    self.predicate(
                        Assertion {
                            path: path.clone(),
                            op: Operator::Lte,
                            other: Some(format!("{prefix}/{}", token(&other))),
                            value: None,
                            numeric: None,
                        },
                        "relationship",
                        at,
                    )?;
                }
            }
        }
        Ok(())
    }

    fn sample(&mut self, at: u32, snapshot: &Value) {
        self.samples += 1;
        for (path, field) in &mut self.fields {
            if field.invalid || at < field.from {
                continue;
            }
            let Some(value) = snapshot.pointer(path) else {
                if at == 0 {
                    field.from = 1;
                } else {
                    field.invalid = true;
                }
                continue;
            };
            if !(value.is_number()
                || value.is_boolean()
                || value.as_str().is_some_and(|s| s.len() <= 128))
            {
                field.invalid = true;
                continue;
            }
            if let (Some(low), Some(high)) = (&field.low, &field.high) {
                if let (Some(n), Some(min), Some(max)) =
                    (value.as_f64(), low.as_f64(), high.as_f64())
                {
                    if n < min {
                        field.low = Some(value.clone());
                    }
                    if n > max {
                        field.high = Some(value.clone());
                    }
                } else if low != value {
                    field.invalid = true;
                }
            } else {
                field.low = Some(value.clone());
                field.high = Some(value.clone());
            }
        }
        for predicate in self.predicates.values_mut() {
            if predicate.rejected || at < predicate.from {
                continue;
            }
            let check = &predicate.check;
            if at == 0
                && !matches!(check.op, Operator::Exists)
                && (snapshot.pointer(&check.path).is_none()
                    || check
                        .other
                        .as_ref()
                        .is_some_and(|other| snapshot.pointer(other).is_none()))
            {
                predicate.from = 1;
                continue;
            }
            let row = scenario::evaluate_assertions(snapshot, std::slice::from_ref(check), false);
            predicate.rejected = row[0]["passed"] != true;
        }
    }

    fn finish(
        &mut self,
        runs: usize,
        limit: usize,
        min_ticks: u32,
        histories_pass: bool,
        requested: &BTreeSet<&str>,
    ) -> Result<Vec<Value>, CliError> {
        // Never infer "the bug is normal" from a failing test. Still report
        // independently supported authored expectations and schema bounds.
        if histories_pass {
            for (path, field) in std::mem::take(&mut self.fields) {
                if field.invalid {
                    continue;
                }
                let (Some(low), Some(high)) = (field.low, field.high) else {
                    continue;
                };
                if low == high {
                    if field.focus {
                        self.predicate(assertion(&path, Operator::Eq, low), "history", field.from)?;
                    }
                } else {
                    self.predicate(assertion(&path, Operator::Gte, low), "history", field.from)?;
                    self.predicate(assertion(&path, Operator::Lte, high), "history", field.from)?;
                }
            }
        }
        let mut ranked = vec![];
        for (key, candidate) in &self.predicates {
            // Another history may already enforce a predicate seeded from
            // an earlier test's final assertion.
            if candidate.rejected || candidate.from > min_ticks || self.existing.contains(key) {
                continue;
            }
            let support = self.samples - if candidate.from == 1 { runs } else { 0 };
            if support < 2 {
                continue;
            }
            let rule = Invariant {
                name: format!("suggest_{}", &key[..12]),
                from: candidate.from,
                when: None,
                check: candidate.check.clone(),
            };
            if scenario::invariants::validate(std::slice::from_ref(&rule), min_ticks).is_err() {
                continue;
            }
            let sources = &candidate.sources;
            let rank = if sources.contains("test") {
                0
            } else if sources.contains("relationship") {
                1
            } else if sources.contains("history") && !matches!(candidate.check.op, Operator::Eq) {
                2
            } else if sources.contains("history") {
                3
            } else {
                4
            };
            let unfocused = !requested.contains(candidate.check.path.as_str());
            ranked.push(((unfocused, rank, &candidate.check.path, key), sources, json!({
                "invariant":rule, "sources":sources, "support":{"histories":runs,"boundaries":support},
            })));
        }
        ranked.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        if ranked.len() > limit {
            self.limited = true;
        }
        // Keep explicit focus paths first. Within each group, show evidence
        // from each available source before filling the rest in rank order.
        let mut seen = BTreeSet::new();
        let mut picks = Vec::with_capacity(ranked.len());
        for ((unfocused, ..), sources, row) in ranked {
            let repeated = sources.is_subset(&seen);
            seen.extend(sources);
            picks.push(((unfocused, repeated), row));
        }
        picks.sort_by_key(|(priority, _)| *priority);
        Ok(picks.into_iter().take(limit).map(|(_, row)| row).collect())
    }
}
