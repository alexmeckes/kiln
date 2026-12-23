//! Contact and sensor pair diffing with thread-local scratch capacity caps.
use super::{Pair, PhysicsState, collider_entity_from_index};
use crate::types::MAX_BODIES2D;
use rapier2d::prelude::*;
use std::collections::BTreeSet;

pub(super) const MAX_PAIR_SCRATCH_CAP_2D: usize = MAX_BODIES2D * 2;

#[inline]
fn cap_pair_vec_2d<T>(vec: &mut Vec<T>, cap: usize) {
    vec.clear();
    if vec.capacity() > cap {
        vec.shrink_to(cap);
    }
}

#[derive(Default)]
pub(super) struct PairDiffScratch2d {
    pub(super) current_indices: Vec<(usize, usize)>,
    pub(super) to_add: Vec<Pair>,
    pub(super) to_remove: Vec<Pair>,
}

std::thread_local! {
    pub(super) static PAIR_DIFF_SCRATCH_2D: std::cell::RefCell<PairDiffScratch2d> =
        std::cell::RefCell::new(PairDiffScratch2d::default());
}

#[inline]
fn collider_slot_from_index(
    index: &[Option<(u32, String)>],
    handle: ColliderHandle,
) -> Option<(usize, &str)> {
    let (idx, generation) = handle.into_raw_parts();
    let idx = idx as usize;
    index
        .get(idx)
        .and_then(|slot| slot.as_ref())
        .and_then(|(g, id)| (*g == generation).then_some((idx, id.as_str())))
}

fn diff_pair_set(
    existing: &mut BTreeSet<Pair>,
    current: &mut Vec<(usize, usize)>,
    collider_index: &[Option<(u32, String)>],
    started_kind: &'static str,
    ended_kind: &'static str,
    events: &mut Vec<(&'static str, Pair)>,
) {
    if current.is_empty() && existing.is_empty() {
        return;
    }
    let id_of = |idx: usize| collider_index[idx].as_ref().unwrap().1.as_str();
    current.sort_unstable_by(|&(a1, b1), &(a2, b2)| {
        (id_of(a1), id_of(b1)).cmp(&(id_of(a2), id_of(b2)))
    });
    current.dedup_by(|(a1, b1), (a2, b2)| id_of(*a1) == id_of(*a2) && id_of(*b1) == id_of(*b2));
    let (mut to_add, mut to_remove) = PAIR_DIFF_SCRATCH_2D.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| {
                (
                    std::mem::take(&mut s.to_add),
                    std::mem::take(&mut s.to_remove),
                )
            })
            .unwrap_or_default()
    });
    to_add.clear();
    to_remove.clear();
    {
        let mut old_iter = existing.iter().peekable();
        let mut new_iter = current.iter().peekable();
        while let (Some(&old), Some(&&(ia, ib))) = (old_iter.peek(), new_iter.peek()) {
            let new_pair = (id_of(ia), id_of(ib));
            match (old.0.as_str(), old.1.as_str()).cmp(&new_pair) {
                std::cmp::Ordering::Equal => {
                    old_iter.next();
                    new_iter.next();
                }
                std::cmp::Ordering::Less => {
                    to_remove.push(old.clone());
                    old_iter.next();
                }
                std::cmp::Ordering::Greater => {
                    to_add.push((new_pair.0.to_owned(), new_pair.1.to_owned()));
                    new_iter.next();
                }
            }
        }
        for old in old_iter {
            to_remove.push(old.clone());
        }
        for &(ia, ib) in new_iter {
            to_add.push((id_of(ia).to_owned(), id_of(ib).to_owned()));
        }
    }
    for pair in to_add.drain(..) {
        events.push((started_kind, pair.clone()));
        existing.insert(pair);
    }
    for pair in to_remove.drain(..) {
        existing.remove(&pair);
        events.push((ended_kind, pair));
    }
    cap_pair_vec_2d(&mut to_add, MAX_PAIR_SCRATCH_CAP_2D);
    cap_pair_vec_2d(&mut to_remove, MAX_PAIR_SCRATCH_CAP_2D);
    PAIR_DIFF_SCRATCH_2D.with(|cell| {
        if let Ok(mut s) = cell.try_borrow_mut() {
            s.to_add = to_add;
            s.to_remove = to_remove;
        }
    });
}

pub(crate) fn cap_pair_scratch() {
    PAIR_DIFF_SCRATCH_2D.with(|cell| {
        if let Ok(mut s) = cell.try_borrow_mut() {
            if s.current_indices.capacity() > MAX_PAIR_SCRATCH_CAP_2D {
                cap_pair_vec_2d(&mut s.current_indices, MAX_PAIR_SCRATCH_CAP_2D);
            }
            if s.to_add.capacity() > MAX_PAIR_SCRATCH_CAP_2D {
                cap_pair_vec_2d(&mut s.to_add, MAX_PAIR_SCRATCH_CAP_2D);
            }
            if s.to_remove.capacity() > MAX_PAIR_SCRATCH_CAP_2D {
                cap_pair_vec_2d(&mut s.to_remove, MAX_PAIR_SCRATCH_CAP_2D);
            }
        }
    });
}

pub(crate) fn diff_pairs(state: &mut PhysicsState, events: &mut Vec<(&'static str, Pair)>) {
    state.ensure_collider_index();
    let collider_index = &state.collider_to_entity;
    let mut current = PAIR_DIFF_SCRATCH_2D.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| std::mem::take(&mut s.current_indices))
            .unwrap_or_default()
    });
    current.clear();
    for p in state
        .world
        .contact_pairs()
        .filter(|p| p.has_any_active_contact())
    {
        if let (Some((ia, a)), Some((ib, b))) = (
            collider_slot_from_index(collider_index, p.collider1),
            collider_slot_from_index(collider_index, p.collider2),
        ) {
            current.push(if a < b { (ia, ib) } else { (ib, ia) });
        }
    }
    diff_pair_set(
        &mut state.contacts,
        &mut current,
        collider_index,
        "physics2d.collision.started",
        "physics2d.collision.ended",
        events,
    );
    current.clear();
    for (a, _, b, _, _) in state
        .world
        .intersection_pairs()
        .filter(|(_, _, _, _, hit)| *hit)
    {
        if let (Some((ia, sa)), Some((ib, sb))) = (
            collider_slot_from_index(collider_index, a),
            collider_slot_from_index(collider_index, b),
        ) {
            current.push(if sa < sb { (ia, ib) } else { (ib, ia) });
        }
    }
    diff_pair_set(
        &mut state.sensors,
        &mut current,
        collider_index,
        "physics2d.sensor.entered",
        "physics2d.sensor.exited",
        events,
    );
    cap_pair_vec_2d(&mut current, MAX_PAIR_SCRATCH_CAP_2D);
    PAIR_DIFF_SCRATCH_2D.with(|cell| {
        if let Ok(mut s) = cell.try_borrow_mut() {
            s.current_indices = current;
        }
    });
}

pub(super) fn pairs_match(state: &PhysicsState) -> bool {
    let mut reverse: Option<std::collections::HashMap<(u32, u32), &str>> = None;
    let mut ordered = |a: ColliderHandle, b: ColliderHandle| {
        let (a, b) = if state.is_collider_index_valid() {
            (
                collider_entity_from_index(&state.collider_to_entity, a)?,
                collider_entity_from_index(&state.collider_to_entity, b)?,
            )
        } else {
            let map = reverse.get_or_insert_with(|| {
                let mut m = std::collections::HashMap::with_capacity(state.links.len());
                for (id, l) in &state.links {
                    m.insert(l.collider.into_raw_parts(), id.as_str());
                }
                m
            });
            (
                *map.get(&a.into_raw_parts())?,
                *map.get(&b.into_raw_parts())?,
            )
        };
        Some(if a < b { (a, b) } else { (b, a) })
    };
    if state.contacts.is_empty() {
        for p in state
            .world
            .contact_pairs()
            .filter(|p| p.has_any_active_contact())
        {
            if ordered(p.collider1, p.collider2).is_some() {
                return false;
            }
        }
    } else {
        let mut pairs: Vec<(&str, &str)> = Vec::with_capacity(state.contacts.len());
        for p in state
            .world
            .contact_pairs()
            .filter(|p| p.has_any_active_contact())
        {
            if let Some(pair) = ordered(p.collider1, p.collider2) {
                pairs.push(pair);
            }
        }
        pairs.sort_unstable();
        pairs.dedup();
        if pairs.len() != state.contacts.len()
            || !state
                .contacts
                .iter()
                .zip(&pairs)
                .all(|((a, b), &(pa, pb))| a.as_str() == pa && b.as_str() == pb)
        {
            return false;
        }
    }
    if state.sensors.is_empty() {
        for (a, _, b, _, _) in state
            .world
            .intersection_pairs()
            .filter(|(_, _, _, _, hit)| *hit)
        {
            if ordered(a, b).is_some() {
                return false;
            }
        }
        return true;
    }
    let mut pairs: Vec<(&str, &str)> = Vec::with_capacity(state.sensors.len());
    for (a, _, b, _, _) in state
        .world
        .intersection_pairs()
        .filter(|(_, _, _, _, hit)| *hit)
    {
        if let Some(pair) = ordered(a, b) {
            pairs.push(pair);
        }
    }
    pairs.sort_unstable();
    pairs.dedup();
    pairs.len() == state.sensors.len()
        && state
            .sensors
            .iter()
            .zip(&pairs)
            .all(|((a, b), &(pa, pb))| a.as_str() == pa && b.as_str() == pb)
}
