//! Bounded scene-local collision intent. Dimensional physics adapters own application.
use crate::{EngineBuilder, EngineWorld, deferred_commands::EntityLifetime};
use serde::{Deserialize, Serialize};

pub const MAX_COLLISION_EXCEPTIONS: usize = 128;
pub const fn collision_exceptions_name<const D: u8>() -> &'static str {
    if D == 2 {
        "engine.physics2d.collision_exceptions@1"
    } else {
        "engine.physics.collision_exceptions@1"
    }
}
/// An unordered pair, stored in UUID order. Both endpoints pin an incarnation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CollisionException {
    pub a: EntityLifetime,
    pub b: EntityLifetime,
}
impl CollisionException {
    fn new(a: &EntityLifetime, b: &EntityLifetime) -> Result<Self, String> {
        if a.entity_id == b.entity_id {
            return Err("Collision exception requires two distinct entities".into());
        }
        Ok(if a.entity_id < b.entity_id {
            Self {
                a: a.clone(),
                b: b.clone(),
            }
        } else {
            Self {
                a: b.clone(),
                b: a.clone(),
            }
        })
    }
    pub fn other(&self, id: &str) -> Option<&EntityLifetime> {
        if self.a.entity_id == id {
            Some(&self.b)
        } else if self.b.entity_id == id {
            Some(&self.a)
        } else {
            None
        }
    }
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CollisionExceptions<const D: u8> {
    pairs: Vec<CollisionException>,
}
/// Requested pairs, including changes awaiting the next physics reconciliation.
pub fn collision_exceptions<const D: u8>(w: &EngineWorld) -> Result<&[CollisionException], String> {
    Ok(&w
        .resource::<CollisionExceptions<D>>()
        .ok_or("Missing dimensional physics plugin")?
        .pairs)
}
#[doc(hidden)]
pub fn validate_pairs(pairs: &[CollisionException]) -> Result<(), String> {
    if pairs.len() > MAX_COLLISION_EXCEPTIONS {
        return Err("Collision exception capacity exceeded".into());
    }
    let mut previous = None;
    for p in pairs {
        let key = (&p.a.entity_id, &p.b.entity_id);
        if p.a.entity_id >= p.b.entity_id || previous.is_some_and(|last| last >= key) {
            return Err(
                "Collision exception pairs must be distinct and canonically ordered".into(),
            );
        }
        previous = Some(key);
    }
    Ok(())
}
fn validate<const D: u8>(s: &CollisionExceptions<D>) -> Result<(), String> {
    if ![2, 3].contains(&D) {
        return Err("Invalid collision exception dimension".into());
    }
    validate_pairs(&s.pairs)
}
fn validate_world<const D: u8>(w: &EngineWorld) -> Result<(), String> {
    for p in collision_exceptions::<D>(w)? {
        w.validate_entity_lifetime_history(&p.a)?;
        w.validate_entity_lifetime_history(&p.b)?;
    }
    Ok(())
}
#[doc(hidden)]
pub fn register_collision_exceptions<const D: u8>(b: &mut EngineBuilder) -> Result<(), String> {
    b.register_resource(
        collision_exceptions_name::<D>(),
        CollisionExceptions::<D>::default(),
        validate::<D>,
    )?;
    b.registry
        .resources
        .get_mut(collision_exceptions_name::<D>())
        .unwrap()
        .descriptor["collision_exception_contract"] = serde_json::json!({
        "version":1,"dimension":D,"max_pairs":MAX_COLLISION_EXCEPTIONS,
        "endpoints":"unordered_entity_incarnations","application":"next_physics_reconciliation_including_zero_time_edits",
        "affects":["solver_contacts","ccd","sensor_intersections","character_sweeps_and_support"],
        "queries":"geometric_queries_unchanged","removal":"explicit_or_endpoint_expiry","duplicates":"idempotent"
    });
    b.add_resource_gated_restore_validator::<CollisionExceptions<D>>(validate_world::<D>);
    Ok(())
}
/// Adapter entry point; callers must also check dimensional body membership.
#[doc(hidden)]
pub fn insert_collision_exception<const D: u8>(
    w: &mut EngineWorld,
    a: &EntityLifetime,
    b: &EntityLifetime,
) -> Result<bool, String> {
    let pair = CollisionException::new(a, b)?;
    if [a, b]
        .iter()
        .any(|p| w.entity_lifetime(&p.entity_id).as_ref() != Some(p))
    {
        return Err("Collision exception endpoint incarnation expired".into());
    }
    let current = collision_exceptions::<D>(w)?;
    if current.contains(&pair) {
        return Ok(false);
    }
    let mut next = current.to_vec();
    // A new incarnation can replace an expired request without consuming capacity.
    next.retain(|p| (&p.a.entity_id, &p.b.entity_id) != (&pair.a.entity_id, &pair.b.entity_id));
    next.push(pair);
    next.sort_by(|a, b| (&a.a.entity_id, &a.b.entity_id).cmp(&(&b.a.entity_id, &b.b.entity_id)));
    validate_pairs(&next)?;
    w.resource_mut::<CollisionExceptions<D>>().unwrap().pairs = next;
    Ok(true)
}
/// Remove only this exact lifetime pair. Retrying an absent removal is harmless;
/// an expired caller cannot remove a replacement incarnation's exception.
pub fn remove_collision_exception<const D: u8>(
    w: &mut EngineWorld,
    a: &EntityLifetime,
    b: &EntityLifetime,
) -> Result<bool, String> {
    let pair = CollisionException::new(a, b)?;
    let s = w
        .resource_mut::<CollisionExceptions<D>>()
        .ok_or("Missing dimensional physics plugin")?;
    let before = s.pairs.len();
    s.pairs.retain(|p| p != &pair);
    Ok(before != s.pairs.len())
}
#[doc(hidden)]
pub fn retain_collision_exceptions<const D: u8>(
    w: &mut EngineWorld,
    eligible: impl Fn(&EngineWorld, &str) -> bool,
) -> Result<Vec<CollisionException>, String> {
    let pairs: Vec<_> = collision_exceptions::<D>(w)?
        .iter()
        .filter(|p| {
            [&p.a, &p.b].iter().all(|pin| {
                w.entity_lifetime(&pin.entity_id).as_ref() == Some(pin)
                    && eligible(w, &pin.entity_id)
            })
        })
        .cloned()
        .collect();
    if pairs.as_slice() != collision_exceptions::<D>(w)? {
        w.resource_mut::<CollisionExceptions<D>>()
            .unwrap()
            .pairs
            .clone_from(&pairs);
    }
    Ok(pairs)
}

/// Insert a collision exception after verifying both endpoints have body component `B`.
#[doc(hidden)]
pub fn add_for_body<const D: u8, B: crate::Component>(
    w: &mut EngineWorld,
    a: &EntityLifetime,
    b: &EntityLifetime,
) -> Result<bool, String> {
    if [a, b].iter().any(|p| w.get::<B>(&p.entity_id).is_none()) {
        return Err("Collision exceptions require two bodies in the selected dimension".into());
    }
    insert_collision_exception::<D>(w, a, b)
}

/// Collect entity IDs whose exception membership changed between `previous` and `next`.
#[doc(hidden)]
pub fn changed_entities<'a>(
    previous: &'a [CollisionException],
    next: &'a [CollisionException],
) -> std::collections::BTreeSet<&'a String> {
    next.iter()
        .filter(|p| !previous.contains(p))
        .chain(previous.iter().filter(|p| !next.contains(p)))
        .flat_map(|p| [&p.a.entity_id, &p.b.entity_id])
        .collect()
}

/// Validate that every applied exception pair matches live link generations.
#[doc(hidden)]
pub fn validate_applied_pairs(
    pairs: &[CollisionException],
    mut generation_of: impl FnMut(&str) -> Option<u64>,
) -> Result<(), String> {
    validate_pairs(pairs)?;
    for p in pairs {
        for pin in [&p.a, &p.b] {
            if generation_of(&pin.entity_id) != Some(pin.generation) {
                return Err(
                    "Applied collision exception disagrees with physical incarnation".into(),
                );
            }
        }
    }
    Ok(())
}

/// Collect canonical raw collider handle pairs excluded against `id`.
#[doc(hidden)]
pub fn excluded_raw_handles(
    pairs: &[CollisionException],
    id: &str,
    mut lookup: impl FnMut(&str, u64) -> Option<(u32, u32)>,
) -> std::collections::BTreeSet<(u32, u32)> {
    pairs
        .iter()
        .filter_map(|p| p.other(id))
        .filter_map(|p| lookup(&p.entity_id, p.generation))
        .collect()
}

/// Canonical unordered key for a pair of raw collider handles.
#[doc(hidden)]
#[inline]
pub fn handle_pair_key(a: (u32, u32), b: (u32, u32)) -> ((u32, u32), (u32, u32)) {
    if a < b { (a, b) } else { (b, a) }
}
