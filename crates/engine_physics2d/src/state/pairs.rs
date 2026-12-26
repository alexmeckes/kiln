//! Compact integer `LinkMap`-index contact and sensor pair diffing with
//! Rapier `EventHandler` delta updates and bounded thread-local scratch.
use super::{BodyLink, Pair, PhysicsState, link_idx_from_collider_index};
use crate::link_map::LinkEntry;
use crate::types::MAX_BODIES2D;
use rapier2d::prelude::*;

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
    pub(super) current_indices: Vec<(u32, u32)>,
    pub(super) to_add: Vec<(u32, u32)>,
    pub(super) to_remove: Vec<(u32, u32)>,
}

std::thread_local! {
    pub(super) static PAIR_DIFF_SCRATCH_2D: std::cell::RefCell<PairDiffScratch2d> =
        std::cell::RefCell::new(PairDiffScratch2d::default());
}

fn merge_pair_delta_2d(
    existing: &mut Vec<(u32, u32)>,
    to_add: &[(u32, u32)],
    to_remove: &[(u32, u32)],
) {
    if to_add.is_empty() && to_remove.is_empty() {
        return;
    }
    if to_remove.is_empty() && to_add.len() <= 4 {
        for &pair in to_add {
            if let Err(pos) = existing.binary_search(&pair) {
                existing.insert(pos, pair);
            }
        }
        return;
    }
    if to_add.is_empty() && to_remove.len() <= 4 {
        for &pair in to_remove {
            if let Ok(pos) = existing.binary_search(&pair) {
                existing.remove(pos);
            }
        }
        return;
    }
    let mut merged = Vec::with_capacity(
        existing
            .len()
            .saturating_add(to_add.len())
            .saturating_sub(to_remove.len()),
    );
    let mut ei = 0usize;
    let mut ai = 0usize;
    let mut ri = 0usize;
    while ei < existing.len() || ai < to_add.len() {
        let next_existing = existing.get(ei).copied();
        let next_add = to_add.get(ai).copied();
        match (next_existing, next_add) {
            (Some(e), Some(a)) if a < e => {
                merged.push(a);
                ai += 1;
            }
            (Some(e), _) => {
                while ri < to_remove.len() && to_remove[ri] < e {
                    ri += 1;
                }
                if ri < to_remove.len() && to_remove[ri] == e {
                    ri += 1;
                } else {
                    merged.push(e);
                }
                ei += 1;
            }
            (None, Some(a)) => {
                merged.push(a);
                ai += 1;
            }
            (None, None) => break,
        }
    }
    *existing = merged;
}

#[allow(clippy::too_many_arguments)]
fn apply_delta_set_2d(
    existing: &mut Vec<(u32, u32)>,
    delta_handles: &[(ColliderHandle, ColliderHandle)],
    candidates: &mut Vec<(u32, u32)>,
    dirty_out: &mut Vec<(u32, u32)>,
    collider_index: &[Option<(u32, u32)>],
    entries: &[LinkEntry<BodyLink>],
    is_active_pair: impl Fn(ColliderHandle, ColliderHandle) -> bool,
    started_kind: &'static str,
    ended_kind: &'static str,
    events: &mut Vec<(&'static str, Pair)>,
) {
    dirty_out.clear();
    candidates.clear();
    for &(h1, h2) in delta_handles {
        if let (Some(ia), Some(ib)) = (
            link_idx_from_collider_index(collider_index, h1),
            link_idx_from_collider_index(collider_index, h2),
        ) && ia != ib
        {
            candidates.push(if ia < ib { (ia, ib) } else { (ib, ia) });
        }
    }
    if candidates.is_empty() {
        return;
    }
    candidates.sort_unstable();
    candidates.dedup();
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
    for &(ia, ib) in candidates.iter() {
        let c1 = entries[ia as usize].value.collider;
        let c2 = entries[ib as usize].value.collider;
        let now_active = is_active_pair(c1, c2);
        let was_active = existing.binary_search(&(ia, ib)).is_ok();
        if now_active && !was_active {
            to_add.push((ia, ib));
        } else if !now_active && was_active {
            to_remove.push((ia, ib));
        }
    }
    if !to_add.is_empty() || !to_remove.is_empty() {
        merge_pair_delta_2d(existing, &to_add, &to_remove);
        dirty_out.extend_from_slice(&to_add);
        dirty_out.extend_from_slice(&to_remove);
        for &(ia, ib) in &to_add {
            events.push((
                started_kind,
                (
                    entries[ia as usize].id.clone(),
                    entries[ib as usize].id.clone(),
                ),
            ));
        }
        for &(ia, ib) in &to_remove {
            events.push((
                ended_kind,
                (
                    entries[ia as usize].id.clone(),
                    entries[ib as usize].id.clone(),
                ),
            ));
        }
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

fn diff_pair_set_full_2d(
    existing: &mut Vec<(u32, u32)>,
    current: &mut Vec<(u32, u32)>,
    entries: &[LinkEntry<BodyLink>],
    mut pending_removed: Vec<Pair>,
    started_kind: &'static str,
    ended_kind: &'static str,
    events: &mut Vec<(&'static str, Pair)>,
) {
    if current.is_empty() && existing.is_empty() && pending_removed.is_empty() {
        return;
    }
    current.sort_unstable();
    current.dedup();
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
        let mut old_i = 0usize;
        let mut new_i = 0usize;
        while old_i < existing.len() && new_i < current.len() {
            let old = existing[old_i];
            let new_pair = current[new_i];
            match old.cmp(&new_pair) {
                std::cmp::Ordering::Equal => {
                    old_i += 1;
                    new_i += 1;
                }
                std::cmp::Ordering::Less => {
                    to_remove.push(old);
                    old_i += 1;
                }
                std::cmp::Ordering::Greater => {
                    to_add.push(new_pair);
                    new_i += 1;
                }
            }
        }
        to_remove.extend_from_slice(&existing[old_i..]);
        to_add.extend_from_slice(&current[new_i..]);
    }
    if !to_add.is_empty() || !to_remove.is_empty() {
        existing.clear();
        existing.extend_from_slice(current);
    }
    for &(ia, ib) in &to_add {
        events.push((
            started_kind,
            (
                entries[ia as usize].id.clone(),
                entries[ib as usize].id.clone(),
            ),
        ));
    }
    if pending_removed.is_empty() {
        for &(ia, ib) in &to_remove {
            events.push((
                ended_kind,
                (
                    entries[ia as usize].id.clone(),
                    entries[ib as usize].id.clone(),
                ),
            ));
        }
    } else {
        for &(ia, ib) in &to_remove {
            pending_removed.push((
                entries[ia as usize].id.clone(),
                entries[ib as usize].id.clone(),
            ));
        }
        pending_removed.sort_unstable();
        pending_removed.dedup();
        for pair in pending_removed {
            events.push((ended_kind, pair));
        }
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

pub(crate) fn apply_delta_pairs(
    state: &mut PhysicsState,
    delta_contacts: &[(ColliderHandle, ColliderHandle)],
    delta_sensors: &[(ColliderHandle, ColliderHandle)],
    events: &mut Vec<(&'static str, Pair)>,
) {
    state.live_dirty_contact_pairs.clear();
    state.live_dirty_sensor_pairs.clear();
    if delta_contacts.is_empty() && delta_sensors.is_empty() {
        cap_pair_scratch();
        return;
    }
    state.ensure_collider_index();
    let mut candidates = PAIR_DIFF_SCRATCH_2D.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| std::mem::take(&mut s.current_indices))
            .unwrap_or_default()
    });
    if !delta_contacts.is_empty() {
        apply_delta_set_2d(
            &mut state.contacts,
            delta_contacts,
            &mut candidates,
            &mut state.live_dirty_contact_pairs,
            &state.collider_to_link,
            state.links.entries(),
            |c1, c2| {
                state
                    .world
                    .contact_pair(c1, c2)
                    .is_some_and(|p| p.has_any_active_contact())
            },
            "physics2d.collision.started",
            "physics2d.collision.ended",
            events,
        );
    }
    if !delta_sensors.is_empty() {
        apply_delta_set_2d(
            &mut state.sensors,
            delta_sensors,
            &mut candidates,
            &mut state.live_dirty_sensor_pairs,
            &state.collider_to_link,
            state.links.entries(),
            |c1, c2| state.world.intersection_pair(c1, c2) == Some(true),
            "physics2d.sensor.entered",
            "physics2d.sensor.exited",
            events,
        );
    }
    cap_pair_vec_2d(&mut candidates, MAX_PAIR_SCRATCH_CAP_2D);
    PAIR_DIFF_SCRATCH_2D.with(|cell| {
        if let Ok(mut s) = cell.try_borrow_mut() {
            s.current_indices = candidates;
        }
    });
}

pub(crate) fn diff_pairs(state: &mut PhysicsState, events: &mut Vec<(&'static str, Pair)>) {
    state.ensure_collider_index();
    let collider_index = &state.collider_to_link;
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
        if let (Some(ia), Some(ib)) = (
            link_idx_from_collider_index(collider_index, p.collider1),
            link_idx_from_collider_index(collider_index, p.collider2),
        ) {
            current.push(if ia < ib { (ia, ib) } else { (ib, ia) });
        }
    }
    let pending_contacts = std::mem::take(&mut state.pending_removed_contacts);
    diff_pair_set_full_2d(
        &mut state.contacts,
        &mut current,
        state.links.entries(),
        pending_contacts,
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
        if let (Some(ia), Some(ib)) = (
            link_idx_from_collider_index(collider_index, a),
            link_idx_from_collider_index(collider_index, b),
        ) {
            current.push(if ia < ib { (ia, ib) } else { (ib, ia) });
        }
    }
    let pending_sensors = std::mem::take(&mut state.pending_removed_sensors);
    diff_pair_set_full_2d(
        &mut state.sensors,
        &mut current,
        state.links.entries(),
        pending_sensors,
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
    let mut reverse: Option<std::collections::HashMap<(u32, u32), u32>> = None;
    let mut ordered = |a: ColliderHandle, b: ColliderHandle| {
        let (ia, ib) = if state.is_collider_index_valid() {
            (
                link_idx_from_collider_index(&state.collider_to_link, a)?,
                link_idx_from_collider_index(&state.collider_to_link, b)?,
            )
        } else {
            let map = reverse.get_or_insert_with(|| {
                let mut m = std::collections::HashMap::with_capacity(state.links.len());
                for (link_idx, entry) in state.links.entries().iter().enumerate() {
                    m.insert(entry.value.collider.into_raw_parts(), link_idx as u32);
                }
                m
            });
            (
                *map.get(&a.into_raw_parts())?,
                *map.get(&b.into_raw_parts())?,
            )
        };
        Some(if ia < ib { (ia, ib) } else { (ib, ia) })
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
        let mut pairs: Vec<(u32, u32)> = Vec::with_capacity(state.contacts.len());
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
        if pairs != state.contacts {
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
    let mut pairs: Vec<(u32, u32)> = Vec::with_capacity(state.sensors.len());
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
    pairs == state.sensors
}
