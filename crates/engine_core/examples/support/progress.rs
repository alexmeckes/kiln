//! A domain progress contract shared by native/Wasm conformance and unit tests.
use engine_core::progress::{
    ProgressContract, ProgressProvenance, ProgressResources, ProgressSave,
};
use engine_core::{EngineBuilder, EngineWorld, SystemDescriptor};
use engine_model::Scene;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const PROGRESS: &str = "demo.campaign@1";

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Campaign {
    pub score: u32,
    pub unlocked: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct StartupObservation {
    pub score: u32,
    pub starts: u32,
}

pub fn validate(value: &Campaign) -> Result<(), String> {
    if value.score <= 100
        && value.unlocked.len() <= 8
        && value.unlocked.iter().all(|id| id == "gate")
    {
        Ok(())
    } else {
        Err("Campaign exceeds its domain bounds".into())
    }
}

pub fn capture(world: &EngineWorld) -> Result<Campaign, String> {
    world
        .resource::<Campaign>()
        .cloned()
        .ok_or("Missing campaign".into())
}

pub fn resume(value: &Campaign) -> Result<ProgressResources, String> {
    let mut resources = ProgressResources::new();
    resources.insert(PROGRESS, value.clone())?;
    Ok(resources)
}

pub fn validate_v1(value: &Value) -> Result<(), String> {
    if value.as_object().is_some_and(|v| v.len() == 1)
        && value["coins"].as_u64().is_some_and(|n| n <= 100)
    {
        Ok(())
    } else {
        Err("v1 requires bounded coins".into())
    }
}

pub fn validate_v2(value: &Value) -> Result<(), String> {
    if value.as_object().is_some_and(|v| v.len() == 1)
        && value["score"].as_u64().is_some_and(|n| n <= 100)
    {
        Ok(())
    } else {
        Err("v2 requires bounded score".into())
    }
}

pub fn contract() -> Result<ProgressContract, String> {
    let mut contract = ProgressContract::new::<Campaign>(
        "games.progress-demo",
        3,
        json!({"type":"object","version":3}),
        validate,
        capture,
        resume,
    )?;
    contract.add_migration(
        1,
        json!({"type":"object","version":1}),
        validate_v1,
        |value| Ok(json!({"score":value["coins"]})),
    )?;
    contract.add_migration(
        2,
        json!({"type":"object","version":2}),
        validate_v2,
        |value| Ok(json!({"score":value["score"],"unlocked":["gate"]})),
    )?;
    Ok(contract)
}

pub fn builder() -> Result<EngineBuilder, String> {
    builder_with(contract()?)
}

/// The same application around a caller-supplied contract, for example one with a summary hook.
pub fn builder_with(contract: ProgressContract) -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.set_application_identity(&"b".repeat(64))?;
    builder.register_resource(PROGRESS, Campaign::default(), validate)?;
    builder.register_resource("demo.startup@1", StartupObservation::default(), |_| Ok(()))?;
    builder.register_progress(contract)?;
    builder.add_startup_system(
        SystemDescriptor::new("demo.observe_progress"),
        |world, _| {
            let score = world
                .resource::<Campaign>()
                .ok_or("Missing campaign")?
                .score;
            let observed = world
                .resource_mut::<StartupObservation>()
                .ok_or("Missing observation")?;
            observed.score = score;
            observed.starts += 1;
            Ok(())
        },
    )?;
    Ok(builder)
}

pub fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "d0000000-0000-4000-8000-000000000001".into(),
        label: "Fresh current entry scene".into(),
        entities: BTreeMap::new(),
    }
}

pub fn old_save() -> ProgressSave {
    let mut save = ProgressSave {
        format: "engine-progress-save".into(),
        version: 1,
        game_id: "games.progress-demo".into(),
        schema_version: 1,
        label: "Legacy campaign".into(),
        data: json!({"coins":17}),
        engine: BTreeMap::new(),
        summary: None,
        provenance: ProgressProvenance {
            application_identity: Some("a".repeat(64)),
            catalog_hash: "a".repeat(64),
        },
        seed: 41,
        checksum: String::new(),
    };
    save.checksum = save.digest().expect("Bounded fixture");
    save
}
