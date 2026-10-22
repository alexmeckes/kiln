//! Bounded read-precondition proof using complete native/Wasm checkpoint state.
#[path = "timed_gate.rs"]
mod timed_gate;
use engine_core::{
    Component, Engine, EngineBuilder, EngineWorld, EntityBatch, InputState, Transform,
    atomic_commands::{AtomicCommandBatch, AtomicCommandsPlugin},
    deferred_commands::{
        DeferredCancellation, DeferredCommandId, DeferredCommandsPlugin, DeferredOutcome,
    },
    messages::{Message, SubscriptionId},
    scopes::{OwnershipScopesPlugin, ScopeId},
};
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
const ACTOR: &str = "ad0f0000-0000-4000-8000-000000000001";
const TARGET: &str = "ad0f0000-0000-4000-8000-000000000002";
const OTHER: &str = "ad0f0000-0000-4000-8000-000000000003";
const CHILD: &str = "ad0f0000-0000-4000-8000-000000000004";
const HEALTH: &str = "fixture.guard_health@1";
const NULLABLE: &str = "fixture.guard_nullable@1";
const TICKS: usize = 6;
const CASES: [&str; 8] = [
    "mixed_success",
    "changed_resource",
    "changed_component",
    "absence_conflict",
    "null_vs_absence",
    "target_recycle",
    "paused_scope_cancel",
    "guard_only",
];
#[derive(Component, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Health {
    value: u32,
}
#[derive(Component, Clone, Serialize, Deserialize)]
#[serde(transparent)]
struct Nullable(Option<u32>);
#[derive(Clone, Serialize, Deserialize)]
struct Gate {
    value: u32,
}
#[derive(Clone, Serialize, Deserialize)]
struct Tally {
    value: u32,
}
#[derive(Clone, Serialize, Deserialize)]
struct Notice {
    value: u32,
}
fn bounded(value: u32) -> Result<(), String> {
    if value <= 100 {
        Ok(())
    } else {
        Err("Read guard fixture bound 100 exceeded".into())
    }
}
impl Message for Notice {
    const NAME: &'static str = "fixture.guard_notice@1";
    fn validate(&self) -> Result<(), String> {
        bounded(self.value)
    }
}
#[derive(Clone, Serialize, Deserialize)]
struct Handles {
    commands: Vec<DeferredCommandId>,
    scope: ScopeId,
    reader: SubscriptionId,
}
fn entity(health: u32, nullable: bool) -> EntityDef {
    let mut components = BTreeMap::from([
        (engine_model::TRANSFORM.into(), json!(Transform::default())),
        (HEALTH.into(), json!(Health { value: health })),
    ]);
    if nullable {
        components.insert(NULLABLE.into(), Value::Null);
    }
    EntityDef {
        label: "Read guard fixture entity".into(),
        parent: None,
        components,
    }
}
fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "ad0f0000-0000-4000-8000-000000000000".into(),
        label: "Atomic read guard fixture".into(),
        entities: BTreeMap::from([
            (ACTOR.into(), entity(50, false)),
            (TARGET.into(), entity(30, true)),
            (OTHER.into(), entity(40, false)),
        ]),
    }
}
fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.enable_player_controls("fixture.pause")?;
    builder.add_plugin(DeferredCommandsPlugin)?;
    builder.add_plugin(OwnershipScopesPlugin)?;
    builder.add_plugin(AtomicCommandsPlugin)?;
    builder.register_component::<Health>(
        HEALTH,
        json!({"fields":{"value":"u32<=100"}}),
        |value| bounded(value.value),
    )?;
    builder.register_component::<Nullable>(NULLABLE, json!({}), |value| {
        value.0.map_or(Ok(()), bounded)
    })?;
    builder.enable_atomic_component::<Health>()?;
    builder.enable_atomic_component::<Nullable>()?;
    builder.register_resource("fixture.guard_gate@1", Gate { value: 1 }, |value| {
        bounded(value.value)
    })?;
    builder.register_resource("fixture.guard_tally@1", Tally { value: 2 }, |value| {
        bounded(value.value)
    })?;
    builder.enable_atomic_resource::<Gate>()?;
    builder.enable_atomic_resource::<Tally>()?;
    builder.register_message::<Notice>()?;
    builder.enable_atomic_message::<Notice>()?;
    Ok(builder)
}
fn edit(
    run: &mut Engine,
    change: impl FnOnce(&mut EngineWorld) -> Result<(), String>,
) -> Result<(), String> {
    *run = run.edited_candidate(change)?;
    Ok(())
}
fn guarded(world: &EngineWorld, kind: &str, mixed: bool) -> Result<AtomicCommandBatch, String> {
    let mut batch = AtomicCommandBatch::default();
    batch.guard_resource(world, &world.observe_atomic_resource::<Gate>()?)?;
    let target = world
        .entity_lifetime(if kind == "absence_conflict" {
            OTHER
        } else {
            TARGET
        })
        .unwrap();
    if ["absence_conflict", "null_vs_absence"].contains(&kind) {
        let observed = world.observe_atomic_component::<Nullable>(&target)?;
        if observed.value()
            != if kind == "absence_conflict" {
                None
            } else {
                Some(&Value::Null)
            }
        {
            return Err("Fixture lost absent versus present-null precondition".into());
        }
        batch.guard_component(world, &observed)?;
    } else {
        batch.guard_component(world, &world.observe_atomic_component::<Health>(&target)?)?;
    }
    if mixed {
        batch.entities.spawn.insert(CHILD.into(), entity(11, false));
        batch.compare_exchange_resource(
            world,
            &world.observe_atomic_resource::<Tally>()?,
            Tally { value: 9 },
        )?;
        batch.publish_message(world, Notice { value: 9 })?;
        if kind == "mixed_success" {
            // Guarding an entity is allowed even when this batch replaces it.
            let other = world.entity_lifetime(OTHER).unwrap();
            batch.guard_component(world, &world.observe_atomic_component::<Health>(&other)?)?;
            batch
                .entities
                .replace
                .insert(OTHER.into(), entity(41, false));
            let target = world.entity_lifetime(TARGET).unwrap();
            batch.replace_component(
                world,
                &world.observe_atomic_component::<Nullable>(&target)?,
                Nullable(Some(9)),
            )?;
        }
    }
    Ok(batch)
}
fn setup(run: &mut Engine, kind: &str) -> Result<Handles, String> {
    let mut handles = None;
    edit(run, |world| {
        let owner = world.entity_lifetime(ACTOR).unwrap();
        let scope = world.create_scope(&owner, None)?;
        let reader = world.subscribe_messages::<Notice>(None)?;
        let batch = guarded(world, kind, kind != "guard_only")?;
        let first = if kind == "paused_scope_cancel" {
            world.defer_scoped_atomic_batch(&scope, batch)?
        } else {
            world.defer_atomic_batch(&owner, batch)?
        };
        let mut commands = vec![first];
        if kind == "paused_scope_cancel" {
            commands.push(world.defer_atomic_batch(&owner, guarded(world, "guard_only", false)?)?);
        }
        handles = Some(Handles {
            commands,
            scope,
            reader,
        });
        Ok(())
    })?;
    Ok(handles.unwrap())
}
fn domain(run: &Engine, handles: &Handles) -> Result<Value, String> {
    Ok(
        json!({"scene":run.world().scene()?,"gate":run.world().resource::<Gate>().unwrap(),"tally":run.world().resource::<Tally>().unwrap(),"messages":run.world().read_messages::<Notice>(handles.reader,16)?}),
    )
}
fn observe(run: &Engine, handles: &Handles) -> Result<Value, String> {
    Ok(
        json!({"snapshot":run.snapshot()?,"checkpoint":run.checkpoint()?,"domain":domain(run,handles)?,"pending":run.world().pending_deferred_commands(),"receipts":handles.commands.iter().map(|id|run.world().deferred_receipt(*id)).collect::<Vec<_>>(),"scope":run.world().scope_observation(&handles.scope)?}),
    )
}
fn restore(run: &Engine) -> Result<Engine, String> {
    let text = serde_json::to_string(&run.checkpoint()?).map_err(|error| error.to_string())?;
    builder()?.restore_checkpoint(
        scene(),
        serde_json::from_str(&text).map_err(|error| error.to_string())?,
    )
}
fn oracle(
    run: &Engine,
    handles: &Handles,
    kind: &str,
    index: usize,
    before: &Value,
) -> Result<(), String> {
    let applied = kind == "mixed_success";
    if run.world().get::<Transform>(TARGET).unwrap().translation[0] != 10. {
        return Err("Read-guard processing overwrote unrelated movement".into());
    }
    if applied {
        if run.world().get::<Health>(TARGET).unwrap().value != 30
            || run.world().get::<Health>(OTHER).unwrap().value != 41
            || run.world().get::<Nullable>(TARGET).unwrap().0 != Some(9)
            || run.world().resource::<Gate>().unwrap().value != 1
            || run.world().resource::<Tally>().unwrap().value != 9
            || run.world().entity_generation(CHILD) != Some(1)
        {
            return Err(
                "Successful mixed guard batch did not preserve guards and commit its effects"
                    .into(),
            );
        }
        let messages = run.world().read_messages::<Notice>(handles.reader, 16)?;
        if messages.len() != 1 || messages[0].payload.value != 9 {
            return Err("Successful guarded publication lost or duplicated".into());
        }
    } else if domain(run, handles)? != *before {
        return Err("Rejected, cancelled or read-only batch wrote domain state".into());
    }
    let paused = kind == "paused_scope_cancel" && index < 2;
    for (position, id) in handles.commands.iter().enumerate() {
        let receipt = run.world().deferred_receipt(*id);
        if paused && (index == 0 || position == 1) {
            if receipt.is_some() {
                return Err("Paused guard batch executed prematurely".into());
            }
            continue;
        }
        let outcome = &receipt.ok_or("Missing durable read-guard receipt")?.outcome;
        let valid = if kind == "paused_scope_cancel" && position == 0 {
            matches!(
                outcome,
                DeferredOutcome::Cancelled {
                    reason: DeferredCancellation::Explicit
                }
            )
        } else if kind == "target_recycle" {
            matches!(
                outcome,
                DeferredOutcome::Cancelled {
                    reason: DeferredCancellation::TargetExpired
                }
            )
        } else if ["mixed_success", "guard_only", "paused_scope_cancel"].contains(&kind) {
            matches!(outcome, DeferredOutcome::Applied)
        } else {
            matches!(outcome, DeferredOutcome::Rejected { .. })
        };
        if !valid {
            return Err(format!(
                "Unexpected read-guard {kind} receipt {position}: {outcome:?}"
            ));
        }
    }
    let expected_pending = if paused {
        if index == 0 { 2 } else { 1 }
    } else {
        0
    };
    if run.world().pending_deferred_commands().len() != expected_pending {
        return Err("Read guard pending/terminal queue count differs".into());
    }
    Ok(())
}

#[derive(Clone, Serialize, Deserialize)]
struct TransportFloat {
    value: f64,
    zero: f64,
}
impl Message for TransportFloat {
    const NAME: &'static str = "fixture.atomic_transport_notice@1";
    fn validate(&self) -> Result<(), String> {
        if self.value.is_finite() && self.value.abs() <= 100. && self.zero == 0. {
            Ok(())
        } else {
            Err("Invalid transport float".into())
        }
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TransportSave {
    checkpoint: engine_core::Checkpoint,
    command: DeferredCommandId,
    reader: SubscriptionId,
}
fn transport_scene() -> Scene {
    let mut source = scene();
    for id in [TARGET, OTHER] {
        source.entities.get_mut(id).unwrap().components.insert(
            engine_model::TRANSFORM.into(),
            json!(Transform {
                translation: [1., -0., 0.],
                ..Default::default()
            }),
        );
    }
    source
}
fn transport_builder() -> Result<EngineBuilder, String> {
    let mut builder = builder()?;
    builder.enable_atomic_component::<Transform>()?;
    builder.register_resource(
        "fixture.atomic_transport_float@1",
        TransportFloat {
            value: 1.,
            zero: 0.,
        },
        |value| value.validate(),
    )?;
    builder.enable_atomic_resource::<TransportFloat>()?;
    builder.register_message::<TransportFloat>()?;
    builder.enable_atomic_message::<TransportFloat>()?;
    Ok(builder)
}
/// Raw JSON envelope containing an actual pending checkpoint and its reader/ticket.
pub fn pending_transport_checkpoint() -> Result<String, String> {
    let mut run = transport_builder()?.build(transport_scene(), 53)?;
    let mut handles = None;
    edit(&mut run, |world| {
        let reader = world.subscribe_messages::<TransportFloat>(None)?;
        let owner = world.entity_lifetime(ACTOR).unwrap();
        let target = world.entity_lifetime(TARGET).unwrap();
        let observed = world.observe_atomic_component::<Transform>(&target)?;
        let mut batch = AtomicCommandBatch::new(EntityBatch {
            replace: BTreeMap::from([(OTHER.into(), entity(41, false))]),
            ..Default::default()
        });
        batch.guard_component(world, &observed)?;
        let mut target_replacement = entity(30, true);
        target_replacement.components.insert(
            engine_model::TRANSFORM.into(),
            json!(Transform {
                translation: [2., 0., 0.],
                ..Default::default()
            }),
        );
        batch
            .entities
            .replace
            .insert(TARGET.into(), target_replacement);
        batch.guard_resource(world, &world.observe_atomic_resource::<TransportFloat>()?)?;
        batch.compare_exchange_resource(
            world,
            &world.observe_atomic_resource::<Tally>()?,
            Tally { value: 9 },
        )?;
        batch.publish_message(
            world,
            TransportFloat {
                value: 2.,
                zero: 0.,
            },
        )?;
        handles = Some((world.defer_atomic_batch(&owner, batch)?, reader));
        Ok(())
    })?;
    let (command, reader) = handles.unwrap();
    serde_json::to_string(&TransportSave {
        checkpoint: run.checkpoint()?,
        command,
        reader,
    })
    .map_err(|error| error.to_string())
}
pub fn resume_transport_checkpoint(text: &str) -> Result<Value, String> {
    let saved: TransportSave = serde_json::from_str(text).map_err(|error| error.to_string())?;
    let mut run = transport_builder()?.restore_checkpoint(transport_scene(), saved.checkpoint)?;
    if run.world().pending_deferred_commands().len() != 1
        || run.world().resource::<TransportFloat>().unwrap().value != 1.
        || run.world().get::<Transform>(TARGET).unwrap().translation[0] != 1.
    {
        return Err("Transport restore executed pending effects".into());
    }
    let mut samples = Vec::new();
    for index in 0..2 {
        if index == 1 {
            let text =
                serde_json::to_string(&run.checkpoint()?).map_err(|error| error.to_string())?;
            run = transport_builder()?.restore_checkpoint(
                transport_scene(),
                serde_json::from_str(&text).map_err(|error| error.to_string())?,
            )?;
        }
        run.step(InputState::default())?;
        let messages = run
            .world()
            .read_messages::<TransportFloat>(saved.reader, 8)?;
        let value = run.world().resource::<TransportFloat>().unwrap();
        let outcome = &run
            .world()
            .deferred_receipt(saved.command)
            .ok_or("Missing transport receipt")?
            .outcome;
        if !matches!(outcome, DeferredOutcome::Applied)
            || run.world().get::<Transform>(TARGET).unwrap().translation != [2., 0., 0.]
            || run.world().get::<Health>(OTHER).unwrap().value != 41
            || value.value != 1.
            || run.world().resource::<Tally>().unwrap().value != 9
            || value.zero.to_bits() != 0
            || messages.len() != 1
            || messages[0].payload.value != 2.
            || messages[0].payload.zero.to_bits() != 0
            || !run.world().pending_deferred_commands().is_empty()
        {
            return Err(
                "JavaScript-number transport changed read-guard outcome or duplicated publication"
                    .into(),
            );
        }
        samples.push(json!({"snapshot":run.snapshot()?,"checkpoint":run.checkpoint()?,"receipt":run.world().deferred_receipt(saved.command),"messages":messages}));
    }
    Ok(json!({"passed":true,"samples":samples}))
}

pub fn run() -> Result<Value, String> {
    let mut trials = Vec::new();
    for kind in CASES {
        let mut run = builder()?.build(scene(), 59)?;
        let handles = setup(&mut run, kind)?;
        if run.world().contains(CHILD)
            || run.world().resource::<Tally>().unwrap().value != 2
            || !run
                .world()
                .read_messages::<Notice>(handles.reader, 16)?
                .is_empty()
        {
            return Err("Read-guard admission published domain effects".into());
        }
        edit(&mut run, |world| {
            match kind {
                "changed_resource" => world.resource_mut::<Gate>().unwrap().value = 2,
                "changed_component" => world.get_mut::<Health>(TARGET).unwrap().value = 31,
                "absence_conflict" => world.insert(OTHER, Nullable(None))?,
                "null_vs_absence" => {
                    world.remove_component::<Nullable>(TARGET)?;
                }
                "target_recycle" => {
                    world.despawn(TARGET)?;
                    world.spawn(TARGET, entity(30, true))?;
                }
                _ => {}
            }
            world.get_mut::<Transform>(TARGET).unwrap().translation[0] = 10.;
            Ok(())
        })?;
        if kind == "paused_scope_cancel" {
            run.set_player_paused(true)?;
        }
        let before = domain(&run, &handles)?;
        let midpoint = observe(&run, &handles)?;
        let text = serde_json::to_string(&handles).map_err(|error| error.to_string())?;
        let restored_handles: Handles =
            serde_json::from_str(&text).map_err(|error| error.to_string())?;
        let mut restored = restore(&run)?;
        if observe(&restored, &restored_handles)? != midpoint {
            return Err("Pending read-guard restore executed or refreshed observations".into());
        }
        if run.edited_candidate(|_| Ok(()))?.checkpoint()? != run.checkpoint()? {
            return Err("Zero-time reconciliation repinned read guards".into());
        }
        let mut samples = Vec::new();
        let mut terminal_saved = None;
        for index in 0..TICKS {
            if kind == "paused_scope_cancel" && index == 1 {
                edit(&mut run, |world| {
                    world.cancel_scope(&handles.scope)?;
                    Ok(())
                })?;
                edit(&mut restored, |world| {
                    world.cancel_scope(&restored_handles.scope)?;
                    Ok(())
                })?;
            }
            if kind == "paused_scope_cancel" && index == 2 {
                run.set_player_paused(false)?;
                restored.set_player_paused(false)?;
            }
            if index == 3 {
                terminal_saved = Some(observe(&run, &handles)?);
                restored = restore(&run)?;
                if observe(&restored, &restored_handles)? != observe(&run, &handles)? {
                    return Err("Terminal read-guard restore changed receipts".into());
                }
            }
            run.step(InputState::default())?;
            restored.step(InputState::default())?;
            oracle(&run, &handles, kind, index, &before)?;
            let sample = observe(&run, &handles)?;
            if sample != observe(&restored, &restored_handles)? {
                return Err(format!(
                    "Read-guard {kind} restored continuation differs at boundary {index}"
                ));
            }
            samples.push(sample);
        }
        trials.push(json!({"kind":kind,"handles":handles,"midpoint":midpoint,"terminal_saved":terminal_saved,"samples":samples}));
    }
    Ok(
        json!({"passed":true,"assertions":["mixed_success_preserves_guarded_and_unrelated_data","guard_may_read_entity_replaced_by_same_batch","changed_resource_rejects_after_stale_save","changed_component_rejects_after_stale_save","absence_and_present_null_are_distinct","target_incarnation_cannot_alias","pause_and_scope_cancellation_preserve_sibling","guard_only_has_no_domain_writes","typed_effects_are_exactly_once","every_boundary_complete_json_restored_continuation","timed_gate_input_refresh_pause_cancellation_and_incarnation_replay"],"metrics":{"cases":8,"continuation_boundaries_per_case":TICKS,"timed_gate_cases":6,"timed_gate_edge_cases":2,"timed_gate_stress_cases":2},"trials":trials,"transport_expected":resume_transport_checkpoint(&pending_transport_checkpoint()?)?,"timed_gate":timed_gate::run()?}),
    )
}
