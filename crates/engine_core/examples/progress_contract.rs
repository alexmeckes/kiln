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

const HOST_AUDIT: &str = "demo.host_audit@1";
const HOST_A: &str = "engine.a_gems@1";
const HOST_Z: &str = "engine.z_gems@1";
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct HostAudit {
    calls: Vec<(String, u64, bool, Vec<u64>)>,
    system_gems: Vec<u32>,
    system_messages: Vec<Vec<String>>,
}
fn host_gems(
    channel: &str,
    world: &mut EngineWorld,
    boundary: &engine_core::host_channels::HostBoundary,
    messages: &[engine_core::InputMessage],
) -> Result<(), String> {
    let values: Vec<_> = messages
        .iter()
        .map(|m| {
            m.payload["gems"]
                .as_u64()
                .filter(|n| *n <= 1000)
                .ok_or("Invalid fixture gems")
        })
        .collect::<Result<_, _>>()?;
    let ledger = world.resource_mut::<Ledger>().ok_or("Missing ledger")?;
    ledger.gems += values.iter().sum::<u64>() as u32;
    ledger.session += 1;
    world
        .resource_mut::<HostAudit>()
        .ok_or("Missing audit")?
        .calls
        .push((
            channel.into(),
            boundary.tick,
            boundary.gameplay_admitted,
            values,
        ));
    Ok(())
}
fn host_builder() -> Result<engine_core::EngineBuilder, String> {
    let mut builder = builder_v2()?;
    builder.enable_player_controls("pause")?;
    builder.register_resource(HOST_AUDIT, HostAudit::default(), |v| {
        if v.calls.len() <= 32 {
            Ok(())
        } else {
            Err("Fixture audit bound".into())
        }
    })?;
    builder.register_host_channel(HOST_Z, |w, b, m| host_gems(HOST_Z, w, b, m))?;
    builder.register_host_channel(HOST_A, |w, b, m| host_gems(HOST_A, w, b, m))?;
    builder.add_system(
        engine_core::SystemDescriptor::new("demo.host_observer"),
        |w, c| {
            if c.input
                .messages
                .iter()
                .any(|m| m.channel == HOST_A || m.channel == HOST_Z)
            {
                return Err("Host channel escaped into gameplay".into());
            }
            let gems = w.resource::<Ledger>().ok_or("Missing ledger")?.gems;
            w.resource_mut::<progress::Campaign>()
                .ok_or("Missing campaign")?
                .score = gems;
            let audit = w.resource_mut::<HostAudit>().ok_or("Missing audit")?;
            audit.system_gems.push(gems);
            audit
                .system_messages
                .push(c.input.messages.iter().map(|m| m.channel.clone()).collect());
            Ok(())
        },
    )?;
    Ok(builder)
}
fn host_input(pause: f32, messages: &[(&str, u32)]) -> engine_core::InputState {
    engine_core::InputState {
        actions: BTreeMap::from([("pause".into(), pause)]),
        messages: messages
            .iter()
            .map(|(channel, gems)| engine_core::InputMessage {
                channel: (*channel).into(),
                entity: engine_core::host_channels::HOST_ENTITY.into(),
                payload: json!({"gems":gems}),
            })
            .collect(),
    }
}
/// The optional combined foundation fixture leaves the shared legacy builder inert.
fn run_host_sections() -> Result<Value, String> {
    let seeds = BTreeMap::from([(LEDGER.into(), json!({"gems":7,"session":3}))]);
    let mut engine = host_builder()?.build_with_resources(progress::scene(), 41, seeds)?;
    engine.step(host_input(
        0.,
        &[
            (HOST_Z, 3),
            ("custom.note", 0),
            (HOST_A, 2),
            (HOST_Z, 4),
            (HOST_A, 1),
        ],
    ))?;
    engine.step(host_input(1., &[(HOST_Z, 1), (HOST_A, 2)]))?;
    if engine.tick() != 1 {
        return Err("Paused host delivery advanced the clock".into());
    }
    let checkpoint = engine.checkpoint()?;
    let mut restored = engine.restored_candidate(checkpoint.clone())?;
    for input in [
        host_input(0., &[]),
        host_input(1., &[(HOST_Z, 2), (HOST_A, 3)]),
    ] {
        engine.step(input.clone())?;
        restored.step(input)?;
        if engine.checkpoint() != restored.checkpoint() {
            return Err("Combined foundation checkpoint continuation diverged".into());
        }
    }
    let audit = engine
        .world()
        .resource::<HostAudit>()
        .ok_or("Missing audit")?
        .clone();
    if audit.system_gems != [17, 25]
        || audit.system_messages != vec![vec!["custom.note".to_string()], vec![]]
        || audit.calls[0].0 != HOST_A
        || audit.calls[0].3 != [2, 1]
        || audit.calls[1].0 != HOST_Z
        || audit.calls[1].3 != [3, 4]
        || audit.calls[2].2
    {
        return Err("Host ordering, partition or paused observation mismatch".into());
    }
    let save = engine
        .capture_progress("Host sections")
        .map_err(|e| e.to_string())?;
    let save = ProgressSave::from_json(&serde_json::to_string(&save).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let prepared = host_builder()?
        .prepare_progress(&save)
        .map_err(|e| e.to_string())?;
    let fresh = host_builder()?.build_with_resources(
        progress::scene(),
        u64::from(save.seed),
        prepared.resource_seeds.clone(),
    )?;
    let recaptured = fresh
        .capture_progress("Host sections")
        .map_err(|e| e.to_string())?;
    if fresh.tick() != 0
        || fresh.world().resource::<Ledger>()
            != Some(&Ledger {
                gems: 25,
                session: 0,
            })
        || fresh
            .world()
            .resource::<progress::StartupObservation>()
            .map(|o| o.score)
            != Some(25)
        || recaptured != save
    {
        return Err("Host section progress did not seed a fresh exact continuation".into());
    }
    Ok(
        json!({"checkpoint":checkpoint,"continued":engine.checkpoint()?,"audit":audit,"save":save,"prepared":prepared,"fresh":fresh.snapshot()?,"recaptured":recaptured}),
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
            serde_json::json!({"save":save,"prepared":prepared,"snapshot":engine.snapshot()?,"recaptured":recaptured,"v2":run_v2()?,"host_sections":run_host_sections()?}),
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
