//! Atomic sight scheduling; hearing and memory still resolve every boundary.
use super::*;
use engine_core::deferred_commands::EntityLifetime;
use std::collections::{BTreeMap, BTreeSet};

pub const PERCEPTION_BUDGETED_SIGHT: &str = "engine.perception_budgeted_sight@1";
const CONFIG: &str = "engine.perception_budgeted_sight_config@1";
struct Configuration {
    sight_budget: usize,
}
fn configuration(world: &EngineWorld, schedule: &Schedule) -> Result<(), String> {
    let configuration = world
        .extension::<Configuration>()
        .ok_or("Missing budgeted perception immutable configuration")?;
    if schedule.sight_budget != configuration.sight_budget {
        return Err(
            "Saved perception sight quota differs from immutable application configuration".into(),
        );
    }
    Ok(())
}
pub const MIN_PERCEPTION_SIGHT_BUDGET: usize = 128;
pub const MAX_PERCEPTION_SIGHT_BUDGET: usize = 4096;
pub const MAX_PERCEPTION_SIGHT_AGE: u32 = 216000;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct DatedSight {
    sampled_tick: u64,
    sampled_sequence: u64,
    frame: PerceptionFrame,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Sensor {
    owner: EntityLifetime,
    source_hash: String,
    admitted_sequence: u64,
    last_sight: Option<DatedSight>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Schedule {
    sight_budget: usize,
    /// Counts producer boundaries, never wall-clock time or independent clocks.
    sequence: u64,
    /// Historical lexical continuation, even after the entity is removed.
    cursor: Option<String>,
    sensors: BTreeMap<String, Sensor>,
    last_sensors_sampled: usize,
    last_reserved_units: usize,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PerceptionBudgetObservation {
    pub sight_budget: usize,
    pub sequence: u64,
    pub last_sensors_sampled: usize,
    pub last_reserved_units: usize,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PerceptionSightObservation {
    pub sampled_tick: u64,
    /// Admitted perception boundaries since this sight sample; pause freezes it.
    pub age_ticks: u32,
    pub current_frame_sampled: bool,
    /// Exact historical sight geometry; sounds are always empty.
    pub frame: PerceptionFrame,
    pub any_visible: bool,
}
pub fn inspect_perception_budget(world: &EngineWorld) -> Option<PerceptionBudgetObservation> {
    let s = world.resource::<Schedule>()?;
    Some(PerceptionBudgetObservation {
        sight_budget: s.sight_budget,
        sequence: s.sequence,
        last_sensors_sampled: s.last_sensors_sampled,
        last_reserved_units: s.last_reserved_units,
    })
}
/// Returns only a previously completed physical sight frame. The age bound is
/// explicit: hearing never refreshes sight, and retained target IDs are history.
pub fn perception_sight_observation(
    world: &EngineWorld,
    id: &str,
    max_age_ticks: u32,
) -> Result<Option<PerceptionSightObservation>, String> {
    if max_age_ticks > MAX_PERCEPTION_SIGHT_AGE {
        return Err("Perception sight max age must be0..216000".into());
    }
    let state = runtime::inspect_perception(world, id)?;
    let source = world.get::<Perception>(id).unwrap();
    let (sampled_tick, age, current_frame_sampled, frame) =
        if let Some(schedule) = world.resource::<Schedule>() {
            configuration(world, schedule)?;
            let sensor = schedule
                .sensors
                .get(id)
                .ok_or("Missing budgeted perception sensor binding")?;
            if world.entity_lifetime(id).as_ref() != Some(&sensor.owner)
                || sensor.source_hash != state.source_hash
            {
                return Err("Budgeted perception owner/source binding changed".into());
            }
            let Some(last) = &sensor.last_sight else {
                return Ok(None);
            };
            let age = schedule
                .sequence
                .checked_sub(last.sampled_sequence)
                .ok_or("Perception sight sequence exceeds producer")?;
            (
                last.sampled_tick,
                age,
                last.sampled_sequence == schedule.sequence,
                &last.frame,
            )
        } else {
            let Some(frame) = state.frame.as_ref() else {
                return Ok(None);
            };
            (state.sampled_tick, 0, true, frame)
        };
    if sampled_tick >= world.tick() || age > u64::from(max_age_ticks) {
        return Ok(None);
    }
    let mut frame = frame.clone();
    frame.sounds.clear();
    let any_visible = runtime::resolve(source, &[], &frame)
        .0
        .iter()
        .any(|m| m.visible);
    Ok(Some(PerceptionSightObservation {
        sampled_tick,
        age_ticks: age as u32,
        current_frame_sampled,
        frame,
        any_visible,
    }))
}
/// Install after PerceptionPlugin. A selected sensor consumes one complete
/// current-boundary sight sample, reserving max(1, total target declarations).
/// Existing factories and the ordinary plugin retain exact full sight sampling.
pub struct PerceptionBudgetedPlugin {
    pub sight_budget: usize,
}
impl Plugin for PerceptionBudgetedPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        if !builder.catalog()["systems"]
            .as_array()
            .is_some_and(|s| s.iter().any(|s| s["name"] == "features.perception"))
        {
            return Err("Install PerceptionPlugin before PerceptionBudgetedPlugin".into());
        }
        builder.register_resource(
            PERCEPTION_BUDGETED_SIGHT,
            Schedule {
                sight_budget: self.sight_budget,
                sequence: 0,
                cursor: None,
                sensors: BTreeMap::new(),
                last_sensors_sampled: 0,
                last_reserved_units: 0,
            },
            validate,
        )?;
        builder.register_resource_clock_fields::<Schedule>(
            PERCEPTION_BUDGETED_SIGHT,
            engine_core::ClockFields::new(&["/sensors/*/last_sight/sampled_tick"]),
        )?;
        builder.register_extension(
            CONFIG,
            json!({
                "version":1,"sight_budget":self.sight_budget,
                "quota_unit":"max(1,total_target_declarations)_per_atomic_sensor",
                "min_budget":MIN_PERCEPTION_SIGHT_BUDGET,"max_budget":MAX_PERCEPTION_SIGHT_BUDGET,
                "fairness":"saved_uuid_cursor","freshness":"admitted_producer_sequence",
                "unsampled":"empty_current_sight_with_hearing_and_memory_decay",
                "history":"source_and_incarnation_owned_last_actual_sight",
            }),
            Configuration {
                sight_budget: self.sight_budget,
            },
        )?;
        Ok(())
    }
}
/// Register before installing the behavior registry and FeaturesPlugin, just like
/// other optional capability packs. Adding the budget plugin alone does not
/// replace a factory's already-installed immutable behavior registry.
pub fn register_perception_budgeted_behaviors(
    registry: &mut crate::BehaviorRegistry,
) -> Result<(), String> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Recent {
        max_age_ticks: u32,
    }
    let descriptor=crate::BehaviorCapabilityDescriptor {
        name:"perception.visible_recent".into(), version:1,
        description:"Any target was visible in an explicitly bounded-age completed sight frame. Hearing never refreshes sight.".into(),
        arguments:BTreeMap::from([("max_age_ticks".into(),crate::BehaviorValueType::Integer)]),
        required_component:Some(PERCEPTION.into()),
        reads:vec![PERCEPTION_STATE.into(),PERCEPTION_BUDGETED_SIGHT.into()], writes:vec![],
    };
    registry.register_condition(
        descriptor,
        |args: &Recent| {
            if args.max_age_ticks <= MAX_PERCEPTION_SIGHT_AGE {
                Ok(())
            } else {
                Err("Perception sight max age must be0..216000".into())
            }
        },
        |_, _, _| Ok(()),
        |world, id, args, _| {
            Ok(perception_sight_observation(world, id, args.max_age_ticks)?
                .is_some_and(|sight| sight.any_visible))
        },
    )
}
fn validate(s: &Schedule) -> Result<(), String> {
    if !(MIN_PERCEPTION_SIGHT_BUDGET..=MAX_PERCEPTION_SIGHT_BUDGET).contains(&s.sight_budget)
        || s.sequence > engine_core::MAX_TICK
        || s.sensors.len() > 32
        || s.cursor
            .as_ref()
            .is_some_and(|id| uuid::Uuid::parse_str(id).is_err())
        || s.last_sensors_sampled > 32
        || s.last_reserved_units > s.sight_budget
        || (s.sequence == 0
            && (s.cursor.is_some() || s.last_sensors_sampled != 0 || s.last_reserved_units != 0))
    {
        return Err("Invalid bounded perception schedule quota/cursor/counters".into());
    }
    for (id, sensor) in &s.sensors {
        if uuid::Uuid::parse_str(id).is_err()
            || sensor.owner.entity_id != *id
            || !crate::asset_id(&sensor.source_hash)
            || sensor.admitted_sequence > s.sequence
        {
            return Err("Invalid budgeted perception sensor binding".into());
        }
        if let Some(last) = &sensor.last_sight {
            if last.sampled_tick > engine_core::MAX_TICK
                || last.sampled_sequence == 0
                || last.sampled_sequence > s.sequence
                || last.sampled_sequence <= sensor.admitted_sequence
                || !last.frame.sounds.is_empty()
            {
                return Err("Invalid dated perception sight frame".into());
            }
            validation::sample_frame(&last.frame)?;
        }
    }
    Ok(())
}
/// Zero-time maintenance binds new owners and explicit source resets, while
/// preserving existing clocks, recorded frames and fairness exactly on no-ops.
pub(super) fn synchronize(world: &mut EngineWorld) -> Result<(), String> {
    let Some(schedule) = world.resource::<Schedule>() else {
        return Ok(());
    };
    configuration(world, schedule)?;
    let ids = world.query::<Perception>();
    let mut updates = Vec::new();
    for id in &ids {
        let owner = world
            .entity_lifetime(id)
            .ok_or("Missing perception sensor lifetime")?;
        let state = world
            .get::<PerceptionState>(id)
            .ok_or("Missing perception state")?;
        let old = schedule.sensors.get(id);
        let owner_changed = old.is_some_and(|s| s.owner != owner);
        if old.is_none() || owner_changed || state.frame.is_none() {
            updates.push((
                id.clone(),
                Sensor {
                    owner,
                    source_hash: state.source_hash.clone(),
                    admitted_sequence: schedule.sequence,
                    last_sight: None,
                },
                owner_changed,
            ));
        } else if old.is_some_and(|sensor| sensor.source_hash != state.source_hash) {
            return Err(
                "Budgeted perception source changed without an explicit state reset".into(),
            );
        }
    }
    // Reusing an owner cannot transfer a deliberately copied old runtime frame.
    for (id, _, owner_changed) in &updates {
        if *owner_changed {
            let state = runtime::empty_state(world, id)?;
            world.insert(id, state)?;
        }
    }
    let schedule = world.resource_mut::<Schedule>().unwrap();
    schedule
        .sensors
        .retain(|id, _| ids.binary_search(id).is_ok());
    for (id, sensor, _) in updates {
        schedule.sensors.insert(id, sensor);
    }
    Ok(())
}
pub(super) struct Pass {
    sequence: u64,
    cursor: Option<String>,
    selected: BTreeSet<String>,
    reserved: usize,
    histories: Vec<(String, DatedSight)>,
}
impl Pass {
    pub(super) fn samples(&self, id: &str) -> bool {
        self.selected.contains(id)
    }
    pub(super) fn record(&mut self, id: &str, tick: u64, frame: &PerceptionFrame) {
        if self.samples(id) {
            let mut frame = frame.clone();
            frame.sounds.clear();
            self.histories.push((
                id.into(),
                DatedSight {
                    sampled_tick: tick,
                    sampled_sequence: self.sequence,
                    frame,
                },
            ));
        }
    }
}
pub(super) fn plan(
    world: &EngineWorld,
    ids: &[String],
    target_count: usize,
) -> Result<Option<Pass>, String> {
    let Some(schedule) = world.resource::<Schedule>() else {
        return Ok(None);
    };
    validate(schedule)?;
    configuration(world, schedule)?;
    let sequence = schedule
        .sequence
        .checked_add(1)
        .filter(|s| *s <= engine_core::MAX_TICK)
        .ok_or("Perception producer sequence exhausted")?;
    let mut order = ids.to_vec();
    if let Some(cursor) = &schedule.cursor {
        let next = order.partition_point(|id| id <= cursor);
        order.rotate_left(next);
    }
    let charge = target_count.max(1);
    let count = (schedule.sight_budget / charge).min(order.len());
    let cursor = count
        .checked_sub(1)
        .and_then(|index| order.get(index))
        .cloned()
        .or_else(|| schedule.cursor.clone());
    let selected = order.into_iter().take(count).collect();
    Ok(Some(Pass {
        sequence,
        cursor,
        selected,
        reserved: charge * count,
        histories: Vec::with_capacity(count),
    }))
}
pub(super) fn commit(world: &mut EngineWorld, pass: Option<Pass>) -> Result<(), String> {
    let Some(pass) = pass else { return Ok(()) };
    let schedule = world
        .resource_mut::<Schedule>()
        .ok_or("Perception budget disappeared during update")?;
    schedule.sequence = pass.sequence;
    schedule.cursor = pass.cursor;
    schedule.last_sensors_sampled = pass.selected.len();
    schedule.last_reserved_units = pass.reserved;
    for (id, last_sight) in pass.histories {
        schedule
            .sensors
            .get_mut(&id)
            .ok_or("Perception schedule member disappeared")?
            .last_sight = Some(last_sight);
    }
    Ok(())
}
pub(super) fn synchronize_read(
    world: &engine_core::ReadWorld<'_>,
    ids: &[String],
    states: &BTreeMap<String, (String, bool)>,
) -> Result<Option<(Schedule, Vec<String>)>, String> {
    if !world.is_resource_registered::<Schedule>() {
        return Ok(None);
    }
    let Some(existing) = world.resource::<Schedule>()? else {
        return Ok(None);
    };
    let configuration = world
        .extension::<Configuration>()
        .ok_or("Missing budgeted perception immutable configuration")?;
    if existing.sight_budget != configuration.sight_budget {
        return Err(
            "Saved perception sight quota differs from immutable application configuration".into(),
        );
    }
    let mut schedule = existing.clone();
    let mut reset_owners = Vec::new();
    let mut updates = Vec::new();
    for id in ids {
        let owner = world
            .entity_lifetime(id)?
            .ok_or("Missing perception sensor lifetime")?;
        let (source_hash, frame_is_none) = states.get(id).ok_or("Missing perception state")?;
        let old = schedule.sensors.get(id);
        let owner_changed = old.is_some_and(|s| s.owner != owner);
        if old.is_none() || owner_changed || *frame_is_none {
            updates.push((
                id.clone(),
                Sensor {
                    owner,
                    source_hash: source_hash.clone(),
                    admitted_sequence: schedule.sequence,
                    last_sight: None,
                },
            ));
            if owner_changed {
                reset_owners.push(id.clone());
            }
        } else if old.is_some_and(|sensor| sensor.source_hash != *source_hash) {
            return Err(
                "Budgeted perception source changed without an explicit state reset".into(),
            );
        }
    }
    schedule
        .sensors
        .retain(|id, _| ids.binary_search(id).is_ok());
    for (id, sensor) in updates {
        schedule.sensors.insert(id, sensor);
    }
    Ok(Some((schedule, reset_owners)))
}

pub(super) fn plan_from_schedule(
    world: &engine_core::ReadWorld<'_>,
    schedule: &Schedule,
    ids: &[String],
    target_count: usize,
) -> Result<Pass, String> {
    validate(schedule)?;
    let configuration = world
        .extension::<Configuration>()
        .ok_or("Missing budgeted perception immutable configuration")?;
    if schedule.sight_budget != configuration.sight_budget {
        return Err(
            "Saved perception sight quota differs from immutable application configuration".into(),
        );
    }
    let sequence = schedule
        .sequence
        .checked_add(1)
        .filter(|s| *s <= engine_core::MAX_TICK)
        .ok_or("Perception producer sequence exhausted")?;
    let mut order = ids.to_vec();
    if let Some(cursor) = &schedule.cursor {
        let next = order.partition_point(|id| id <= cursor);
        order.rotate_left(next);
    }
    let charge = target_count.max(1);
    let count = (schedule.sight_budget / charge).min(order.len());
    let cursor = count
        .checked_sub(1)
        .and_then(|index| order.get(index))
        .cloned()
        .or_else(|| schedule.cursor.clone());
    let selected = order.into_iter().take(count).collect();
    Ok(Pass {
        sequence,
        cursor,
        selected,
        reserved: charge * count,
        histories: Vec::with_capacity(count),
    })
}

pub(super) fn apply_pass(schedule: &mut Schedule, pass: Pass) -> Result<(), String> {
    schedule.sequence = pass.sequence;
    schedule.cursor = pass.cursor;
    schedule.last_sensors_sampled = pass.selected.len();
    schedule.last_reserved_units = pass.reserved;
    for (id, last_sight) in pass.histories {
        schedule
            .sensors
            .get_mut(&id)
            .ok_or("Perception schedule member disappeared")?
            .last_sight = Some(last_sight);
    }
    Ok(())
}

pub(super) fn restored(world: &EngineWorld) -> Result<(), String> {
    let Some(schedule) = world.resource::<Schedule>() else {
        return Ok(());
    };
    validate(schedule)?;
    configuration(world, schedule)?;
    if schedule.sequence > world.tick() {
        return Err("Perception producer sequence exceeds completed gameplay boundaries".into());
    }
    if world.query::<Perception>() != schedule.sensors.keys().cloned().collect::<Vec<_>>() {
        return Err("Budgeted perception sensor membership differs".into());
    }
    for (id, sensor) in &schedule.sensors {
        let state = world
            .get::<PerceptionState>(id)
            .ok_or("Missing budgeted perception state")?;
        let source = world.get::<Perception>(id).unwrap();
        if world.entity_lifetime(id).as_ref() != Some(&sensor.owner)
            || state.source_hash != sensor.source_hash
        {
            return Err("Budgeted perception sensor incarnation/source differs".into());
        }
        if let Some(last) = &sensor.last_sight {
            if last.sampled_tick >= world.tick()
                || last.sampled_tick > state.sampled_tick
                || last.sampled_sequence > last.sampled_tick.saturating_add(1)
            {
                return Err("Budgeted perception sight clock exceeds its completed state".into());
            }
            validation::sight_source(source, &last.frame)?;
            if last.frame.sight.iter().any(|sample| sample.target == *id) {
                return Err("Historical perception sight cannot include its own sensor".into());
            }
            let current = state
                .frame
                .as_ref()
                .ok_or("Budgeted sight requires initialized state")?;
            if last.sampled_sequence == schedule.sequence {
                if last.sampled_tick != state.sampled_tick
                    || last.frame.origin != current.origin
                    || last.frame.forward != current.forward
                    || last.frame.sight != current.sight
                {
                    return Err("Budgeted current sight differs from its captured frame".into());
                }
            } else if !current.sight.is_empty() || state.memories.iter().any(|m| m.visible) {
                return Err("Unsampled perception frame claims current visibility".into());
            }
        } else if sensor.admitted_sequence < schedule.sequence
            && (state.frame.as_ref().is_some_and(|f| !f.sight.is_empty())
                || state.memories.iter().any(|m| m.visible))
        {
            // A newly transferred scene has no sight history. Reconciliation
            // preserves generic memory but must not invent a budgeted sample.
            return Err("Perception visibility has no owned sight history".into());
        }
    }
    Ok(())
}
