//! Operation-local reuse of validated source models, never runtime state.
use super::{
    PreparedScenario, ScenarioMode, ScenarioProjectHost, ScenarioRequest, validate_request,
};
use crate::CliError;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

impl PreparedScenario {
    /// All cases retain their own seed, tape, assertions and restore request.
    /// Reuse is scoped to this admission and keyed by mode plus authored path;
    /// aliases may do extra work but cannot borrow a different source's guards.
    pub fn observe_batch(
        project: &impl ScenarioProjectHost,
        requests: impl IntoIterator<Item = ScenarioRequest>,
    ) -> Result<Vec<Self>, CliError> {
        let _guard = project.observation_guard_box()?;
        let mut sources = BTreeMap::<(ScenarioMode, String), usize>::new();
        let mut prepared: Vec<Self> = Vec::new();
        for request in requests {
            validate_request(&request)?;
            let key = (request.mode, request.path.clone());
            let scenario = if let Some(index) = sources.get(&key) {
                let original = &mut prepared[*index];
                if request.mode == ScenarioMode::Scene {
                    original.batch_scene.get_or_insert_default();
                }
                Self {
                    assets: original.assets.clone(),
                    request,
                    source: original.source.clone(),
                    batch_scene: original.batch_scene.clone(),
                    metadata: original.metadata.clone(),
                    validation: engine_core::ValidationPolicy::Full,
                }
            } else {
                let original = Self::observe_validated_locked(project, request)?;
                sources.insert(key, prepared.len());
                original
            };
            prepared.push(scenario);
        }
        Ok(prepared)
    }

    /// Reread each distinct original observation at every boundary. A scene's
    /// exact bytes already passed validation; unchanged bytes need no new
    /// factory/catalog work. Sessions deliberately retain full graph and asset
    /// validation, since their admission also observes external asset payloads.
    pub fn verify_batch_sources(
        project: &impl ScenarioProjectHost,
        prepared: &[Self],
    ) -> Result<(), CliError> {
        let _guard = project.observation_guard_box()?;
        let mut seen_sources = BTreeSet::<usize>::new();
        let mut checked = BTreeSet::new();
        for original in prepared {
            if !seen_sources.insert(std::sync::Arc::as_ptr(&original.source) as usize) {
                continue;
            }
            let key = (
                original.request.mode,
                &original.request.path,
                original.identity().to_string(),
            );
            if !checked.insert(key) {
                continue;
            }
            let current = project
                .current_source_identity(&original.request)
                .map_err(|cause: CliError| {
                    CliError::new(
                        "test_source_conflict",
                        "Scenario sources no longer match the original preparation",
                        json!({"path":original.request.path,"expected":original.identity(),"cause":cause}),
                    )
                })?;
            let matches = match original.request.mode {
                ScenarioMode::Scene => {
                    current["document_revision"] == original.metadata["document_revision"]
                }
                ScenarioMode::Session => &current == original.identity(),
            };
            if !matches {
                return Err(CliError::new(
                    "test_source_conflict",
                    "Scenario sources changed; rerun the complete test suite",
                    json!({"path":original.request.path,"expected":original.identity(),"actual":current}),
                ));
            }
        }
        Ok(())
    }
}
