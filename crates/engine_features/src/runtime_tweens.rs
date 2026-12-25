//! Bounded runtime property interpolation through the registered sequence targets.
use crate::{
    Sequence, SequenceEasing, SequenceTarget, SequenceValue,
    sequence_targets::SequenceTargetRegistry,
};
use engine_core::{
    EngineBuilder, EngineWorld, Plugin, SystemDescriptor, TickContext,
    deferred_commands::EntityLifetime,
    processing::ProcessMode,
    scopes::{ScopeCancellation, ScopeId, ScopeStatus},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

pub const RUNTIME_TWEENS: &str = "engine.runtime_tweens@1";
pub const MAX_RUNTIME_TWEENS: usize = 256;
pub const MAX_RUNTIME_TWEEN_BYTES: usize = 512 * 1024;
const MAX_SERIAL: u64 = 9_007_199_254_740_991;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TweenId {
    scene_id: String,
    serial: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TweenConflict {
    #[default]
    Reject,
    Replace,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", deny_unknown_fields)]
pub enum TweenClock {
    #[default]
    Gameplay,
    Domain {
        name: String,
    },
}

/// Start is captured from the current typed target; end is immutable request data.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TweenRequest {
    pub target: SequenceTarget,
    pub end: SequenceValue,
    pub duration_ticks: u32,
    #[serde(default)]
    pub easing: SequenceEasing,
    #[serde(default)]
    pub conflict: TweenConflict,
    #[serde(default)]
    pub clock: TweenClock,
    #[serde(default)]
    pub scope: Option<ScopeId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TweenObservation {
    pub id: TweenId,
    pub target: SequenceTarget,
    pub owner: EntityLifetime,
    pub start: SequenceValue,
    pub end: SequenceValue,
    pub duration_ticks: u32,
    pub easing: SequenceEasing,
    pub clock: TweenClock,
    pub scope: Option<ScopeId>,
    pub elapsed_subticks: u64,
    pub captured_clock: u64,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Tweens {
    serial: u64,
    entries: BTreeMap<u64, TweenObservation>,
}

#[derive(Clone, Default)]
struct TweenDomains(Vec<String>);
struct TweenContract;

/// Install after TweenPlugin (or FeaturesPlugin) and TimePlugin for named clocks.
/// Each configured domain processes even when player gameplay is paused.
pub struct TweenDomainsPlugin {
    pub domains: Vec<String>,
}
impl Plugin for TweenDomainsPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        if !builder.catalog()["systems"]
            .as_array()
            .is_some_and(|systems| systems.iter().any(|s| s["name"] == "features.tweens"))
        {
            return Err("Install TweenPlugin or FeaturesPlugin before TweenDomainsPlugin".into());
        }
        if self.domains.is_empty()
            || self.domains.len() > 16
            || self.domains.iter().collect::<BTreeSet<_>>().len() != self.domains.len()
        {
            return Err("Tween domains require 1..16 unique registered time domain names".into());
        }
        builder.register_extension(
            "engine.tween_domains@1",
            json!({"domains":self.domains}),
            TweenDomains(self.domains.clone()),
        )?;
        let registry = builder
            .extension::<SequenceTargetRegistry>()
            .ok_or("Missing tween target registry")?
            .clone();
        let can_parallel = registry.all_builtin_ownership();
        let target_components: BTreeSet<String> = registry
            .descriptors()
            .into_iter()
            .map(|target| target.component)
            .collect();
        for (index, name) in self.domains.iter().enumerate() {
            let sys_name = format!("features.tweens.domain.{name}");
            let mut descriptor = SystemDescriptor::new(&sys_name)
                .in_domain(name, ProcessMode::Always)
                .reads(engine_core::system_access::ENTITIES)
                .reads("engine.body@1")
                .reads(engine_core::time::TIME_DOMAINS)
                .writes(RUNTIME_TWEENS);
            if builder.model_registry().contains(crate::SEQUENCE) {
                descriptor = descriptor.before("features.sequence");
            }
            if can_parallel {
                builder.add_parallel_write_system_when(
                    descriptor,
                    tweens_active,
                    DOMAIN_UPDATES_PARALLEL[index],
                )?;
                register_tween_optional_access(builder, &sys_name, &target_components)?;
            } else {
                for component in &target_components {
                    descriptor = descriptor.writes(component);
                }
                builder.add_system(descriptor, DOMAIN_UPDATES[index])?;
            }
        }
        Ok(())
    }
}

pub(crate) fn is_registered(builder: &EngineBuilder) -> bool {
    builder.extension::<TweenContract>().is_some()
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_resource(RUNTIME_TWEENS, Tweens::default(), validate)?;
    builder.register_extension("engine.runtime_tween_contract@1", json!({
        "resource":RUNTIME_TWEENS,"capacity":MAX_RUNTIME_TWEENS,"maximum_bytes":MAX_RUNTIME_TWEEN_BYTES,
        "api":["start_tween","cancel_tween","tween_observation"],
        "targets":"engine.sequence_targets@1","duration_ticks":"1..216000",
        "conflict":"reject or replace; sequence owners always reject",
        "clock":"gameplay by default; TweenDomainsPlugin opts into named clocks",
        "completion":"exact end value, immediate release; cancelled values hold",
        "scope":"optional ownership scope; synchronous cancellation; target incarnation pinned"
    }), TweenContract)?;
    builder.register_scope_adapter(cancel_scoped, scope_references);
    Ok(())
}

fn tweens_active(world: &EngineWorld, _: &TickContext) -> bool {
    world
        .resource::<Tweens>()
        .is_some_and(|state| !state.entries.is_empty())
}

fn register_tween_optional_access(
    builder: &mut EngineBuilder,
    system_name: &str,
    target_components: &BTreeSet<String>,
) -> Result<(), String> {
    for component in target_components {
        builder.add_optional_system_write(system_name, component)?;
    }
    for optional_read in [
        crate::SEQUENCE,
        crate::RIG,
        crate::JOINT,
        crate::TRANSFORM_CONSTRAINT,
        crate::PATH_TRANSFORM,
        crate::ANIMATION,
        crate::UI_LAYOUT,
    ]
    .into_iter()
    .chain(
        SequenceTargetRegistry::extra_physical_components()
            .iter()
            .copied(),
    ) {
        builder.add_optional_system_read(system_name, optional_read)?;
    }
    Ok(())
}

pub(crate) fn install(builder: &mut EngineBuilder) -> Result<(), String> {
    let registry = builder
        .extension::<SequenceTargetRegistry>()
        .ok_or("Missing tween target registry")?
        .clone();
    let target_components: BTreeSet<String> = registry
        .descriptors()
        .into_iter()
        .map(|target| target.component)
        .collect();
    let mut descriptor = SystemDescriptor::new("features.tweens")
        .reads(engine_core::system_access::ENTITIES)
        .reads("engine.body@1")
        .writes(RUNTIME_TWEENS);
    // The full bundle registers sequence types before installing these systems.
    // Keep its existing edge; a focused factory has no sequence callback to name.
    if builder.model_registry().contains(crate::SEQUENCE) {
        descriptor = descriptor.before("features.sequence");
    }
    if registry.all_builtin_ownership() {
        builder.add_parallel_write_system_when(
            descriptor,
            tweens_active,
            update_gameplay_parallel,
        )?;
        register_tween_optional_access(builder, "features.tweens", &target_components)?;
    } else {
        for component in &target_components {
            descriptor = descriptor.writes(component);
        }
        builder.add_system(descriptor, update_gameplay)?;
    }
    Ok(())
}

fn targets(world: &EngineWorld) -> Result<SequenceTargetRegistry, String> {
    world
        .extension::<SequenceTargetRegistry>()
        .cloned()
        .ok_or("Missing tween target registry".into())
}
fn validate(state: &Tweens) -> Result<(), String> {
    if state.serial > MAX_SERIAL
        || state.entries.len() > MAX_RUNTIME_TWEENS
        || crate::json_byte_len(state)? > MAX_RUNTIME_TWEEN_BYTES
    {
        return Err("Tween capacity or serial exceeded".into());
    }
    for (serial, entry) in &state.entries {
        entry.target.validate()?;
        entry.start.validate()?;
        entry.end.validate()?;
        entry.easing.validate()?;
        if *serial == 0
            || *serial > state.serial
            || *serial != entry.id.serial
            || entry.duration_ticks == 0
            || entry.duration_ticks > crate::MAX_SEQUENCE_DURATION
            || entry.elapsed_subticks >= u64::from(entry.duration_ticks) * 1024
            || entry.captured_clock > MAX_SERIAL
            || entry.start.value_type() != entry.end.value_type()
            || entry.owner.entity_id != entry.target.entity_id
            || entry.owner.generation > MAX_SERIAL
        {
            return Err("Malformed retained runtime tween".into());
        }
    }
    Ok(())
}
fn domain_clock(world: &EngineWorld, clock: &TweenClock) -> Result<u64, String> {
    match clock {
        TweenClock::Gameplay => Ok(0),
        TweenClock::Domain { name } => {
            if !world
                .extension::<TweenDomains>()
                .is_some_and(|d| d.0.contains(name))
            {
                return Err("Tween domain must be installed through TweenDomainsPlugin".into());
            }
            Ok(world
                .domain_clock(name)
                .ok_or("Unknown tween time domain")?
                .elapsed_subticks)
        }
    }
}
fn assert_unowned(
    world: &EngineWorld,
    registry: &SequenceTargetRegistry,
    target: &SequenceTarget,
) -> Result<(), String> {
    for (_, sequence) in world.iter::<Sequence>() {
        for track in &sequence.tracks {
            if registry.conflicts(target, &track.target)? {
                return Err("Sequence already owns this tween target".into());
            }
        }
    }
    Ok(())
}

/// Admission validates every candidate before replacing existing tween ownership.
/// Does not write a property or execute a clock sample.
pub fn start_tween(world: &mut EngineWorld, request: TweenRequest) -> Result<TweenId, String> {
    if request.duration_ticks == 0 || request.duration_ticks > crate::MAX_SEQUENCE_DURATION {
        return Err("Tween duration must be 1..216000 ticks".into());
    }
    request.easing.validate()?;
    let registry = targets(world)?;
    let mut fallback_scene = None;
    registry.validate_world_target(
        world,
        &request.target,
        Some(&request.end),
        &mut fallback_scene,
    )?;
    assert_unowned(world, &registry, &request.target)?;
    let start = registry.read(world, &request.target)?;
    let owner = world
        .entity_lifetime(&request.target.entity_id)
        .ok_or("Missing tween target")?;
    if let Some(scope) = &request.scope {
        let scope = world
            .scope_observation(scope)?
            .ok_or("Missing tween scope")?;
        if scope.status != ScopeStatus::Active
            || world.entity_lifetime(&scope.owner.entity_id).as_ref() != Some(&scope.owner)
        {
            return Err("Tween scope is cancelled or expired".into());
        }
    }
    let captured_clock = domain_clock(world, &request.clock)?;
    let state = world
        .resource::<Tweens>()
        .ok_or("TweenPlugin or FeaturesPlugin required for runtime tweens")?;
    let mut conflicts = Vec::new();
    for (serial, entry) in &state.entries {
        if registry.conflicts(&request.target, &entry.target)? {
            conflicts.push(*serial);
        }
    }
    if !conflicts.is_empty() && request.conflict == TweenConflict::Reject {
        return Err("Runtime tween already owns this target".into());
    }
    if state.entries.len() - conflicts.len() >= MAX_RUNTIME_TWEENS || state.serial == MAX_SERIAL {
        return Err("Runtime tween capacity or serial exhausted".into());
    }
    let id = TweenId {
        scene_id: world.scene_id().into(),
        serial: state.serial + 1,
    };
    let entry = TweenObservation {
        id: id.clone(),
        target: request.target,
        owner,
        start,
        end: request.end,
        duration_ticks: request.duration_ticks,
        easing: request.easing,
        clock: request.clock,
        scope: request.scope,
        elapsed_subticks: 0,
        captured_clock,
    };
    let mut candidate = world.resource::<Tweens>().unwrap().clone();
    for serial in conflicts {
        candidate.entries.remove(&serial);
    }
    candidate.serial = id.serial;
    candidate.entries.insert(id.serial, entry);
    validate(&candidate)?;
    *world.resource_mut::<Tweens>().unwrap() = candidate;
    Ok(id)
}

pub fn tween_observation<'a>(world: &'a EngineWorld, id: &TweenId) -> Option<&'a TweenObservation> {
    if id.scene_id != world.scene_id() {
        return None;
    }
    world
        .resource::<Tweens>()?
        .entries
        .get(&id.serial)
        .filter(|e| e.id == *id)
}
/// Cancellation holds the last value and immediately releases target ownership.
pub fn cancel_tween(world: &mut EngineWorld, id: &TweenId) -> Result<bool, String> {
    if id.scene_id != world.scene_id() {
        return Err("Tween belongs to another scene".into());
    }
    Ok(world
        .resource_mut::<Tweens>()
        .ok_or("Missing runtime tweens")?
        .entries
        .remove(&id.serial)
        .is_some())
}
fn cancel_scoped(world: &mut EngineWorld, ids: &BTreeSet<ScopeId>, _: &ScopeCancellation) {
    if let Some(state) = world.resource_mut::<Tweens>() {
        state
            .entries
            .retain(|_, e| e.scope.as_ref().is_none_or(|s| !ids.contains(s)));
    }
}
fn scope_references(world: &EngineWorld, ids: &BTreeSet<ScopeId>) -> bool {
    world.resource::<Tweens>().is_some_and(|state| {
        state
            .entries
            .values()
            .any(|e| e.scope.as_ref().is_some_and(|s| ids.contains(s)))
    })
}
fn update_gameplay(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    update(world, None)
}
fn update_gameplay_parallel(
    world: &engine_core::ReadWorld<'_>,
    _: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    update_parallel(world, None, out)
}
const DOMAIN_UPDATES: [engine_core::SystemFn; 16] = [
    update_domain::<0>,
    update_domain::<1>,
    update_domain::<2>,
    update_domain::<3>,
    update_domain::<4>,
    update_domain::<5>,
    update_domain::<6>,
    update_domain::<7>,
    update_domain::<8>,
    update_domain::<9>,
    update_domain::<10>,
    update_domain::<11>,
    update_domain::<12>,
    update_domain::<13>,
    update_domain::<14>,
    update_domain::<15>,
];
const DOMAIN_UPDATES_PARALLEL: [engine_core::ParallelWriteSystemFn; 16] = [
    update_domain_parallel::<0>,
    update_domain_parallel::<1>,
    update_domain_parallel::<2>,
    update_domain_parallel::<3>,
    update_domain_parallel::<4>,
    update_domain_parallel::<5>,
    update_domain_parallel::<6>,
    update_domain_parallel::<7>,
    update_domain_parallel::<8>,
    update_domain_parallel::<9>,
    update_domain_parallel::<10>,
    update_domain_parallel::<11>,
    update_domain_parallel::<12>,
    update_domain_parallel::<13>,
    update_domain_parallel::<14>,
    update_domain_parallel::<15>,
];
fn update_domain<const INDEX: usize>(
    world: &mut EngineWorld,
    _: &TickContext,
) -> Result<(), String> {
    let domain = world
        .extension::<TweenDomains>()
        .and_then(|d| d.0.get(INDEX))
        .cloned()
        .ok_or("Missing configured tween domain")?;
    update(world, Some(&domain))
}
fn update_domain_parallel<const INDEX: usize>(
    world: &engine_core::ReadWorld<'_>,
    _: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    let domain = world
        .extension::<TweenDomains>()
        .and_then(|d| d.0.get(INDEX))
        .cloned()
        .ok_or("Missing configured tween domain")?;
    update_parallel(world, Some(&domain), out)
}
fn domain_clock_read(
    world: &engine_core::ReadWorld<'_>,
    clock: &TweenClock,
) -> Result<u64, String> {
    match clock {
        TweenClock::Gameplay => Ok(0),
        TweenClock::Domain { name } => {
            if !world
                .extension::<TweenDomains>()
                .is_some_and(|d| d.0.contains(name))
            {
                return Err("Tween domain must be installed through TweenDomainsPlugin".into());
            }
            Ok(world
                .domain_clock(name)?
                .ok_or("Unknown tween time domain")?
                .elapsed_subticks)
        }
    }
}
fn assert_unowned_read(
    world: &engine_core::ReadWorld<'_>,
    registry: &SequenceTargetRegistry,
    target: &SequenceTarget,
) -> Result<(), String> {
    if !world.is_component_registered(crate::SEQUENCE) {
        return Ok(());
    }
    for (_, sequence) in world.iter::<Sequence>()? {
        for track in &sequence.tracks {
            if registry.conflicts(target, &track.target)? {
                return Err("Sequence already owns this tween target".into());
            }
        }
    }
    Ok(())
}
fn update_parallel(
    world: &engine_core::ReadWorld<'_>,
    domain: Option<&str>,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    let registry = world
        .extension::<SequenceTargetRegistry>()
        .cloned()
        .ok_or("Missing tween target registry")?;
    let state = world
        .resource::<Tweens>()?
        .ok_or("Missing runtime tweens")?;
    if state.entries.is_empty() {
        return Ok(());
    }
    let mut next_state = state.clone();
    let mut state_dirty = false;
    let mut staged = crate::sequence_targets::StagedTargetWrites::default();
    let entries = state.entries.values().cloned().collect::<Vec<_>>();
    for mut entry in entries {
        if world.entity_lifetime(&entry.owner.entity_id)?.as_ref() != Some(&entry.owner) {
            next_state.entries.remove(&entry.id.serial);
            state_dirty = true;
            continue;
        }
        if !match (&entry.clock, domain) {
            (TweenClock::Gameplay, None) => true,
            (TweenClock::Domain { name }, Some(selected)) => name == selected,
            _ => false,
        } {
            continue;
        }
        let elapsed = match &entry.clock {
            TweenClock::Gameplay => entry.elapsed_subticks + 1024,
            TweenClock::Domain { .. } => domain_clock_read(world, &entry.clock)?
                .checked_sub(entry.captured_clock)
                .ok_or("Tween domain clock moved backwards")?,
        };
        if elapsed == entry.elapsed_subticks {
            continue;
        }
        assert_unowned_read(world, &registry, &entry.target)?;
        let duration = u64::from(entry.duration_ticks) * 1024;
        let value = if elapsed >= duration {
            entry.end.clone()
        } else {
            entry.start.interpolate_eased(
                &entry.end,
                entry.easing.sample(elapsed as f32 / duration as f32),
            )?
        };
        let value = registry.clamp_eased(&entry.target, value)?;
        registry.validate_world_target_read(world, &staged, &entry.target, Some(&value))?;
        registry.write_staged(world, &mut staged, &entry.target, &value)?;
        if elapsed >= duration {
            next_state.entries.remove(&entry.id.serial);
        } else {
            entry.elapsed_subticks = elapsed;
            next_state.entries.insert(entry.id.serial, entry);
        }
        state_dirty = true;
    }
    staged.commit(out)?;
    if state_dirty {
        out.set_resource(next_state)?;
    }
    Ok(())
}
fn update(world: &mut EngineWorld, domain: Option<&str>) -> Result<(), String> {
    if world.extension::<SequenceTargetRegistry>().is_none() {
        return Err("Missing tween target registry".into());
    }
    let state = world.resource::<Tweens>().ok_or("Missing runtime tweens")?;
    if state.entries.is_empty() {
        return Ok(());
    }
    let entries = state.entries.values().cloned().collect::<Vec<_>>();
    let registry = targets(world)?;
    for mut entry in entries {
        if world.entity_lifetime(&entry.owner.entity_id).as_ref() != Some(&entry.owner) {
            world
                .resource_mut::<Tweens>()
                .unwrap()
                .entries
                .remove(&entry.id.serial);
            continue;
        }
        if !match (&entry.clock, domain) {
            (TweenClock::Gameplay, None) => true,
            (TweenClock::Domain { name }, Some(selected)) => name == selected,
            _ => false,
        } {
            continue;
        }
        let elapsed = match &entry.clock {
            TweenClock::Gameplay => entry.elapsed_subticks + 1024,
            TweenClock::Domain { .. } => domain_clock(world, &entry.clock)?
                .checked_sub(entry.captured_clock)
                .ok_or("Tween domain clock moved backwards")?,
        };
        if elapsed == entry.elapsed_subticks {
            continue;
        }
        assert_unowned(world, &registry, &entry.target)?;
        let duration = u64::from(entry.duration_ticks) * 1024;
        let value = if elapsed >= duration {
            entry.end.clone()
        } else {
            entry.start.interpolate_eased(
                &entry.end,
                entry.easing.sample(elapsed as f32 / duration as f32),
            )?
        };
        let value = registry.clamp_eased(&entry.target, value)?;
        // Recheck authority after runtime component/structural edits without
        // materializing the full scene unless a custom ownership adapter needs it.
        let mut fallback_scene = None;
        registry.validate_world_target(world, &entry.target, Some(&value), &mut fallback_scene)?;
        registry.write(world, &entry.target, &value)?;
        let state = world.resource_mut::<Tweens>().unwrap();
        if elapsed >= duration {
            state.entries.remove(&entry.id.serial);
        } else {
            entry.elapsed_subticks = elapsed;
            state.entries.insert(entry.id.serial, entry);
        }
    }
    Ok(())
}

/// Recheck ownership without reading property values or advancing tween clocks.
/// Used when a newly installed ordinary transform owner is reconciled/sampled.
pub(crate) fn validate_target_authority(world: &EngineWorld) -> Result<(), String> {
    let Some(state) = world.resource::<Tweens>() else {
        return Ok(());
    };
    if state.entries.is_empty() {
        return Ok(());
    }
    let registry = targets(world)?;
    let mut fallback_scene = None;
    for entry in state.entries.values() {
        if world.entity_lifetime(&entry.owner.entity_id).as_ref() == Some(&entry.owner) {
            registry.validate_world_target(world, &entry.target, None, &mut fallback_scene)?;
        }
    }
    Ok(())
}

/// Access-checked `ReadWorld` equivalent of [`validate_target_authority`].
pub(crate) fn validate_target_authority_read(
    world: &engine_core::ReadWorld<'_>,
) -> Result<(), String> {
    if !world.is_resource_registered::<Tweens>() {
        return Ok(());
    }
    let Some(state) = world.resource::<Tweens>()? else {
        return Ok(());
    };
    if state.entries.is_empty() {
        return Ok(());
    }
    let registry = world
        .extension::<SequenceTargetRegistry>()
        .cloned()
        .ok_or("Missing tween target registry")?;
    let staged = crate::sequence_targets::StagedTargetWrites::default();
    for entry in state.entries.values() {
        if world.entity_lifetime(&entry.owner.entity_id)?.as_ref() == Some(&entry.owner) {
            registry.validate_world_target_read(world, &staged, &entry.target, None)?;
        }
    }
    Ok(())
}

pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    let state = world.resource::<Tweens>().ok_or("Missing runtime tweens")?;
    validate(state)?;
    let registry = world
        .extension::<SequenceTargetRegistry>()
        .ok_or("Missing tween target registry")?;
    if state.entries.is_empty() {
        // No target callback consumes a scene. Still run the original ordered
        // component codecs and wire checks, including opaque custom codecs,
        // without allocating an unused scene. Only explicitly certified pure
        // built-in payloads may omit serialization through the core contract.
        return world.check_component_projection();
    }
    // Retain the existing ownership of the registry and lazily materialize a
    // scene only if a custom ownership adapter requires it.
    let registry = registry.clone();
    let entries = state.entries.values().collect::<Vec<_>>();
    let mut fallback_scene = None;
    for (index, entry) in entries.iter().enumerate() {
        world.validate_entity_lifetime_history(&entry.owner)?;
        if entry.id.scene_id != world.scene_id() {
            return Err("Tween scene differs".into());
        }
        let now = domain_clock(world, &entry.clock)?;
        if matches!(entry.clock, TweenClock::Domain { .. })
            && (entry.captured_clock > now || entry.elapsed_subticks != now - entry.captured_clock)
        {
            return Err("Tween retained clock differs".into());
        }
        if let Some(scope) = &entry.scope {
            let scope = world
                .scope_observation(scope)?
                .ok_or("Tween scope missing")?;
            if scope.status != ScopeStatus::Active {
                return Err("Tween scope is cancelled".into());
            }
        }
        // Stale target incarnations are history until the next accepted sample.
        if world.entity_lifetime(&entry.owner.entity_id).as_ref() == Some(&entry.owner) {
            registry.validate_world_target(
                world,
                &entry.target,
                Some(&entry.start),
                &mut fallback_scene,
            )?;
            registry.validate_world_target(
                world,
                &entry.target,
                Some(&entry.end),
                &mut fallback_scene,
            )?;
            assert_unowned(world, &registry, &entry.target)?;
            let expected = entry.start.interpolate_eased(
                &entry.end,
                entry
                    .easing
                    .sample(entry.elapsed_subticks as f32 / (entry.duration_ticks as f32 * 1024.)),
            )?;
            let expected = registry.clamp_eased(&entry.target, expected)?;
            if registry.read(world, &entry.target)? != expected {
                return Err("Tween target differs from its retained sample".into());
            }
        }
        for other in &entries[..index] {
            if registry.conflicts(&entry.target, &other.target)? {
                return Err("Competing retained tween writers".into());
            }
        }
    }
    if fallback_scene.is_none() {
        world.check_component_projection()?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "runtime_tweens_validation_tests.rs"]
mod validation_tests;
