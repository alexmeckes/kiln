//! Complete-state proof for component-specific optimistic atomic patches.
#![allow(dead_code)]
use engine_core::{
    Component, Engine, EngineBuilder, EngineWorld, EntityBatch, InputState, SystemDescriptor,
    TickContext, Transform,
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

pub const ACTOR: &str = "ac0f0000-0000-4000-8000-000000000001";
pub const TARGET: &str = "ac0f0000-0000-4000-8000-000000000002";
const OTHER: &str = "ac0f0000-0000-4000-8000-000000000003";
const CHILD: &str = "ac0f0000-0000-4000-8000-000000000004";
pub const HEALTH: &str = "fixture.atomic_health@1";
const TALLY: &str = "fixture.atomic_component_tally@1";
const TICKS: usize = 8;
const CASES: [&str; 8] = [
    "movement_health",
    "competing_health",
    "insert_absent",
    "remove_present",
    "mixed_failure",
    "owner_target_recycle",
    "scope_cancel",
    "paused_pending_terminal",
];

#[derive(Component, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Health {
    pub value: u32,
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
    const NAME: &'static str = "fixture.atomic_component_notice@1";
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
pub fn entity(health: Option<u32>) -> EntityDef {
    let mut components =
        BTreeMap::from([(engine_model::TRANSFORM.into(), json!(Transform::default()))]);
    if let Some(value) = health {
        components.insert(HEALTH.into(), json!(Health { value }));
    }
    EntityDef {
        label: "Atomic component fixture entity".into(),
        parent: None,
        components,
    }
}
fn scene(kind: &str) -> Scene {
    Scene {
        schema_version: 1,
        id: "ac0f0000-0000-4000-8000-000000000000".into(),
        label: "Atomic component fixture".into(),
        entities: BTreeMap::from([
            (ACTOR.into(), entity(Some(50))),
            (
                TARGET.into(),
                entity(if kind == "insert_absent" {
                    None
                } else {
                    Some(30)
                }),
            ),
            (OTHER.into(), entity(Some(40))),
        ]),
    }
}
pub fn builder(moving: bool) -> Result<EngineBuilder, String> {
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
    builder.enable_atomic_component::<Health>()?;
    builder.register_resource(TALLY, Tally { value: 2 }, |value| bounded(value.value))?;
    builder.register_message::<Notice>()?;
    builder.enable_atomic_resource::<Tally>()?;
    builder.enable_atomic_message::<Notice>()?;
    if moving {
        builder.add_system(
            SystemDescriptor::new("fixture.component_motion").writes(engine_model::TRANSFORM),
            |world: &mut EngineWorld, context: &TickContext| {
                if context.dt > 0. {
                    world.get_mut::<Transform>(TARGET).unwrap().translation[0] += 1.;
                }
                Ok(())
            },
        )?;
    }
    Ok(builder)
}
fn edit(
    run: &mut Engine,
    change: impl FnOnce(&mut EngineWorld) -> Result<(), String>,
) -> Result<(), String> {
    *run = run.edited_candidate(change)?;
    Ok(())
}
fn replacement(
    world: &EngineWorld,
    target: &str,
    value: u32,
) -> Result<AtomicCommandBatch, String> {
    let target = world
        .entity_lifetime(target)
        .ok_or("Missing component target")?;
    let observed = world.observe_atomic_component::<Health>(&target)?;
    let mut batch = AtomicCommandBatch::default();
    batch.replace_component(world, &observed, Health { value })?;
    Ok(batch)
}
fn setup(run: &mut Engine, kind: &str) -> Result<Handles, String> {
    let mut handles = None;
    edit(run, |world| {
        let owner = world.entity_lifetime(ACTOR).unwrap();
        let scope = world.create_scope(&owner, None)?;
        let reader = world.subscribe_messages::<Notice>(None)?;
        let target = world.entity_lifetime(TARGET).unwrap();
        let observed = world.observe_atomic_component::<Health>(&target)?;
        let mut batch = AtomicCommandBatch::default();
        match kind {
            "insert_absent" => {
                batch.insert_component(world, &observed, Health { value: 20 })?;
            }
            "remove_present" => {
                batch.remove_component(world, &observed)?;
            }
            _ => {
                batch.replace_component(world, &observed, Health { value: 20 })?;
            }
        }
        let mixed = [
            "movement_health",
            "competing_health",
            "mixed_failure",
            "paused_pending_terminal",
        ]
        .contains(&kind);
        if mixed {
            batch.entities.spawn.insert(CHILD.into(), entity(Some(11)));
            batch.compare_exchange_resource(
                world,
                &world.observe_atomic_resource::<Tally>()?,
                Tally { value: 9 },
            )?;
            batch.publish_message(world, Notice { value: 9 })?;
        }
        let first = if kind == "scope_cancel" {
            world.defer_scoped_atomic_batch(&scope, batch)?
        } else {
            world.defer_atomic_batch(&owner, batch)?
        };
        let mut commands = vec![first];
        match kind {
            "competing_health" => {
                commands.push(world.defer_atomic_batch(&owner, replacement(world, TARGET, 10)?)?);
            }
            "owner_target_recycle" => {
                let other = world.entity_lifetime(OTHER).unwrap();
                commands.push(world.defer_atomic_batch(&other, replacement(world, ACTOR, 45)?)?);
            }
            "scope_cancel" => {
                world.cancel_scope(&scope)?;
                commands.push(world.defer_atomic_batch(&owner, replacement(world, ACTOR, 45)?)?);
            }
            _ => {}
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
fn observe(run: &Engine, handles: &Handles) -> Result<Value, String> {
    Ok(json!({
        "snapshot":run.snapshot()?, "checkpoint":run.checkpoint()?,
        "health":run.world().get::<Health>(TARGET).map(|value|value.value),
        "actor_health":run.world().get::<Health>(ACTOR).map(|value|value.value),
        "tally":run.world().resource::<Tally>().unwrap(),
        "messages":run.world().read_messages::<Notice>(handles.reader,128)?,
        "pending":run.world().pending_deferred_commands(),
        "receipts":handles.commands.iter().map(|id|run.world().deferred_receipt(*id)).collect::<Vec<_>>(),
        "scope":run.world().scope_observation(&handles.scope)?
    }))
}
fn restore(run: &Engine, kind: &str) -> Result<Engine, String> {
    let text = serde_json::to_string(&run.checkpoint()?).map_err(|error| error.to_string())?;
    builder(true)?.restore_checkpoint(
        scene(kind),
        serde_json::from_str(&text).map_err(|error| error.to_string())?,
    )
}
fn oracle(run: &Engine, handles: &Handles, kind: &str, index: usize) -> Result<(), String> {
    let waiting = kind == "paused_pending_terminal" && index < 3;
    let active_ticks = if kind == "paused_pending_terminal" {
        (index + 1).saturating_sub(3)
    } else {
        index + 1
    };
    if run.world().get::<Transform>(TARGET).unwrap().translation[0] != 10. + active_ticks as f32 {
        return Err("Component patch overwrote unrelated motion or pause advanced movement".into());
    }
    let expected_health = match kind {
        "insert_absent" if waiting => None,
        "remove_present" => None,
        "mixed_failure" => Some(31),
        "owner_target_recycle" | "scope_cancel" => Some(30),
        _ if waiting => Some(30),
        _ => Some(20),
    };
    if run.world().get::<Health>(TARGET).map(|value| value.value) != expected_health {
        return Err(format!(
            "Component {kind} health oracle differs at boundary {index}"
        ));
    }
    if run.world().get::<Health>(ACTOR).unwrap().value
        != if kind == "scope_cancel" { 45 } else { 50 }
    {
        return Err("Component cancellation/recycling affected unrelated owner health".into());
    }
    let committed_mixed = !waiting
        && [
            "movement_health",
            "competing_health",
            "paused_pending_terminal",
        ]
        .contains(&kind);
    if run.world().resource::<Tally>().unwrap().value != if committed_mixed { 9 } else { 2 }
        || run.world().entity_generation(CHILD) != if committed_mixed { Some(1) } else { None }
    {
        return Err(
            "Atomic component/resource/spawn effects partially committed or replayed".into(),
        );
    }
    let messages = run.world().read_messages::<Notice>(handles.reader, 128)?;
    if messages.len() != usize::from(committed_mixed)
        || messages.iter().any(|message| message.payload.value != 9)
    {
        return Err("Atomic component messages leaked, disappeared or duplicated".into());
    }
    if waiting {
        if run.world().pending_deferred_commands().len() != 1
            || run.world().deferred_receipt(handles.commands[0]).is_some()
        {
            return Err("Paused component batch lost its pending state".into());
        }
        return Ok(());
    }
    for (position, id) in handles.commands.iter().enumerate() {
        let actual = &run
            .world()
            .deferred_receipt(*id)
            .ok_or("Missing component command receipt")?
            .outcome;
        let cancellation = match (kind, position) {
            ("owner_target_recycle", 0) => Some(DeferredCancellation::TargetExpired),
            ("owner_target_recycle", 1) => Some(DeferredCancellation::OwnerExpired),
            ("scope_cancel", 0) => Some(DeferredCancellation::Explicit),
            _ => None,
        };
        let valid = if let Some(reason) = cancellation {
            matches!(actual,DeferredOutcome::Cancelled {reason:actual} if *actual==reason)
        } else if kind == "mixed_failure" || kind == "competing_health" && position == 1 {
            matches!(actual, DeferredOutcome::Rejected { .. })
        } else {
            matches!(actual, DeferredOutcome::Applied)
        };
        if !valid {
            return Err(format!(
                "Unexpected component receipt for {kind}, ticket {position}: {actual:?}"
            ));
        }
    }
    if !run.world().pending_deferred_commands().is_empty() {
        return Err("Terminal component batch was requeued".into());
    }
    Ok(())
}

// A separate bounded transport probe leaves the eight standard trials unchanged.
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
    let mut source = scene("transport");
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
    let mut builder = builder(false)?;
    builder.enable_atomic_component::<Transform>()?;
    builder.register_resource(
        "fixture.atomic_transport_float@1",
        TransportFloat {
            value: 1.,
            zero: -0.,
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
            replace: BTreeMap::from([(OTHER.into(), entity(Some(41)))]),
            ..Default::default()
        });
        batch.replace_component(
            world,
            &observed,
            Transform {
                translation: [2., 0., 0.],
                ..Default::default()
            },
        )?;
        batch.compare_exchange_resource(
            world,
            &world.observe_atomic_resource::<TransportFloat>()?,
            TransportFloat {
                value: 2.,
                zero: 0.,
            },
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
            || value.value != 2.
            || value.zero.to_bits() != 0
            || messages.len() != 1
            || messages[0].payload.value != 2.
            || messages[0].payload.zero.to_bits() != 0
            || !run.world().pending_deferred_commands().is_empty()
        {
            return Err(
                "JavaScript-number transport changed atomic outcome or duplicated publication"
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
        let mut run = builder(true)?.build(scene(kind), 43)?;
        let handles = setup(&mut run, kind)?;
        if run.world().get::<Health>(TARGET).map(|value| value.value)
            != if kind == "insert_absent" {
                None
            } else {
                Some(30)
            }
            || run.world().resource::<Tally>().unwrap().value != 2
            || run.world().contains(CHILD)
            || !run
                .world()
                .read_messages::<Notice>(handles.reader, 128)?
                .is_empty()
        {
            return Err("Component admission published effects before its boundary".into());
        }
        edit(&mut run, |world| {
            world.get_mut::<Transform>(TARGET).unwrap().translation[0] = 10.;
            if kind == "mixed_failure" {
                world.get_mut::<Health>(TARGET).unwrap().value = 31;
            }
            if kind == "owner_target_recycle" {
                for (id, value) in [(TARGET, 30), (OTHER, 40)] {
                    world.despawn(id)?;
                    world.spawn(id, entity(Some(value)))?;
                }
                world.get_mut::<Transform>(TARGET).unwrap().translation[0] = 10.;
            }
            Ok(())
        })?;
        if kind == "paused_pending_terminal" {
            run.set_player_paused(true)?;
        }
        let midpoint = observe(&run, &handles)?;
        let text = serde_json::to_string(&handles).map_err(|error| error.to_string())?;
        let restored_handles: Handles =
            serde_json::from_str(&text).map_err(|error| error.to_string())?;
        let mut restored = restore(&run, kind)?;
        if observe(&restored, &restored_handles)? != midpoint {
            return Err("Pending component JSON restore changed or executed work".into());
        }
        let zero_time = run.edited_candidate(|_| Ok(()))?;
        if zero_time.checkpoint()? != run.checkpoint()? {
            return Err("Zero-time component reconciliation changed a captured operation".into());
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
                restored = restore(&run, kind)?;
                if observe(&restored, &restored_handles)? != observe(&run, &handles)? {
                    return Err("Terminal component JSON restore changed receipts".into());
                }
            }
            run.step(InputState::default())?;
            restored.step(InputState::default())?;
            oracle(&run, &handles, kind, index)?;
            let sample = observe(&run, &handles)?;
            if sample != observe(&restored, &restored_handles)? {
                return Err(format!(
                    "Component {kind} restored state differs at boundary {index}"
                ));
            }
            samples.push(sample);
        }
        trials.push(json!({"kind":kind,"handles":handles,"midpoint":midpoint,"terminal_saved":terminal_saved,"samples":samples}));
    }
    Ok(
        json!({"passed":true,"assertions":["component_cas_preserves_independent_movement","same_component_competing_batch_rejects","insert_requires_absence","remove_requires_presence","mixed_failure_preserves_all_domain_effects","owner_and_target_incarnations_pin_commands","scope_cancellation_preserves_sibling","pause_pending_and_terminal_restore","exactly_once_spawn_and_message","complete_every_boundary_json_restored_continuation"],"metrics":{"cases":8,"continuation_boundaries_per_case":TICKS},"trials":trials,"transport_expected":resume_transport_checkpoint(&pending_transport_checkpoint()?)?}),
    )
}
