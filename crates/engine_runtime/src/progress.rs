//! Durable progress authoring and fresh-runtime admission through the selected
//! game factory. Preparation never constructs a scene or invokes startup.
use crate::{
    Simulation,
    session::{WorldBundle, WorldSession},
};
pub use engine_core::progress::{
    MAX_PROGRESS_BYTES, ProgressError, ProgressPreparation, ProgressProvenance, ProgressResult,
    ProgressSave,
};
use engine_model::Scene;
use serde_json::{Value, json};

fn factory_error(message: String) -> ProgressError {
    ProgressError::new("progress_factory", message, json!({}))
}
fn startup_error(message: String) -> ProgressError {
    ProgressError::new("progress_startup", message, json!({}))
}

pub fn catalog() -> ProgressResult<Option<Value>> {
    crate::application_builder()
        .map_err(factory_error)?
        .map(|builder| builder.progress_catalog())
        .transpose()
        .map(Option::flatten)
}

pub fn prepare(save: ProgressSave) -> ProgressResult<ProgressPreparation> {
    let builder = crate::application_builder()
        .map_err(factory_error)?
        .ok_or_else(|| {
            ProgressError::new(
                "progress_unsupported",
                "This game has not registered durable progress",
                json!({}),
            )
        })?;
    builder.prepare_progress(&save)
}

pub fn candidate_scene(
    scene: Scene,
    save: ProgressSave,
    expected_preparation_hash: &str,
) -> ProgressResult<Simulation> {
    let builder = Simulation::builder_for_scene(&scene).map_err(factory_error)?;
    let prepared = builder.guarded_progress(&save, expected_preparation_hash)?;
    let engine = builder
        .build_with_resources(scene, u64::from(save.seed), prepared.resource_seeds)
        .map_err(startup_error)?;
    Ok(Simulation { engine })
}

pub fn candidate_world(
    bundle: WorldBundle,
    save: ProgressSave,
    expected_preparation_hash: &str,
) -> ProgressResult<WorldSession> {
    let builder =
        WorldSession::builder_for_bundle(&bundle).map_err(|e| factory_error(e.to_string()))?;
    WorldSession::from_builder_progress(bundle, save, builder, expected_preparation_hash)
}

impl Simulation {
    pub fn capture_progress(&self, label: &str) -> ProgressResult<ProgressSave> {
        self.engine.capture_progress(label)
    }
}
