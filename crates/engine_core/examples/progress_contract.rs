//! Exact native/Wasm evidence for cross-build domain migration and fresh startup.
#[path = "support/progress.rs"]
mod progress;

use engine_core::EngineWorld;
use engine_core::progress::{DurableSection, ProgressSave, ProgressSummary};
use engine_numeric::BigNum;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const LEDGER: &str = "engine.demo_ledger@1";

/// An engine-owned resource: `session` is transient and rebuilt by the section seed.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Ledger {
    gems: u32,
    session: u32,
}

fn ledger_section() -> DurableSection {
    DurableSection {
        name: LEDGER.into(),
        resource: LEDGER.into(),
        version: 1,
        max_bytes: 1024,
        capture: |world| {
            Ok(json!({"gems":world.resource::<Ledger>().ok_or("Missing ledger")?.gems}))
        },
        validate: |version, data| {
            if version == 1 && data["gems"].as_u64().is_some_and(|gems| gems <= 1000) {
                Ok(())
            } else {
                Err("Ledger section requires version 1 and bounded gems".into())
            }
        },
        migrations: BTreeMap::new(),
        seed: |data| Ok(json!({"gems":data["gems"],"session":0})),
    }
}

fn summary(world: &EngineWorld) -> Result<ProgressSummary, String> {
    let gems = world.resource::<Ledger>().ok_or("Missing ledger")?.gems;
    Ok(ProgressSummary {
        progress_key: BigNum::from_u64(u64::from(gems)),
        caption: format!("{gems} gems"),
    })
}

fn builder_v2() -> Result<engine_core::EngineBuilder, String> {
    let mut builder = progress::builder_with(progress::contract()?.with_summary(summary))?;
    builder.register_resource(LEDGER, Ledger::default(), |_| Ok(()))?;
    builder.register_durable_section(ledger_section())?;
    Ok(builder)
}

/// Capture a version 2 envelope, read it back from its wire text, prepare it and
/// start a fresh runtime from the seeds; the recapture must equal the capture.
fn run_v2() -> Result<Value, String> {
    let error = |e: engine_core::progress::ProgressError| e.to_string();
    let seeds = BTreeMap::from([(LEDGER.to_string(), json!({"gems":7,"session":3}))]);
    let source = builder_v2()?.build_with_resources(progress::scene(), 41, seeds)?;
    let captured = source.capture_progress("Version 2").map_err(error)?;
    let save =
        ProgressSave::from_json(&serde_json::to_string(&captured).map_err(|e| e.to_string())?)
            .map_err(error)?;
    let prepared = builder_v2()?.prepare_progress(&save).map_err(error)?;
    let engine = builder_v2()?.build_with_resources(
        progress::scene(),
        u64::from(save.seed),
        prepared.resource_seeds.clone(),
    )?;
    let recaptured = engine.capture_progress("Version 2").map_err(error)?;
    if save.version != 2
        || save.engine.len() != 1
        || save.summary.is_none()
        || recaptured != save
        || engine.world().resource::<Ledger>()
            != Some(&Ledger {
                gems: 7,
                session: 0,
            })
    {
        return Err("Version 2 envelope did not round trip through a fresh startup".into());
    }
    Ok(
        json!({"save":save,"prepared":prepared,"snapshot":engine.snapshot()?,"recaptured":recaptured}),
    )
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_progress_demo() -> String {
    let execute = || -> Result<serde_json::Value, String> {
        let builder = progress::builder()?;
        let save = progress::old_save();
        let prepared = builder.prepare_progress(&save).map_err(|e| e.to_string())?;
        let seeds = builder
            .guarded_progress(&save, &prepared.preparation_hash)
            .map_err(|e| e.to_string())?
            .resource_seeds;
        let engine =
            builder.build_with_resources(progress::scene(), u64::from(save.seed), seeds)?;
        let recaptured = engine
            .capture_progress("Migrated campaign")
            .map_err(|e| e.to_string())?;
        Ok(
            serde_json::json!({"save":save,"prepared":prepared,"snapshot":engine.snapshot()?,"recaptured":recaptured,"v2":run_v2()?}),
        )
    };
    match execute() {
        Ok(result) => serde_json::json!({"ok":true,"result":result}).to_string(),
        Err(error) => serde_json::json!({"ok":false,"error":error}).to_string(),
    }
}

fn main() {
    println!("{}", run_progress_demo());
}
