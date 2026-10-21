//! Opt-in, fixed-boundary enter/exit observations over exact collider-free
//! spatial volumes. Saved membership is authority; geometry indexes are not.
use super::*;
use crate::deferred_commands::EntityLifetime;
use crate::messages::Message;
use crate::spatial::{SpatialDimensions, SpatialFilter};
use crate::spatial_volumes::{SPATIAL_VOLUME, SpatialVolume, SpatialVolumeIndex};

pub const SPATIAL_OVERLAPS: &str = "engine.spatial_overlaps@1";
pub const MAX_SPATIAL_OVERLAP_WATCHES: usize = 64;
pub const MAX_SPATIAL_OVERLAP_MEMBERS: usize = 512;
pub const MAX_SPATIAL_OVERLAP_TOTAL_MEMBERS: usize = 4096;
pub const MAX_SPATIAL_OVERLAP_EVENTS: usize = messages::MAX_MESSAGES;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpatialOverlapId {
    scene_id: uuid::Uuid,
    serial: u64,
}
impl SpatialOverlapId {
    pub fn serial(self) -> u64 {
        self.serial
    }
    pub fn scene_id(self) -> uuid::Uuid {
        self.scene_id
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpatialOverlapKind {
    Enter,
    Exit,
}

/// Owner and target are historical identities, not live-reference bindings.
/// A pending enter can be delivered after its target expires; its terminal exit
/// retains the same incarnation. Consumers must check lifetimes before acting.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpatialOverlapEvent {
    pub watch: SpatialOverlapId,
    pub owner: EntityLifetime,
    pub target: EntityLifetime,
    pub kind: SpatialOverlapKind,
    /// Successful overlap samples, not simulation ticks or elapsed time.
    pub sample_sequence: u64,
}
impl Message for SpatialOverlapEvent {
    const NAME: &'static str = "engine.spatial_overlap_events@1";
    fn validate(&self) -> Result<(), String> {
        if self.watch.serial == 0
            || self.watch.serial > MAX_TICK
            || self.sample_sequence == 0
            || self.sample_sequence > MAX_TICK
            || self.owner.entity_id == self.target.entity_id
        {
            return Err("Invalid spatial overlap event identity or sample sequence".into());
        }
        validate_lifetime(&self.owner)?;
        validate_lifetime(&self.target)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Watch {
    owner: EntityLifetime,
    dimensions: SpatialDimensions,
    filter: SpatialFilter,
    member_limit: usize,
    pending_cancel: bool,
    members: Vec<EntityLifetime>,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SpatialOverlaps {
    serial: u64,
    sample_sequence: u64,
    watches: BTreeMap<u64, Watch>,
}

/// The application chooses the serial sample position explicitly, normally
/// after movement/physics and before consumers. Only ordinary gameplay
/// descriptors are accepted: pause and isolated previews never sample overlaps.
pub struct SpatialOverlapPlugin {
    descriptor: SystemDescriptor,
}
impl SpatialOverlapPlugin {
    pub fn new(descriptor: SystemDescriptor) -> Self {
        Self { descriptor }
    }
}
impl Plugin for SpatialOverlapPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        if !builder.registry.components.contains_key(SPATIAL_VOLUME) {
            return Err("Install SpatialVolumePlugin before SpatialOverlapPlugin".into());
        }
        if self.descriptor.processing.is_some()
            || self.descriptor.owner.is_some()
            || self.descriptor.input_context.is_some()
        {
            return Err("Spatial overlaps require an ordinary unowned gameplay system".into());
        }
        builder.register_resource(SPATIAL_OVERLAPS, SpatialOverlaps::default(), validate_shape)?;
        builder.register_message::<SpatialOverlapEvent>()?;
        builder
            .registry
            .resources
            .get_mut(SPATIAL_OVERLAPS)
            .unwrap()
            .descriptor["spatial_overlap_contract"] = json!({
            "version":1,"sampling":"explicit_order_gameplay",
            "delivery":"next_step_boundary","cancellation":"final_exits_next_sample",
            "max_watches":MAX_SPATIAL_OVERLAP_WATCHES,
            "max_members":MAX_SPATIAL_OVERLAP_MEMBERS,
            "max_total_members":MAX_SPATIAL_OVERLAP_TOTAL_MEMBERS,
            "max_events":MAX_SPATIAL_OVERLAP_EVENTS,
        });
        builder.add_system(
            self.descriptor
                .clone()
                .reads(SPATIAL_VOLUME)
                .reads(engine_model::TRANSFORM)
                .reads(activation::ACTIVATION)
                .writes(SPATIAL_OVERLAPS)
                .writes(SpatialOverlapEvent::NAME),
            sample_system,
        )?;
        Ok(())
    }
}

fn validate_lifetime(owner: &EntityLifetime) -> Result<(), String> {
    if owner.generation > MAX_TICK
        || !uuid::Uuid::parse_str(&owner.entity_id)
            .is_ok_and(|id| id.to_string() == owner.entity_id)
    {
        return Err("Invalid spatial overlap entity lifetime".into());
    }
    Ok(())
}
fn validate_shape(state: &SpatialOverlaps) -> Result<(), String> {
    if state.serial > MAX_TICK
        || state.sample_sequence > MAX_TICK
        || state.watches.len() > MAX_SPATIAL_OVERLAP_WATCHES
    {
        return Err("Spatial overlap state exceeds bounds".into());
    }
    let mut total = 0usize;
    for (id, watch) in &state.watches {
        if *id == 0
            || *id > state.serial
            || !(1..=MAX_SPATIAL_OVERLAP_MEMBERS).contains(&watch.member_limit)
            || watch.members.len() > watch.member_limit
            || (state.sample_sequence == 0 && !watch.members.is_empty())
        {
            return Err("Invalid spatial overlap watch bounds".into());
        }
        validate_lifetime(&watch.owner)?;
        let mut previous: Option<&str> = None;
        for member in &watch.members {
            validate_lifetime(member)?;
            if member.entity_id == watch.owner.entity_id
                || previous.is_some_and(|id| id >= member.entity_id.as_str())
            {
                return Err(
                    "Spatial overlap members must be sorted, unique and exclude owner".into(),
                );
            }
            previous = Some(&member.entity_id);
        }
        total += watch.members.len();
    }
    if total > MAX_SPATIAL_OVERLAP_TOTAL_MEMBERS {
        return Err("Spatial overlap total membership capacity exceeded".into());
    }
    Ok(())
}

/// Also runs for authoring/preview world validation: historical baselines must
/// remain bounded and cannot claim entity generations or samples from the future.
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if !world.registry.resources.contains_key(SPATIAL_OVERLAPS) {
        return Ok(());
    }
    let state = world
        .resource::<SpatialOverlaps>()
        .ok_or("Missing spatial overlaps")?;
    validate_shape(state)?;
    let generation = world
        .resource::<entity_lifecycle::EntityLifecycle>()
        .unwrap()
        .serial;
    for watch in state.watches.values() {
        if watch.owner.generation > generation
            || watch
                .members
                .iter()
                .any(|member| member.generation > generation)
        {
            return Err("Spatial overlap membership exceeds entity lifetime history".into());
        }
    }
    messages::validate_retained_payloads::<SpatialOverlapEvent>(world, |event| {
        event.validate()?;
        if event.owner.generation > generation
            || event.target.generation > generation
            || event.watch.serial > state.serial
            || event.sample_sequence > state.sample_sequence
            || event.watch.scene_id.to_string() != world.scene_id()
        {
            return Err("Spatial overlap event exceeds saved producer history".into());
        }
        Ok(())
    })
}

impl EngineWorld {
    /// Start with empty sampled membership. Subscribe to SpatialOverlapEvent
    /// before the first nonempty sample; publication without readers is an error.
    pub fn watch_spatial_overlaps(
        &mut self,
        owner: &EntityLifetime,
        dimensions: SpatialDimensions,
        filter: SpatialFilter,
        member_limit: usize,
    ) -> Result<SpatialOverlapId, String> {
        if self.entity_lifetime(&owner.entity_id).as_ref() != Some(owner)
            || self.get::<SpatialVolume>(&owner.entity_id).is_none()
        {
            return Err("Spatial overlap watch requires a live volume owner".into());
        }
        if !(1..=MAX_SPATIAL_OVERLAP_MEMBERS).contains(&member_limit) {
            return Err("Spatial overlap member bound must be between 1 and 512".into());
        }
        let scene_id =
            uuid::Uuid::parse_str(self.scene_id()).map_err(|_| "Invalid scene identity")?;
        let state = self
            .resource_mut::<SpatialOverlaps>()
            .ok_or("SpatialOverlapPlugin is not installed")?;
        if state.watches.len() >= MAX_SPATIAL_OVERLAP_WATCHES {
            return Err("Spatial overlap watch capacity reached".into());
        }
        let serial = state
            .serial
            .checked_add(1)
            .filter(|id| *id <= MAX_TICK)
            .ok_or("Spatial overlap watch serial exhausted")?;
        let id = SpatialOverlapId { scene_id, serial };
        state.watches.insert(
            serial,
            Watch {
                owner: owner.clone(),
                dimensions,
                filter,
                member_limit,
                pending_cancel: false,
                members: vec![],
            },
        );
        state.serial = serial;
        Ok(id)
    }

    /// Filter edits take effect at the next successful scheduled sample.
    pub fn update_spatial_overlap_filter(
        &mut self,
        id: SpatialOverlapId,
        filter: SpatialFilter,
    ) -> Result<(), String> {
        if id.scene_id.to_string() != self.scene_id() {
            return Err("Spatial overlap watch belongs to another scene".into());
        }
        let watch = self
            .resource_mut::<SpatialOverlaps>()
            .and_then(|state| state.watches.get_mut(&id.serial))
            .ok_or("Unknown spatial overlap watch")?;
        if watch.pending_cancel {
            return Err("Spatial overlap watch cancellation is pending".into());
        }
        watch.filter = filter;
        Ok(())
    }

    /// Idempotently request final exits and removal at the next sample. Keep a
    /// subscriber alive until these terminal events have been delivered.
    pub fn cancel_spatial_overlap(&mut self, id: SpatialOverlapId) -> bool {
        if id.scene_id.to_string() != self.scene_id() {
            return false;
        }
        let Some(watch) = self
            .resource_mut::<SpatialOverlaps>()
            .and_then(|state| state.watches.get_mut(&id.serial))
        else {
            return false;
        };
        watch.pending_cancel = true;
        true
    }

    /// Last completed sampled membership, including historical expired targets
    /// until the next sample. The immutable slice never grants live references.
    pub fn spatial_overlap_members(
        &self,
        id: SpatialOverlapId,
    ) -> Result<&[EntityLifetime], String> {
        if id.scene_id.to_string() != self.scene_id() {
            return Err("Spatial overlap watch belongs to another scene".into());
        }
        self.resource::<SpatialOverlaps>()
            .and_then(|state| state.watches.get(&id.serial))
            .map(|watch| watch.members.as_slice())
            .ok_or_else(|| "Unknown spatial overlap watch".into())
    }
}

fn sample_system(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    validate_world(world)?;
    if world
        .resource::<SpatialOverlaps>()
        .unwrap()
        .watches
        .is_empty()
    {
        return Ok(());
    }
    let mut next = world.resource::<SpatialOverlaps>().unwrap().clone();
    let sample_sequence = next
        .sample_sequence
        .checked_add(1)
        .filter(|n| *n <= MAX_TICK)
        .ok_or("Spatial overlap sample sequence exhausted")?;
    let scene_id = uuid::Uuid::parse_str(world.scene_id()).map_err(|_| "Invalid scene identity")?;
    let mut events = Vec::new();
    let mut removed = Vec::new();
    // Sample once per used dimension. Index lifetime prevents any world writes
    // until every watcher has a complete candidate and all geometry is valid.
    let mut xy = None;
    let mut xyz = None;
    for (id, watch) in &mut next.watches {
        let terminal = watch.pending_cancel
            || world.entity_lifetime(&watch.owner.entity_id).as_ref() != Some(&watch.owner);
        let members = if terminal
            || !world.is_entity_active(&watch.owner.entity_id)
            || world.get::<SpatialVolume>(&watch.owner.entity_id).is_none()
        {
            vec![]
        } else {
            let index = match watch.dimensions {
                SpatialDimensions::Xy => &mut xy,
                SpatialDimensions::Xyz => &mut xyz,
            };
            if index.is_none() {
                *index = Some(SpatialVolumeIndex::sample(world, watch.dimensions)?);
            }
            index
                .as_ref()
                .unwrap()
                .overlap_entity(&watch.owner, watch.filter, watch.member_limit)?
                .into_iter()
                .map(|hit| hit.owner)
                .collect::<Vec<_>>()
        };
        // Lifetimes, not UUIDs alone, define membership. Sorted UUID vectors
        // still permit an old-incarnation exit followed by its replacement enter.
        for (kind, source, other) in [
            (SpatialOverlapKind::Exit, &watch.members, &members),
            (SpatialOverlapKind::Enter, &members, &watch.members),
        ] {
            for target in source {
                let present = other
                    .binary_search_by(|candidate| candidate.entity_id.cmp(&target.entity_id))
                    .is_ok_and(|index| other[index] == *target);
                if !present {
                    if events.len() == MAX_SPATIAL_OVERLAP_EVENTS {
                        return Err("Spatial overlap sample event capacity exceeded".into());
                    }
                    events.push(SpatialOverlapEvent {
                        watch: SpatialOverlapId {
                            scene_id,
                            serial: *id,
                        },
                        owner: watch.owner.clone(),
                        target: target.clone(),
                        kind,
                        sample_sequence,
                    });
                }
            }
        }
        watch.members = members;
        if terminal {
            removed.push(*id);
        }
    }
    for id in removed {
        next.watches.remove(&id);
    }
    next.sample_sequence = sample_sequence;
    validate_shape(&next)?;
    drop(xy);
    drop(xyz);
    // Publication validates the complete channel before committing. Everything
    // after it is an infallible assignment of the already validated baseline.
    world.publish_message_batch(&events)?;
    *world.resource_mut::<SpatialOverlaps>().unwrap() = next;
    Ok(())
}
