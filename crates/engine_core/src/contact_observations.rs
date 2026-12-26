//! Shared read-only contact measurements. Solver adapters own sampling; this
//! module bounds saved frames and atomically publishes next-boundary notices.
use crate::{
    EngineBuilder, EngineWorld, MAX_TICK,
    deferred_commands::EntityLifetime,
    messages::{self, Message},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const MAX_CONTACT_PAIRS: usize = 64;
pub const MAX_CONTACT_POINTS: usize = 512;
pub const MAX_CONTACT_POINTS_PER_PAIR: usize = 32;
const MAX_VALUE: f32 = 1_000_000_000.;

pub const fn contact_frame_name<const D: u8>() -> &'static str {
    if D == 2 {
        "engine.physics2d.contacts@1"
    } else {
        "engine.physics.contacts@1"
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContactPoint {
    /// Backend ordinals, meaningful only within this sampled pair/frame.
    pub manifold: u32,
    pub contact: u32,
    /// None when solver clustering merged subshape provenance.
    pub first_subshape: Option<u32>,
    pub second_subshape: Option<u32>,
    /// Unskinned geometric witnesses transformed by the completed collider poses.
    pub first_point: [f32; 3],
    pub second_point: [f32; 3],
    /// Solver normal oriented from the canonical first entity toward the second.
    pub normal: [f32; 3],
    /// Projection of second_point - first_point onto normal, in meters.
    pub separation: f32,
    /// Step-accumulated solver normal impulse, including re-applied warm starts.
    /// None when current-step solver work cannot be established (e.g. sleeping).
    pub normal_impulse: Option<f32>,
}

fn finite(value: f32) -> bool {
    value.is_finite() && value.abs() <= MAX_VALUE
}
pub fn contact_separation(first: [f32; 3], second: [f32; 3], normal: [f32; 3]) -> f32 {
    (0..3)
        .map(|i| (f64::from(second[i]) - f64::from(first[i])) * f64::from(normal[i]))
        .sum::<f64>() as f32
}
impl ContactPoint {
    fn validate<const D: u8>(&self) -> Result<(), String> {
        let norm: f64 = self
            .normal
            .iter()
            .map(|v| f64::from(*v) * f64::from(*v))
            .sum();
        if !self
            .first_point
            .iter()
            .chain(&self.second_point)
            .chain(&self.normal)
            .copied()
            .all(finite)
            || (norm - 1.).abs() > 0.001
            || !finite(self.separation)
            || self.separation
                != contact_separation(self.first_point, self.second_point, self.normal)
            || self.normal_impulse.is_some_and(|v| !finite(v) || v < 0.)
            || (D == 2
                && (self.first_point[2] != 0.
                    || self.second_point[2] != 0.
                    || self.normal[2] != 0.))
        {
            return Err("Invalid contact geometry, separation or normal impulse".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContactPair {
    /// Canonical UUID order. Incarnations remain historical after destruction.
    pub first: EntityLifetime,
    pub second: EntityLifetime,
    pub points: Vec<ContactPoint>,
    /// Sum of normal impulse magnitudes, not a vector sum or peak impact force.
    /// None if any retained point has an unavailable measurement.
    pub total_normal_impulse: Option<f32>,
}

fn impulse_sum(points: &[ContactPoint]) -> Option<f32> {
    points
        .iter()
        .try_fold(0., |sum: f64, p| Some(sum + f64::from(p.normal_impulse?)))
        .map(|v| v as f32)
}
fn identities(first: &EntityLifetime, second: &EntityLifetime) -> Result<(), String> {
    if first.entity_id >= second.entity_id {
        return Err("Contact endpoints must have distinct sorted UUIDs".into());
    }
    for owner in [first, second] {
        if owner.generation > MAX_TICK || !engine_model::is_canonical_uuid(&owner.entity_id) {
            return Err("Invalid contact incarnation".into());
        }
    }
    Ok(())
}
impl ContactPair {
    /// Construct a sorted candidate; publication validates the complete frame.
    pub fn new(
        first: EntityLifetime,
        second: EntityLifetime,
        mut points: Vec<ContactPoint>,
    ) -> Self {
        points.sort_by_key(|p| (p.manifold, p.contact));
        Self {
            first,
            second,
            total_normal_impulse: impulse_sum(&points),
            points,
        }
    }
    fn validate<const D: u8>(&self) -> Result<(), String> {
        identities(&self.first, &self.second)?;
        if self.points.is_empty()
            || self.points.len() > MAX_CONTACT_POINTS_PER_PAIR
            || self.total_normal_impulse != impulse_sum(&self.points)
            || self
                .total_normal_impulse
                .is_some_and(|v| !finite(v) || v < 0.)
        {
            return Err("Contact pair exceeds point/impulse bounds".into());
        }
        let mut previous = None;
        for point in &self.points {
            point.validate::<D>()?;
            let key = (point.manifold, point.contact);
            if previous.is_some_and(|p| p >= key) {
                return Err("Contact point ordinals must be unique and sorted".into());
            }
            previous = Some(key);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContactFrame {
    /// Successful gameplay samples, independent of simulation/domain clocks.
    pub sample_sequence: u64,
    pub pairs: Vec<ContactPair>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ContactState<const D: u8> {
    frame: ContactFrame,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContactPhase {
    Begin,
    Persist,
    End,
}

/// Bounded historical summary. Read the current ContactFrame for all points.
/// An End carries the last observed contact, not a new impulse at separation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContactEvent<const D: u8> {
    pub phase: ContactPhase,
    pub sample_sequence: u64,
    pub contact_sequence: u64,
    pub first: EntityLifetime,
    pub second: EntityLifetime,
    pub point_count: usize,
    pub representative: ContactPoint,
    pub total_normal_impulse: Option<f32>,
}
pub type ContactEvent2d = ContactEvent<2>;
pub type ContactEvent3d = ContactEvent<3>;
impl<const D: u8> Message for ContactEvent<D> {
    const NAME: &'static str = if D == 2 {
        "engine.physics2d.contact_events@1"
    } else {
        "engine.physics.contact_events@1"
    };
    fn validate(&self) -> Result<(), String> {
        identities(&self.first, &self.second)?;
        self.representative.validate::<D>()?;
        if ![2, 3].contains(&D)
            || self.sample_sequence == 0
            || self.sample_sequence > MAX_TICK
            || self.contact_sequence == 0
            || self.contact_sequence > self.sample_sequence
            || (self.phase == ContactPhase::End && self.contact_sequence == self.sample_sequence)
            || (self.phase != ContactPhase::End && self.contact_sequence != self.sample_sequence)
            || !(1..=MAX_CONTACT_POINTS_PER_PAIR).contains(&self.point_count)
            || (self.total_normal_impulse.is_some() && self.representative.normal_impulse.is_none())
            || (self.point_count == 1
                && self.total_normal_impulse != self.representative.normal_impulse)
            || self
                .total_normal_impulse
                .is_some_and(|v| !finite(v) || v < self.representative.normal_impulse.unwrap_or(0.))
        {
            return Err("Invalid contact notification".into());
        }
        Ok(())
    }
}

fn validate<const D: u8>(state: &ContactState<D>) -> Result<(), String> {
    let frame = &state.frame;
    if ![2, 3].contains(&D)
        || frame.sample_sequence > MAX_TICK
        || frame.pairs.len() > MAX_CONTACT_PAIRS
        || (frame.sample_sequence == 0 && !frame.pairs.is_empty())
        || frame.pairs.iter().map(|p| p.points.len()).sum::<usize>() > MAX_CONTACT_POINTS
    {
        return Err("Contact frame exceeds bounds".into());
    }
    let mut previous = None;
    for pair in &frame.pairs {
        pair.validate::<D>()?;
        let key = (&pair.first.entity_id, &pair.second.entity_id);
        if previous.is_some_and(|p| p >= key) {
            return Err("Contact pairs must be unique and sorted".into());
        }
        previous = Some(key);
    }
    Ok(())
}
fn validate_world<const D: u8>(world: &EngineWorld) -> Result<(), String> {
    let state = world
        .resource::<ContactState<D>>()
        .ok_or("Missing contact observations")?;
    validate(state)?;
    for pair in &state.frame.pairs {
        world.validate_entity_lifetime_history(&pair.first)?;
        world.validate_entity_lifetime_history(&pair.second)?;
    }
    if notifications::<D>(world) {
        messages::validate_retained_payloads::<ContactEvent<D>>(world, |event| {
            event.validate()?;
            world.validate_entity_lifetime_history(&event.first)?;
            world.validate_entity_lifetime_history(&event.second)?;
            if event.sample_sequence > state.frame.sample_sequence {
                return Err("Contact notice exceeds sampled history".into());
            }
            Ok(())
        })?;
    }
    Ok(())
}
fn notifications<const D: u8>(world: &EngineWorld) -> bool {
    world.registry.resources[contact_frame_name::<D>()].descriptor["contact_contract"]["notifications"]
        == true
}

/// Called by the dimensional physics plugins, after their solver is installed.
#[doc(hidden)]
pub fn register_contact_observations<const D: u8>(
    builder: &mut EngineBuilder,
    notifications: bool,
) -> Result<(), String> {
    if ![2, 3].contains(&D) {
        return Err("Contact dimension must be 2 or 3".into());
    }
    let name = contact_frame_name::<D>();
    builder.register_resource(name, ContactState::<D>::default(), validate::<D>)?;
    builder.registry.resources.get_mut(name).unwrap().descriptor["contact_contract"] = serde_json::json!({
        "version":1,"dimension":D,"notifications":notifications,"sampling":"after_completed_physics_gameplay",
        "max_pairs":MAX_CONTACT_PAIRS,"max_points":MAX_CONTACT_POINTS,"max_points_per_pair":MAX_CONTACT_POINTS_PER_PAIR,
        "normal":"first_to_second_uuid_order","points":"completed_geometric_witnesses_no_skin",
        "impulse":"step_accumulated_normal_including_reapplied_warm_start_or_null_if_unavailable",
        "restore":"historical_frame_without_resampling","delivery":"optional_next_boundary_begin_persist_end"
    });
    if notifications {
        builder.register_message::<ContactEvent<D>>()?;
    }
    builder.add_resource_gated_restore_validator::<ContactState<D>>(validate_world::<D>);
    Ok(())
}

pub fn inspect_contacts<const D: u8>(world: &EngineWorld) -> Result<&ContactFrame, String> {
    world
        .resource::<ContactState<D>>()
        .map(|s| &s.frame)
        .ok_or_else(|| "Install the dimensional contact observations plugin first".into())
}

fn notice<const D: u8>(
    pair: &ContactPair,
    phase: ContactPhase,
    sequence: u64,
    observed: u64,
) -> ContactEvent<D> {
    let representative = pair
        .points
        .iter()
        .reduce(|a, b| {
            if b.normal_impulse.unwrap_or(0.) > a.normal_impulse.unwrap_or(0.) {
                b
            } else {
                a
            }
        })
        .unwrap()
        .clone();
    ContactEvent {
        phase,
        sample_sequence: sequence,
        contact_sequence: observed,
        first: pair.first.clone(),
        second: pair.second.clone(),
        point_count: pair.points.len(),
        representative,
        total_normal_impulse: pair.total_normal_impulse,
    }
}

/// Solver adapter boundary: validate the whole candidate and stage message
/// publication before the infallible frame replacement. Does not roll physics back.
#[doc(hidden)]
pub fn publish_contacts<const D: u8>(
    world: &mut EngineWorld,
    mut pairs: Vec<ContactPair>,
) -> Result<(), String> {
    let previous = inspect_contacts::<D>(world)?;
    let sequence = previous
        .sample_sequence
        .checked_add(1)
        .filter(|v| *v <= MAX_TICK)
        .ok_or("Contact sample sequence exhausted")?;
    pairs.sort_by(|a, b| {
        (&a.first.entity_id, &a.second.entity_id).cmp(&(&b.first.entity_id, &b.second.entity_id))
    });
    let next = ContactState::<D> {
        frame: ContactFrame {
            sample_sequence: sequence,
            pairs,
        },
    };
    validate(&next)?;
    for pair in &next.frame.pairs {
        for pin in [&pair.first, &pair.second] {
            if world.entity_lifetime(&pin.entity_id).as_ref() != Some(pin) {
                return Err("New contact sample requires live matching incarnations".into());
            }
        }
    }
    if notifications::<D>(world) {
        let key = |p: &ContactPair| {
            (
                p.first.entity_id.clone(),
                p.first.generation,
                p.second.entity_id.clone(),
                p.second.generation,
            )
        };
        let old: BTreeSet<_> = previous.pairs.iter().map(key).collect();
        let current: BTreeSet<_> = next.frame.pairs.iter().map(key).collect();
        let mut events = vec![];
        for pair in &previous.pairs {
            if !current.contains(&key(pair)) {
                events.push(notice::<D>(
                    pair,
                    ContactPhase::End,
                    sequence,
                    previous.sample_sequence,
                ));
            }
        }
        for pair in &next.frame.pairs {
            events.push(notice::<D>(
                pair,
                if old.contains(&key(pair)) {
                    ContactPhase::Persist
                } else {
                    ContactPhase::Begin
                },
                sequence,
                sequence,
            ));
        }
        world.publish_message_batch(&events)?;
    }
    *world.resource_mut::<ContactState<D>>().unwrap() = next;
    Ok(())
}

/// Shared plugin builder for 2D/3D contact observation plugins.
#[doc(hidden)]
pub fn build_contacts_plugin<const D: u8>(
    builder: &mut EngineBuilder,
    physics_state_resource: &'static str,
    missing_physics_error: &'static str,
    observe_system: &'static str,
    after_step: &'static str,
    notifications: bool,
    sample: crate::SystemFn,
) -> Result<(), String> {
    if builder.resource_scope(physics_state_resource).is_none() {
        return Err(missing_physics_error.into());
    }
    register_contact_observations::<D>(builder, notifications)?;
    let mut descriptor = crate::SystemDescriptor::new(observe_system)
        .after(after_step)
        .reads(physics_state_resource)
        .writes(contact_frame_name::<D>());
    if notifications {
        descriptor = descriptor.writes(ContactEvent::<D>::NAME);
    }
    builder.add_system(descriptor, sample)?;
    Ok(())
}

/// Deduplicate and sort raw solver contact IDs (masking out Rapier's NEW_CONTACT_BIT)
/// using stack storage for manifolds up to 16 contacts and reusing `overflow` otherwise.
#[doc(hidden)]
pub fn dedup_solver_contact_ids<'a>(
    raw_ids: impl ExactSizeIterator<Item = u32>,
    stack: &'a mut [u32; 16],
    overflow: &'a mut Vec<u32>,
) -> &'a [u32] {
    if raw_ids.len() <= stack.len() {
        let mut stack_len = 0usize;
        for raw in raw_ids {
            stack[stack_len] = raw & 0x7fff_ffff;
            stack_len += 1;
        }
        let slice = &mut stack[..stack_len];
        slice.sort_unstable();
        let mut dedup_len = 0usize;
        for i in 0..slice.len() {
            if dedup_len == 0 || slice[i] != slice[dedup_len - 1] {
                slice[dedup_len] = slice[i];
                dedup_len += 1;
            }
        }
        &stack[..dedup_len]
    } else {
        overflow.clear();
        overflow.extend(raw_ids.map(|raw| raw & 0x7fff_ffff));
        overflow.sort_unstable();
        overflow.dedup();
        overflow.as_slice()
    }
}

/// Raw contact point parameters passed to [`build_contact_point`].
#[doc(hidden)]
pub struct ContactPointInput {
    pub ordinal: usize,
    pub contact: u32,
    pub clustered: bool,
    pub subshape1: u32,
    pub subshape2: u32,
    pub first_point: [f32; 3],
    pub second_point: [f32; 3],
    pub normal: [f32; 3],
    pub swapped: bool,
    pub normal_impulse: Option<f32>,
}

/// Construct a canonically oriented `ContactPoint`, swapping endpoints and negating
/// the normal when `swapped` is true.
#[doc(hidden)]
pub fn build_contact_point(input: ContactPointInput) -> Result<ContactPoint, String> {
    let ContactPointInput {
        ordinal,
        contact,
        clustered,
        subshape1,
        subshape2,
        mut first_point,
        mut second_point,
        mut normal,
        swapped,
        normal_impulse,
    } = input;
    let (mut first_subshape, mut second_subshape) = (
        (!clustered).then_some(subshape1),
        (!clustered).then_some(subshape2),
    );
    if swapped {
        std::mem::swap(&mut first_point, &mut second_point);
        std::mem::swap(&mut first_subshape, &mut second_subshape);
        normal = normal.map(|v| -v);
    }
    Ok(ContactPoint {
        manifold: u32::try_from(ordinal).map_err(|_| "Contact manifold ordinal overflow")?,
        contact,
        first_subshape,
        second_subshape,
        first_point,
        second_point,
        normal,
        separation: contact_separation(first_point, second_point, normal),
        normal_impulse,
    })
}

/// Build a canonically ordered `ContactPair` from raw entity IDs and incarnation generations.
#[doc(hidden)]
pub fn build_contact_pair(
    id1: &str,
    gen1: u64,
    id2: &str,
    gen2: u64,
    swapped: bool,
    points: Vec<ContactPoint>,
) -> ContactPair {
    let pin1 = EntityLifetime {
        entity_id: id1.to_owned(),
        generation: gen1,
    };
    let pin2 = EntityLifetime {
        entity_id: id2.to_owned(),
        generation: gen2,
    };
    let (first, second) = if swapped { (pin2, pin1) } else { (pin1, pin2) };
    ContactPair::new(first, second, points)
}
