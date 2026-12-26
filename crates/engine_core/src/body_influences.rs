//! Independently owned physical intent. Dimensional adapters sample this ledger
//! only at a positive solver boundary; restore validates history without cleanup.
use crate::{
    EngineBuilder, EngineWorld, MAX_TICK, body_controls::BodyControls,
    deferred_commands::EntityLifetime,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_BODY_INFLUENCES: usize = 128;
pub const fn body_influences_name<const D: u8>() -> &'static str {
    if D == 2 {
        "engine.physics2d.body_influences@1"
    } else {
        "engine.physics.body_influences@1"
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BodyInfluenceId(u64);
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BodyInfluence {
    Force {
        force: [f32; 3],
        torque: [f32; 3],
    },
    /// Acceleration before the target's authored gravity scale. Highest priority
    /// wins; equal priorities use the oldest ID, independent of update order.
    Gravity {
        acceleration: [f32; 3],
        priority: i32,
    },
}
impl BodyInfluence {
    pub fn validate<const D: u8>(&self) -> Result<(), String> {
        match self {
            Self::Force { force, torque } => crate::body_controls::BodyCommand::SetForces {
                force: *force,
                torque: *torque,
            }
            .validate::<D>(),
            Self::Gravity { acceleration, .. }
                if [2, 3].contains(&D) && vector::<D>(acceleration, false, 100.) =>
            {
                Ok(())
            }
            _ => Err("Invalid body influence dimension, vector or numeric bound".into()),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BodyInfluenceRecord {
    pub id: BodyInfluenceId,
    pub source: EntityLifetime,
    pub target: EntityLifetime,
    pub value: BodyInfluence,
}
/// Last positive solver sample, not a live query. Force/torque include the legacy
/// SetForces base; gravity is the selected acceleration times authored scale.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BodyInfluenceSample {
    pub target: EntityLifetime,
    pub contributors: Vec<BodyInfluenceId>,
    pub gravity_source: Option<BodyInfluenceId>,
    pub force: [f32; 3],
    pub torque: [f32; 3],
    pub gravity: [f32; 3],
}
#[doc(hidden)]
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BodyInfluences<const D: u8> {
    serial: u64,
    records: Vec<BodyInfluenceRecord>,
    sampled: BTreeMap<String, BodyInfluenceSample>,
}
fn vector<const D: u8>(v: &[f32; 3], angular: bool, bound: f32) -> bool {
    v.iter().all(|x| x.is_finite() && x.abs() <= bound)
        && (D != 2
            || if angular {
                v[0] == 0. && v[1] == 0.
            } else {
                v[2] == 0.
            })
}
fn validate<const D: u8>(s: &BodyInfluences<D>) -> Result<(), String> {
    if ![2, 3].contains(&D)
        || s.serial > MAX_TICK
        || s.records.len() > MAX_BODY_INFLUENCES
        || s.sampled.len() > MAX_BODY_INFLUENCES * 3
    {
        return Err("Body influence capacity exceeded".into());
    }
    let mut last = 0;
    for r in &s.records {
        r.value.validate::<D>()?;
        if r.id.0 <= last || r.id.0 > s.serial {
            return Err("Invalid body influence sequence".into());
        }
        last = r.id.0;
    }
    let mut sampled_ids = BTreeSet::new();
    for (id, r) in &s.sampled {
        if id != &r.target.entity_id
            || !vector::<D>(&r.force, false, 12_900_000.)
            || !vector::<D>(&r.torque, true, 12_900_000.)
            || !vector::<D>(&r.gravity, false, 1000.)
        {
            return Err("Invalid body influence sample".into());
        }
        let mut last = 0;
        for c in &r.contributors {
            if c.0 <= last || c.0 > s.serial || !sampled_ids.insert(*c) {
                return Err("Invalid sampled body influence sequence".into());
            }
            // Values may change after sampling; immutable endpoints may not.
            if s.records
                .iter()
                .any(|current| current.id == *c && current.target != r.target)
            {
                return Err(
                    "Sampled body influence target disagrees with its retained record".into(),
                );
            }
            last = c.0;
        }
        if r.gravity_source
            .is_some_and(|g| !r.contributors.contains(&g))
        {
            return Err("Invalid sampled gravity source".into());
        }
    }
    if sampled_ids.len() > MAX_BODY_INFLUENCES {
        return Err("Body influence sample capacity exceeded".into());
    }
    Ok(())
}
fn validate_world<const D: u8>(w: &EngineWorld) -> Result<(), String> {
    let s = w
        .resource::<BodyInfluences<D>>()
        .ok_or("Missing body influences")?;
    validate(s)?;
    for pin in s
        .records
        .iter()
        .flat_map(|r| [&r.source, &r.target])
        .chain(s.sampled.values().map(|r| &r.target))
    {
        w.validate_entity_lifetime_history(pin)?;
    }
    Ok(())
}
#[doc(hidden)]
pub fn register_body_influences<const D: u8>(b: &mut EngineBuilder) -> Result<(), String> {
    b.register_resource(
        body_influences_name::<D>(),
        BodyInfluences::<D>::default(),
        validate::<D>,
    )?;
    b.registry
        .resources
        .get_mut(body_influences_name::<D>())
        .unwrap()
        .descriptor["body_influence_contract"] = serde_json::json!({
        "version":1,"dimension":D,"max_contributions":MAX_BODY_INFLUENCES,
        "timing":"next_positive_dimensional_solver_step","lifetime":"source_and_target_incarnations",
        "inactive":"suspend_source_and_target","forces":"sum_in_id_order_after_legacy_set_forces_base",
        "gravity":"highest_priority_then_oldest_id_replaces_world_vector_before_body_scale",
        "inspection":"requested_records_and_saved_last_sample","restore":"validate_history_without_resampling"
    });
    b.add_resource_gated_restore_validator::<BodyInfluences<D>>(validate_world::<D>);
    Ok(())
}
fn live(w: &EngineWorld, r: &BodyInfluenceRecord) -> bool {
    w.entity_lifetime(&r.source.entity_id).as_ref() == Some(&r.source)
        && w.entity_lifetime(&r.target.entity_id).as_ref() == Some(&r.target)
}
/// Dimensional entry points additionally validate target authority.
#[doc(hidden)]
pub fn insert_body_influence<const D: u8>(
    w: &mut EngineWorld,
    source: &EntityLifetime,
    target: &EntityLifetime,
    value: BodyInfluence,
) -> Result<BodyInfluenceId, String> {
    value.validate::<D>()?;
    let mut s = w
        .resource::<BodyInfluences<D>>()
        .ok_or("Missing dimensional physics plugin")?
        .clone();
    let id = BodyInfluenceId(
        s.serial
            .checked_add(1)
            .filter(|v| *v <= MAX_TICK)
            .ok_or("Body influence IDs exhausted")?,
    );
    let record = BodyInfluenceRecord {
        id,
        source: source.clone(),
        target: target.clone(),
        value,
    };
    if !live(w, &record) {
        return Err("Body influence source or target incarnation expired".into());
    }
    s.serial = id.0;
    s.records.push(record);
    validate(&s)?;
    *w.resource_mut::<BodyInfluences<D>>().unwrap() = s;
    Ok(id)
}
pub fn body_influences<const D: u8>(w: &EngineWorld) -> &[BodyInfluenceRecord] {
    w.resource::<BodyInfluences<D>>()
        .map_or(&[], |s| s.records.as_slice())
}
pub fn body_influence_sample<'a, const D: u8>(
    w: &'a EngineWorld,
    target: &str,
) -> Option<&'a BodyInfluenceSample> {
    w.resource::<BodyInfluences<D>>()?.sampled.get(target)
}
pub fn update_body_influence<const D: u8>(
    w: &mut EngineWorld,
    id: BodyInfluenceId,
    value: BodyInfluence,
) -> Result<(), String> {
    value.validate::<D>()?;
    let r = body_influences::<D>(w)
        .iter()
        .find(|r| r.id == id)
        .ok_or("Unknown body influence")?;
    if !live(w, r) {
        return Err("Body influence source or target incarnation expired".into());
    }
    w.resource_mut::<BodyInfluences<D>>()
        .unwrap()
        .records
        .iter_mut()
        .find(|r| r.id == id)
        .unwrap()
        .value = value;
    Ok(())
}
/// Cancellation frees requested capacity immediately, retaining the prior sample.
/// IDs never recycle. Repeated cancellation is harmless and returns false.
pub fn cancel_body_influence<const D: u8>(
    w: &mut EngineWorld,
    id: BodyInfluenceId,
) -> Result<bool, String> {
    let s = w
        .resource_mut::<BodyInfluences<D>>()
        .ok_or("Missing body influences")?;
    let before = s.records.len();
    s.records.retain(|r| r.id != id);
    Ok(s.records.len() != before)
}
impl<const D: u8> BodyInfluences<D> {
    #[doc(hidden)]
    pub fn is_idle(&self) -> bool {
        self.records.is_empty() && self.sampled.is_empty()
    }
    #[doc(hidden)]
    pub fn samples(&self) -> &BTreeMap<String, BodyInfluenceSample> {
        &self.sampled
    }
}
/// Resolve a detached candidate with current base forces. Previous owned targets
/// get one fallback sample after final cancellation so the adapter can wake them.
#[doc(hidden)]
pub fn prepare_body_influences<const D: u8>(
    w: &EngineWorld,
    controls: &BodyControls<D>,
    mut eligible: impl FnMut(&str) -> bool,
    mut gravity: impl FnMut(&str) -> ([f32; 3], f32),
) -> Result<BodyInfluences<D>, String> {
    let mut next = w
        .resource::<BodyInfluences<D>>()
        .ok_or("Missing body influences")?
        .clone();
    next.records
        .retain(|r| live(w, r) && eligible(&r.target.entity_id));
    let targets: BTreeSet<String> = next
        .records
        .iter()
        .map(|r| r.target.entity_id.clone())
        .chain(controls.forces.keys().cloned())
        .chain(
            next.sampled
                .values()
                .filter(|r| !r.contributors.is_empty())
                .filter(|r| w.entity_lifetime(&r.target.entity_id).as_ref() == Some(&r.target))
                .map(|r| r.target.entity_id.clone()),
        )
        .collect();
    next.sampled.clear();
    for id in targets {
        if !eligible(&id) || !w.is_entity_active(&id) {
            continue;
        }
        let (mut acceleration, scale) = gravity(&id);
        let mut sample = BodyInfluenceSample {
            target: w.entity_lifetime(&id).ok_or("Missing influence target")?,
            contributors: vec![],
            gravity_source: None,
            force: [0.; 3],
            torque: [0.; 3],
            gravity: [0.; 3],
        };
        if let Some(base) = controls.forces.get(&id) {
            sample.force = base.force;
            sample.torque = base.torque;
        }
        let mut priority = None;
        for r in next
            .records
            .iter()
            .filter(|r| r.target.entity_id == id && w.is_entity_active(&r.source.entity_id))
        {
            sample.contributors.push(r.id);
            match r.value {
                BodyInfluence::Force { force, torque } => {
                    for i in 0..3 {
                        sample.force[i] += force[i];
                        sample.torque[i] += torque[i];
                    }
                }
                BodyInfluence::Gravity {
                    acceleration: a,
                    priority: p,
                } if priority.is_none_or(|old| p > old) => {
                    priority = Some(p);
                    acceleration = a;
                    sample.gravity_source = Some(r.id);
                }
                BodyInfluence::Gravity { .. } => {}
            }
        }
        sample.gravity = acceleration.map(|v| v * scale);
        next.sampled.insert(id, sample);
    }
    validate(&next)?;
    Ok(next)
}
