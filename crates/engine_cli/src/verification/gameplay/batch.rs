//! A single batch pins the test suite, runtime, source identities and asset
//! dependencies. Only scene data is shared across cases, never running games.
use super::*;
use crate::{
    playtest::BatchSource,
    regression_suite::{self, SuitePin},
    scenario::{self, PreparedScenario, ScenarioMode, ScenarioRequest, ScenarioSource},
    verification::incremental::runtime_identity,
};
use std::collections::BTreeSet;

pub(super) struct Batch<'a> {
    pub project: &'a Project,
    pub build: Option<&'a Value>,
    pub suite: SuitePin,
    pub runtime: String,
    pub policy: visual::Policy,
    /// Original frames collected by an optional preview in this exact batch.
    /// Never carry them across watch polls or into the next publication.
    pub preview_frames: BTreeMap<String, Value>,
    manifest: Option<String>,
    sources: BTreeMap<(String, bool), Source>,
}

struct Source {
    prepared: PreparedScenario,
    guard: Option<BatchSource>,
    assets: BTreeSet<String>,
    streaming: bool,
}

impl<'a> Batch<'a> {
    pub fn observe(
        project: &'a Project,
        build: Option<&'a Value>,
        policy: visual::Policy,
    ) -> Result<Self, CliError> {
        let (suite, manifest) = {
            let _guard = project.observation_guard()?;
            (
                regression_suite::observe_declared(project.root())?,
                project.manifest_revision()?,
            )
        };
        if suite
            .scenarios
            .iter()
            .map(|item| u64::from(item.request.ticks))
            .sum::<u64>()
            > 100_000
        {
            return Err(invalid(
                "Gameplay feedback accepts up to 100000 declared inputs",
            ));
        }
        for item in &suite.scenarios {
            scenario::validate_request(&item.request)?;
        }
        let runtime = runtime_identity(project, build)?;
        Ok(Self {
            project,
            build,
            suite,
            manifest,
            policy,
            preview_frames: BTreeMap::new(),
            runtime,
            sources: BTreeMap::new(),
        })
    }

    pub fn prepare(&mut self, case: &ScenarioRequest) -> Result<PreparedScenario, CliError> {
        scenario::validate_request(case)?;
        let session = case.mode == ScenarioMode::Session;
        let key = (case.path.clone(), session);
        if let Some(source) = self.sources.get(&key) {
            let mut prepared = source.prepared.clone();
            prepared.request = case.clone();
            return Ok(prepared);
        }
        let (prepared, guard, assets) = if session {
            let prepared = PreparedScenario::observe(self.project, case.clone())?;
            let ScenarioSource::Session(bundle) = prepared.source() else {
                unreachable!()
            };
            let mut assets = BTreeSet::new();
            for scene in bundle.scenes.values() {
                assets.extend(self.project.observe_assets(scene)?);
            }
            (prepared, None, assets)
        } else {
            let (guard, scene) = BatchSource::observe(self.project, Some(&case.path))?;
            let prepared =
                PreparedScenario::from_observed_scene(self.project, case.clone(), scene)?;
            let assets = guard.assets.clone();
            (prepared, Some(guard), assets)
        };
        let streamed = |scene: &engine_model::Scene| {
            scene.entities.values().any(|e| {
                e.components
                    .contains_key(engine_features::terrain::stream::TERRAIN_STREAM)
                    || e.components
                        .contains_key(engine_features::chunked_tiles::CHUNKED_LEVEL_MAP)
            })
        };
        let streaming = match prepared.source() {
            ScenarioSource::Scene(scene) => streamed(scene),
            ScenarioSource::Session(world) => world.scenes.values().any(streamed),
        };
        self.sources.insert(
            key,
            Source {
                prepared: prepared.clone(),
                guard,
                assets,
                streaming,
            },
        );
        Ok(prepared)
    }

    pub fn explore(
        &self,
        prepared: PreparedScenario,
        request: ExploreRequest,
    ) -> Result<Value, CliError> {
        let key = (request.scenario.path.clone(), false);
        let mut result = scenario::explore::run_prepared(prepared, request)?;
        if result.get("counterexample").is_some() {
            let guard = self
                .sources
                .get(&key)
                .and_then(|s| s.guard.as_ref())
                .ok_or_else(|| invalid("Missing source metadata for exploration"))?;
            result["source"] = guard.metadata(self.build)?;
        }
        Ok(result)
    }

    pub fn stamp(
        &self,
        case: &ScenarioRequest,
        task: &impl Serialize,
    ) -> Result<(String, bool), CliError> {
        let source = &self.sources[&(case.path.clone(), case.mode == ScenarioMode::Session)];
        let digest = json_digest(&(
            &self.runtime,
            &self.manifest,
            &self.policy.id,
            task,
            source.prepared.identity(),
            &source.assets,
        ))?;
        let reusable = !source.streaming
            && case.platform.is_none()
            && case
                .playtest
                .as_ref()
                .is_none_or(|p| p.checkpoint.is_none())
            && (!engine_runtime::has_application() || self.build.is_some());
        Ok((digest, reusable))
    }

    pub fn verify(&self) -> Result<(), CliError> {
        if self.runtime != runtime_identity(self.project, self.build)? {
            return Err(CliError::new(
                "loop_runtime_conflict",
                "Runtime changed during verification",
                json!({}),
            ));
        }
        self.verify_sources()
    }

    pub fn verify_sources(&self) -> Result<(), CliError> {
        self.policy.verify(self.project)?;
        let _guard = self.project.observation_guard()?;
        if regression_suite::observe_declared(self.project.root())?.suite_id != self.suite.suite_id
            || self.project.manifest_revision()? != self.manifest
        {
            return Err(CliError::new(
                "test_suite_conflict",
                "The manifest or tests changed during verification",
                json!({}),
            ));
        }
        for source in self.sources.values() {
            if let Some(guard) = &source.guard {
                guard.verify(self.project)?;
            } else {
                PreparedScenario::verify_batch_sources(
                    self.project,
                    std::slice::from_ref(&source.prepared),
                )?;
                for id in &source.assets {
                    self.project.verify_asset_unchanged(id)?;
                }
            }
        }
        Ok(())
    }
}
