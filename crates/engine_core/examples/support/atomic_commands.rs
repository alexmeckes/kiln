//! Bounded complete-state proof for typed data and structural transactions.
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

const ACTOR: &str = "a70c0000-0000-4000-8000-000000000001";
const TARGET: &str = "a70c0000-0000-4000-8000-000000000002";
const CHILD: &str = "a70c0000-0000-4000-8000-000000000003";
const REJECTED_CHILD: &str = "a70c0000-0000-4000-8000-000000000004";
const SIBLING: &str = "a70c0000-0000-4000-8000-000000000005";
const MARKER: &str = "fixture.atomic_marker@1";
const TALLY: &str = "fixture.atomic_tally@1";
const TICKS: usize = 8;
const CASES: [&str; 8] = [
    "success",
    "resource_conflict",
    "mixed_order",
    "owner_reuse",
    "target_reuse",
    "scope_cancel",
    "paused_pending_terminal",
    "capacity_atomicity",
];

#[derive(Component, Clone, Serialize, Deserialize)]
struct Marker {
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
impl Message for Notice {
    const NAME: &'static str = "fixture.atomic_notice@1";
    fn validate(&self) -> Result<(), String> {
        bounded(self.value)
    }
}
fn bounded(value: u32) -> Result<(), String> {
    if value <= 100 {
        Ok(())
    } else {
        Err("Fixture numeric bound 100 exceeded".into())
    }
}
#[derive(Clone, Serialize, Deserialize)]
struct Handles {
    commands: Vec<DeferredCommandId>,
    reader: SubscriptionId,
    scope: ScopeId,
}
fn entity(value: u32) -> EntityDef {
    EntityDef {
        label: "Atomic fixture entity".into(),
        parent: None,
        components: BTreeMap::from([
            (engine_model::TRANSFORM.into(), json!(Transform::default())),
            (MARKER.into(), json!(Marker { value })),
        ]),
    }
}
fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "a70c0000-0000-4000-8000-000000000000".into(),
        label: "Atomic runtime command fixture".into(),
        entities: BTreeMap::from([(ACTOR.into(), entity(0)), (TARGET.into(), entity(3))]),
    }
}
fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.enable_player_controls("fixture.pause")?;
    builder.add_plugin(DeferredCommandsPlugin)?;
    builder.add_plugin(OwnershipScopesPlugin)?;
    builder.add_plugin(AtomicCommandsPlugin)?;
    builder.register_component::<Marker>(
        MARKER,
        json!({"fields":{"value":"u32<=100"}}),
        |value| bounded(value.value),
    )?;
    builder.register_resource(TALLY, Tally { value: 2 }, |value| bounded(value.value))?;
    builder.register_message::<Notice>()?;
    builder.enable_atomic_resource::<Tally>()?;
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
fn replacement(value: u32) -> EntityBatch {
    EntityBatch {
        replace: BTreeMap::from([(TARGET.into(), entity(value))]),
        ..Default::default()
    }
}
fn atomic(world: &EngineWorld, spawn: &str, value: u32) -> Result<AtomicCommandBatch, String> {
    let observation = world.observe_atomic_resource::<Tally>()?;
    let mut batch = AtomicCommandBatch::new(EntityBatch {
        spawn: BTreeMap::from([(spawn.into(), entity(11))]),
        replace: BTreeMap::from([(TARGET.into(), entity(value))]),
        ..Default::default()
    });
    batch.compare_exchange_resource(world, &observation, Tally { value: 9 })?;
    batch.publish_message(world, Notice { value: 9 })?;
    Ok(batch)
}
fn setup(run: &mut Engine, kind: &str) -> Result<Handles, String> {
    let mut handles = None;
    edit(run, |world| {
        let owner = world.entity_lifetime(ACTOR).unwrap();
        let scope = world.create_scope(&owner, None)?;
        let reader = world.subscribe_messages::<Notice>(None)?;
        let mut commands = Vec::new();
        if kind == "mixed_order" {
            // An unrelated owner-component edit shares this ticket stream but
            // does not invalidate the atomic command's TARGET preimage.
            commands.push(world.defer_entity_batch(
                &owner,
                EntityBatch {
                    replace: BTreeMap::from([(ACTOR.into(), entity(4))]),
                    ..Default::default()
                },
            )?);
        }
        if kind == "capacity_atomicity" {
            let observation = world.observe_atomic_resource::<Tally>()?;
            for _ in 0..64 {
                let mut batch = AtomicCommandBatch::new(EntityBatch::default());
                batch.compare_exchange_resource(world, &observation, Tally { value: 2 })?;
                commands.push(world.defer_atomic_batch(&owner, batch)?);
            }
        } else {
            let batch = atomic(world, CHILD, 5)?;
            commands.push(if kind == "scope_cancel" {
                world.defer_scoped_atomic_batch(&scope, batch)?
            } else {
                world.defer_atomic_batch(&owner, batch)?
            });
        }
        if kind == "mixed_order" {
            commands.push(world.defer_entity_batch(&owner, replacement(6))?);
            // It is admitted against the same resource preimage. The first
            // atomic command spends it; this later one must reject as a whole.
            let observation = world.observe_atomic_resource::<Tally>()?;
            let mut later = AtomicCommandBatch::new(EntityBatch {
                spawn: BTreeMap::from([(REJECTED_CHILD.into(), entity(11))]),
                ..Default::default()
            });
            later.compare_exchange_resource(world, &observation, Tally { value: 9 })?;
            later.publish_message(world, Notice { value: 9 })?;
            commands.push(world.defer_atomic_batch(&owner, later)?);
        }
        if kind == "scope_cancel" {
            world.cancel_scope(&scope)?;
            commands.push(world.defer_entity_batch(
                &owner,
                EntityBatch {
                    spawn: BTreeMap::from([(SIBLING.into(), entity(12))]),
                    ..Default::default()
                },
            )?);
        }
        handles = Some(Handles {
            commands,
            reader,
            scope,
        });
        Ok(())
    })?;
    Ok(handles.unwrap())
}
fn domain(run: &Engine, handles: &Handles) -> Result<Value, String> {
    Ok(
        json!({"scene":run.world().scene()?,"tally":run.world().resource::<Tally>().unwrap(),"messages":run.world().read_messages::<Notice>(handles.reader,128)?}),
    )
}
fn observe(run: &Engine, handles: &Handles) -> Result<Value, String> {
    Ok(json!({
        "snapshot":run.snapshot()?,"checkpoint":run.checkpoint()?,"domain":domain(run,handles)?,
        "pending":run.world().pending_deferred_commands(),
        "receipts":handles.commands.iter().map(|id|run.world().deferred_receipt(*id)).collect::<Vec<_>>(),
        "scope":run.world().scope_observation(&handles.scope)?
    }))
}
fn restore(run: &Engine) -> Result<Engine, String> {
    let text = serde_json::to_string(&run.checkpoint()?).map_err(|error| error.to_string())?;
    builder()?.restore_checkpoint(
        scene(),
        serde_json::from_str(&text).map_err(|error| error.to_string())?,
    )
}
fn capacity(run: &Engine, handles: &Handles) -> Result<(), String> {
    let before = run.checkpoint()?;
    let candidate = run.edited_candidate(|world| {
        let owner = world.entity_lifetime(ACTOR).unwrap();
        let mut batch = AtomicCommandBatch::new(EntityBatch::default());
        let observed = world.observe_atomic_resource::<Tally>()?;
        batch.compare_exchange_resource(world, &observed, Tally { value: 2 })?;
        if world.defer_atomic_batch(&owner, batch).is_ok() {
            return Err("Atomic ticket capacity failed to reject the 65th record".into());
        }
        if world
            .defer_entity_batch(&owner, EntityBatch::default())
            .is_ok()
        {
            return Err("Legacy command bypassed shared atomic queue capacity".into());
        }
        if !world
            .read_messages::<Notice>(handles.reader, 128)?
            .is_empty()
        {
            return Err("Capacity rejection leaked a typed publication".into());
        }
        Ok(())
    })?;
    if candidate.checkpoint()? != before {
        return Err("Atomic capacity rejection changed complete state or consumed an ID".into());
    }
    Ok(())
}
fn oracle(
    run: &Engine,
    handles: &Handles,
    kind: &str,
    index: usize,
    before: &Value,
) -> Result<(), String> {
    let waiting = kind == "paused_pending_terminal" && index < 3;
    if waiting {
        if domain(run, handles)? != *before
            || run.world().pending_deferred_commands().len() != 1
            || run.world().deferred_receipt(handles.commands[0]).is_some()
        {
            return Err("Paused atomic command executed or published a terminal result".into());
        }
        return Ok(());
    }
    let applied = ["success", "mixed_order", "paused_pending_terminal"].contains(&kind);
    let expected_tally = if applied {
        9
    } else if kind == "resource_conflict" {
        3
    } else {
        2
    };
    let expected_marker = if kind == "mixed_order" {
        6
    } else if applied {
        5
    } else {
        3
    };
    if run.world().resource::<Tally>().unwrap().value != expected_tally
        || run.world().get::<Marker>(TARGET).unwrap().value != expected_marker
    {
        return Err("Atomic component/resource domain oracle differs".into());
    }
    if kind == "mixed_order" && run.world().get::<Marker>(ACTOR).unwrap().value != 4 {
        return Err("Atomic commit lost the earlier unrelated legacy component edit".into());
    }
    let messages = run.world().read_messages::<Notice>(handles.reader, 128)?;
    if messages.len() != usize::from(applied)
        || messages.iter().any(|message| message.payload.value != 9)
    {
        return Err("Atomic messages were lost, leaked or duplicated".into());
    }
    if applied {
        if run.world().entity_generation(CHILD) != Some(1) {
            return Err(
                "Atomic spawn was missing, duplicated or changed incarnation on replay".into(),
            );
        }
    } else if run.world().contains(CHILD) {
        return Err("Rejected/cancelled atomic spawn escaped".into());
    }
    if run.world().contains(REJECTED_CHILD) {
        return Err("A conflicting later atomic command partially spawned its entity".into());
    }
    if kind == "scope_cancel" && !run.world().contains(SIBLING) {
        return Err("Scope cancellation suppressed unrelated legacy command".into());
    }
    if [
        "resource_conflict",
        "owner_reuse",
        "target_reuse",
        "capacity_atomicity",
    ]
    .contains(&kind)
        && domain(run, handles)? != *before
    {
        return Err("Rejected/cancelled/empty atomic command changed domain state".into());
    }
    for (position, id) in handles.commands.iter().enumerate() {
        let receipt = run
            .world()
            .deferred_receipt(*id)
            .ok_or("Missing durable command receipt")?;
        let expected = if kind == "mixed_order" && position == 3 || kind == "resource_conflict" {
            "rejected"
        } else if ["owner_reuse", "target_reuse"].contains(&kind)
            || kind == "scope_cancel" && position == 0
        {
            "cancelled"
        } else {
            "applied"
        };
        let actual = match receipt.outcome {
            DeferredOutcome::Applied => "applied",
            DeferredOutcome::Cancelled { .. } => "cancelled",
            DeferredOutcome::Rejected { .. } => "rejected",
        };
        if actual != expected {
            return Err(format!(
                "Atomic receipt {position} expected {expected}, got {actual}"
            ));
        }
        let cancellation = match kind {
            "owner_reuse" => Some(DeferredCancellation::OwnerExpired),
            "target_reuse" => Some(DeferredCancellation::TargetExpired),
            "scope_cancel" if position == 0 => Some(DeferredCancellation::Explicit),
            _ => None,
        };
        if cancellation.as_ref().is_some_and(|expected| !matches!(&receipt.outcome,DeferredOutcome::Cancelled {reason} if reason == expected)) {
            return Err("Atomic command recorded the wrong incarnation/scope cancellation reason".into());
        }
    }
    if !run.world().pending_deferred_commands().is_empty() {
        return Err("Atomic command was requeued after its terminal receipt".into());
    }
    Ok(())
}

pub fn run() -> Result<Value, String> {
    let mut trials = Vec::new();
    let mut metrics = Vec::new();
    for kind in CASES {
        let mut run = builder()?.build(scene(), 41)?;
        let handles = setup(&mut run, kind)?;
        if kind == "capacity_atomicity" {
            capacity(&run, &handles)?;
        }
        if run.world().get::<Marker>(TARGET).unwrap().value != 3
            || run.world().resource::<Tally>().unwrap().value != 2
            || run.world().contains(CHILD)
            || !run
                .world()
                .read_messages::<Notice>(handles.reader, 128)?
                .is_empty()
        {
            return Err("Atomic admission published domain effects before its boundary".into());
        }
        match kind {
            "resource_conflict" => edit(&mut run, |world| {
                world.resource_mut::<Tally>().unwrap().value = 3;
                Ok(())
            })?,
            "owner_reuse" | "target_reuse" => edit(&mut run, |world| {
                let owner = if kind == "owner_reuse" { ACTOR } else { TARGET };
                world.despawn(owner)?;
                world.spawn(owner, entity(if owner == ACTOR { 0 } else { 3 }))?;
                Ok(())
            })?,
            "paused_pending_terminal" => run.set_player_paused(true)?,
            _ => {}
        }
        let before = domain(&run, &handles)?;
        let midpoint = observe(&run, &handles)?;
        let wire = serde_json::to_string(&handles).map_err(|error| error.to_string())?;
        let restored_handles: Handles =
            serde_json::from_str(&wire).map_err(|error| error.to_string())?;
        let mut restored = restore(&run)?;
        if observe(&restored, &restored_handles)? != midpoint {
            return Err(
                "Atomic pending JSON restore executed work or changed captured observations".into(),
            );
        }
        let reconciled = run.edited_candidate(|_| Ok(()))?;
        if reconciled.checkpoint()? != run.checkpoint()? {
            return Err("Zero-time atomic reconciliation changed a pending queue".into());
        }
        let mut samples = Vec::new();
        let mut terminal_saved = None;
        for index in 0..TICKS {
            if kind == "paused_pending_terminal" && index == 3 {
                run.set_player_paused(false)?;
                restored.set_player_paused(false)?;
            }
            if index == 4 {
                terminal_saved = Some(observe(&run, &handles)?);
                restored = restore(&run)?;
                if observe(&restored, &restored_handles)? != observe(&run, &handles)? {
                    return Err("Terminal atomic receipt changed on JSON restore".into());
                }
            }
            run.step(InputState::default())?;
            restored.step(InputState::default())?;
            oracle(&run, &handles, kind, index, &before)?;
            let sample = observe(&run, &handles)?;
            if sample != observe(&restored, &restored_handles)? {
                return Err(format!(
                    "Atomic {kind} complete restored continuation differs at boundary {index}"
                ));
            }
            samples.push(sample);
        }
        metrics.push(json!({"kind":kind,"restored_boundaries":TICKS,"tickets":handles.commands.len(),"pending_and_terminal_json_restore":true,"complete_restored_continuation":true}));
        trials.push(json!({"kind":kind,"handles":handles,"midpoint":midpoint,"samples":samples,"terminal_saved":terminal_saved}));
    }
    Ok(
        json!({"passed":true,"assertions":["component_resource_spawn_message_commit","no_admission_publication","resource_compare_exchange_conflict_is_atomic","mixed_legacy_atomic_ticket_order","owner_and_target_incarnation_guards","scoped_atomic_cancellation_preserves_legacy_sibling","pause_preserves_pending_batch","terminal_receipt_restore_does_not_reexecute","typed_publication_exactly_once","spawn_incarnation_exactly_once","shared_queue_capacity_failure_atomicity","every_boundary_exact_complete_json_restore"],"metrics":metrics,"trials":trials}),
    )
}
