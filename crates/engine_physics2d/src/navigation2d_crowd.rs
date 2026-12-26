//! Cooperative local steering from one immutable pre-follow neighbor frame.
use super::*;
use engine_features::PreparedNavigation2d;
use glam::Vec2;
pub const NAVIGATION_CROWD2D: &str = "engine.navigation_crowd2d@1";
/// Minimum active 2D crowd agents before resolving crowd steering in parallel.
pub const PARALLEL_CROWD_THRESHOLD2D: usize = 32;
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationCrowd2d {
    pub neighbor_distance: f32,
    pub horizon_ticks: u32,
    /// Higher values keep preference; lower-priority followers slow before avoidance.
    pub priority: i16,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationNeighbor2d {
    pub entity: String,
    pub position: [f32; 2],
    pub velocity: [f32; 2],
    pub radius: f32,
    pub priority: i16,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationCrowdSample2d {
    pub owner: String,
    pub policy: NavigationCrowd2d,
    pub neighbors: Vec<NavigationNeighbor2d>,
    /// Producer-owned clearance observations for the nine deterministic candidates.
    pub clear: [bool; 9],
}
pub(super) fn policy(p: &NavigationCrowd2d) -> Result<(), String> {
    if !p.neighbor_distance.is_finite()
        || !(0.1..=100.).contains(&p.neighbor_distance)
        || !(1..=120).contains(&p.horizon_ticks)
        || !(-128..=127).contains(&p.priority)
    {
        return Err("Invalid crowd distance, horizon or priority".into());
    }
    Ok(())
}
pub(super) fn register(b: &mut EngineBuilder) -> Result<(), String> {
    b.register_component::<NavigationCrowd2d>(NAVIGATION_CROWD2D,json!({"requires":[NAVIGATION_AGENT2D],"description":"Opt-in deterministic local XY crowd steering. Nine serial velocity candidates use one prior-motion neighbor frame and sampled grid clearance. No deadlock or dense-crowd guarantee.","fields":{"neighbor_distance":"0.1..100 meters","horizon_ticks":"1..120","priority":"-128..127"}}),policy).map(|_| ())
}
pub(super) struct CrowdFrameEntry {
    pub grid: String,
    pub neighbor: NavigationNeighbor2d,
}

#[inline]
fn crowd2d_cell_coord(value: f32, inv_cell_size: f32) -> i32 {
    (value * inv_cell_size)
        .floor()
        .clamp(-1_000_000_000.0, 1_000_000_000.0) as i32
}

/// Deterministic per-tick XY spatial hash over UUID-ordered [`CrowdFrameEntry`] entries.
pub(super) struct CrowdSpatialIndex2d {
    inv_cell_size: f32,
    entries: Vec<(i32, i32, usize)>,
}

impl CrowdSpatialIndex2d {
    pub(super) fn new() -> Self {
        Self {
            inv_cell_size: 1.0,
            entries: Vec::new(),
        }
    }

    pub(super) fn build(&mut self, frame: &[CrowdFrameEntry], max_neighbor_dist: f32) {
        self.entries.clear();
        if frame.is_empty() {
            return;
        }
        let cell_size = max_neighbor_dist.clamp(1.0, 16.0);
        self.inv_cell_size = 1.0 / cell_size;
        self.entries.reserve(frame.len());
        for (idx, entry) in frame.iter().enumerate() {
            let cx = crowd2d_cell_coord(entry.neighbor.position[0], self.inv_cell_size);
            let cy = crowd2d_cell_coord(entry.neighbor.position[1], self.inv_cell_size);
            self.entries.push((cx, cy, idx));
        }
        self.entries.sort_unstable();
    }

    pub(super) fn query_indices(
        &self,
        frame: &[CrowdFrameEntry],
        owner_id: &str,
        grid_id: &str,
        start: [f32; 2],
        limit: f32,
        out_indices: &mut Vec<usize>,
    ) {
        out_indices.clear();
        let start_vec = Vec2::from_array(start);
        let pad = limit * 1.0001 + 1e-4;
        let min_cx = crowd2d_cell_coord(start[0] - pad, self.inv_cell_size);
        let max_cx = crowd2d_cell_coord(start[0] + pad, self.inv_cell_size);
        let min_cy = crowd2d_cell_coord(start[1] - pad, self.inv_cell_size);
        let max_cy = crowd2d_cell_coord(start[1] + pad, self.inv_cell_size);
        let cell_count = (i64::from(max_cx) - i64::from(min_cx) + 1)
            .saturating_mul(i64::from(max_cy) - i64::from(min_cy) + 1);
        if frame.len() <= 8 || cell_count >= frame.len() as i64 {
            for (idx, entry) in frame.iter().enumerate() {
                if entry.neighbor.entity.as_str() == owner_id || entry.grid != grid_id {
                    continue;
                }
                let diff = Vec2::from_array(entry.neighbor.position) - start_vec;
                if diff.x.abs() <= limit && diff.y.abs() <= limit && diff.length() <= limit {
                    out_indices.push(idx);
                }
            }
            return;
        }
        for cx in min_cx..=max_cx {
            for cy in min_cy..=max_cy {
                let start_pos = self
                    .entries
                    .partition_point(|&(gx, gy, _)| (gx, gy) < (cx, cy));
                for &(gx, gy, idx) in &self.entries[start_pos..] {
                    if (gx, gy) != (cx, cy) {
                        break;
                    }
                    let entry = &frame[idx];
                    if entry.neighbor.entity.as_str() == owner_id || entry.grid != grid_id {
                        continue;
                    }
                    let diff = Vec2::from_array(entry.neighbor.position) - start_vec;
                    if diff.x.abs() <= limit && diff.y.abs() <= limit && diff.length() <= limit {
                        out_indices.push(idx);
                    }
                }
            }
        }
        // `frame` is strictly UUID-ordered, so sorting by index restores exact ascending UUID order.
        out_indices.sort_unstable();
    }

    pub(super) fn clear_and_cap(&mut self, max_cap: usize) {
        self.entries.clear();
        if self.entries.capacity() > max_cap {
            self.entries.shrink_to(max_cap);
        }
    }
}

pub(super) fn capture_with_followers_into(
    w: &EngineWorld,
    followers: &[runtime::FollowerSnapshot],
    frame: &mut Vec<CrowdFrameEntry>,
) -> Result<(usize, f32), String> {
    if !w.has_component_type::<NavigationCrowd2d>()
        || w.iter::<NavigationCrowd2d>().next().is_none()
    {
        return Ok((0, 0.0));
    }
    let mut count = 0usize;
    let mut max_neighbor_dist = 0.0_f32;
    for follower in followers {
        if !follower.active {
            continue;
        }
        let a = w.get::<NavigationAgent2d>(&follower.id).unwrap();
        let velocity = w
            .get::<crate::TopDownMotor2d>(&follower.id)
            .and_then(|m| m.receipt.as_ref())
            .map_or([0.; 2], |r| {
                r.applied_translation
                    .map(|v| v * engine_core::TICK_HZ as f32)
            });
        let priority = match w.get::<NavigationCrowd2d>(&follower.id) {
            Some(p) => {
                max_neighbor_dist = max_neighbor_dist.max(p.neighbor_distance);
                p.priority
            }
            None => 0,
        };
        let radius = follower.profile.radius + follower.profile.skin_width;
        if count < frame.len() {
            let slot = &mut frame[count];
            slot.grid.clear();
            slot.grid.push_str(&a.grid);
            slot.neighbor.entity.clear();
            slot.neighbor.entity.push_str(&follower.id);
            slot.neighbor.position = follower.start;
            slot.neighbor.velocity = velocity;
            slot.neighbor.radius = radius;
            slot.neighbor.priority = priority;
        } else {
            frame.push(CrowdFrameEntry {
                grid: a.grid.clone(),
                neighbor: NavigationNeighbor2d {
                    entity: follower.id.clone(),
                    position: follower.start,
                    velocity,
                    radius,
                    priority,
                },
            });
        }
        count += 1;
    }
    if count > 64 {
        return Err("Crowd exceeds64 followers".into());
    }
    Ok((count, max_neighbor_dist))
}
fn collision(
    start: Vec2,
    radius: f32,
    velocity: Vec2,
    n: &NavigationNeighbor2d,
    horizon: f32,
) -> bool {
    let delta = Vec2::from_array(n.position) - start;
    let relative = Vec2::from_array(n.velocity) - velocity;
    // Within the extra avoidance margin, permit separating motion. Treating
    // the t=0 margin overlap as a collision for every candidate would deadlock
    // two nonpenetrating circles at rest. Physics still resolves actual overlap.
    if delta.length_squared() < (radius + n.radius + 0.02).powi(2) && delta.dot(relative) > 0. {
        return false;
    }
    let time = if relative.length_squared() > 1e-10 {
        (-delta.dot(relative) / relative.length_squared()).clamp(0., horizon)
    } else {
        0.
    };
    (delta + relative * time).length_squared() < (radius + n.radius + 0.02).powi(2)
}
fn candidates(
    start: [f32; 2],
    radius: f32,
    desired: [f32; 2],
    s: &NavigationCrowdSample2d,
) -> [Vec2; 9] {
    let mut preferred = Vec2::from_array(desired);
    let horizon = s.policy.horizon_ticks as f32 / engine_core::TICK_HZ as f32;
    if s.neighbors.iter().any(|n| {
        (n.priority > s.policy.priority || (n.priority == s.policy.priority && n.entity < s.owner))
            && collision(Vec2::from_array(start), radius, preferred, n, horizon)
    }) {
        preferred *= 0.5;
    }
    let rotate = |cos: f32, sin: f32| {
        Vec2::new(
            preferred.x * cos - preferred.y * sin,
            preferred.x * sin + preferred.y * cos,
        )
    };
    [
        preferred,
        rotate(0.8660254, -0.5),
        rotate(0.8660254, 0.5),
        rotate(0.5, -0.8660254),
        rotate(0.5, 0.8660254),
        rotate(0., -1.),
        rotate(0., 1.),
        preferred * 0.5,
        Vec2::ZERO,
    ]
}
pub(super) fn resolve(
    start: [f32; 2],
    radius: f32,
    desired: [f32; 2],
    s: &NavigationCrowdSample2d,
) -> Result<[f32; 2], String> {
    policy(&s.policy)?;
    if !validation::canonical_id(&s.owner)
        || s.neighbors.len() > 63
        || s.neighbors.windows(2).any(|p| p[0].entity >= p[1].entity)
    {
        return Err("Invalid ordered crowd sample".into());
    }
    for n in &s.neighbors {
        if !validation::canonical_id(&n.entity)
            || n.entity == s.owner
            || !n.radius.is_finite()
            || !(0.001..=1000.).contains(&n.radius)
            || n.position
                .iter()
                .any(|v| !v.is_finite() || v.abs() > 100000.)
            || n.velocity.iter().any(|v| !v.is_finite() || v.abs() > 200.)
            || !(-128..=127).contains(&n.priority)
            || (Vec2::from_array(n.position) - Vec2::from_array(start)).length()
                > s.policy.neighbor_distance + 0.001
        {
            return Err("Invalid bounded crowd neighbor".into());
        }
    }
    let horizon = s.policy.horizon_ticks as f32 / engine_core::TICK_HZ as f32;
    for (i, v) in candidates(start, radius, desired, s).iter().enumerate() {
        if s.clear[i]
            && !s
                .neighbors
                .iter()
                .any(|n| collision(Vec2::from_array(start), radius, *v, n, horizon))
        {
            return Ok(v.to_array());
        }
    }
    Ok([0.; 2])
}
pub(super) struct CrowdSampleInput<'a> {
    pub(super) id: &'a str,
    pub(super) start: [f32; 2],
    pub(super) profile: NavigationProfile2d,
    pub(super) desired: [f32; 2],
    pub(super) grid: &'a PreparedNavigation2d,
    pub(super) frame: &'a [CrowdFrameEntry],
    pub(super) spatial: &'a CrowdSpatialIndex2d,
}

pub(super) fn sample_into(
    w: &EngineWorld,
    input: &CrowdSampleInput<'_>,
    cand_indices: &mut Vec<usize>,
    reusable: Option<NavigationCrowdSample2d>,
) -> Result<Option<NavigationCrowdSample2d>, String> {
    let CrowdSampleInput {
        id,
        start,
        profile,
        desired,
        grid,
        frame,
        spatial,
    } = *input;
    if frame.is_empty() {
        return Ok(None);
    }
    let Some(policy) = w.get::<NavigationCrowd2d>(id) else {
        return Ok(None);
    };
    let agent = w.get::<NavigationAgent2d>(id).unwrap();
    let start_vec = Vec2::from_array(start);
    let limit = policy.neighbor_distance;
    let mut s = match reusable {
        Some(mut prev) => {
            if prev.owner != id {
                prev.owner.clear();
                prev.owner.push_str(id);
            }
            prev.policy = policy.clone();
            prev.clear = [false; 9];
            prev
        }
        None => NavigationCrowdSample2d {
            owner: id.into(),
            policy: policy.clone(),
            neighbors: Vec::new(),
            clear: [false; 9],
        },
    };
    spatial.query_indices(frame, id, &agent.grid, start, limit, cand_indices);
    let mut count = 0usize;
    for &idx in cand_indices.iter() {
        let entry = &frame[idx];
        if count < s.neighbors.len() {
            let slot = &mut s.neighbors[count];
            if slot.entity != entry.neighbor.entity {
                slot.entity.clear();
                slot.entity.push_str(&entry.neighbor.entity);
            }
            slot.position = entry.neighbor.position;
            slot.velocity = entry.neighbor.velocity;
            slot.radius = entry.neighbor.radius;
            slot.priority = entry.neighbor.priority;
        } else {
            s.neighbors.push(entry.neighbor.clone());
        }
        count += 1;
    }
    s.neighbors.truncate(count);
    let horizon = 1. / engine_core::TICK_HZ as f32;
    for (i, v) in candidates(start, profile.radius + profile.skin_width, desired, &s)
        .iter()
        .enumerate()
    {
        s.clear[i] = grid.segment_clear(start, (start_vec + *v * horizon).to_array())?;
    }
    Ok(Some(s))
}

/// Resolves a batch of independent 2D crowd steering samples into disjoint output slots.
/// Fans out across the persistent worker pool when `requests.len() >= 32` with bit-exact
/// parity to sequential `resolve` and deterministic first-error priority.
pub fn resolve_crowd_batch2d(
    requests: &[([f32; 2], f32, [f32; 2], NavigationCrowdSample2d)],
) -> Result<Vec<[f32; 2]>, String> {
    if requests.len() < PARALLEL_CROWD_THRESHOLD2D {
        return requests
            .iter()
            .map(|(start, radius, desired, sample)| resolve(*start, *radius, *desired, sample))
            .collect();
    }
    let min_chunk = (requests.len() / crate::parallel::worker_count()).max(4);
    crate::parallel::try_map_indexed(requests.len(), min_chunk, |idx| {
        let (start, radius, desired, sample) = &requests[idx];
        resolve(*start, *radius, *desired, sample)
    })
}

pub(super) struct CrowdEvalInput<'a> {
    pub id: &'a str,
    pub grid_id: &'a str,
    pub policy: NavigationCrowd2d,
    pub start: [f32; 2],
    pub profile: NavigationProfile2d,
    pub desired: [f32; 2],
    pub grid: &'a PreparedNavigation2d,
}

pub(super) fn sample_and_resolve_one(
    input: &CrowdEvalInput<'_>,
    frame: &[CrowdFrameEntry],
    spatial: &CrowdSpatialIndex2d,
    cand_indices: &mut Vec<usize>,
) -> Result<(NavigationCrowdSample2d, [f32; 2]), String> {
    let start_vec = Vec2::from_array(input.start);
    let limit = input.policy.neighbor_distance;
    spatial.query_indices(
        frame,
        input.id,
        input.grid_id,
        input.start,
        limit,
        cand_indices,
    );
    let mut neighbors = Vec::with_capacity(cand_indices.len());
    for &idx in cand_indices.iter() {
        neighbors.push(frame[idx].neighbor.clone());
    }
    let mut s = NavigationCrowdSample2d {
        owner: input.id.into(),
        policy: input.policy.clone(),
        neighbors,
        clear: [false; 9],
    };
    let horizon = 1. / engine_core::TICK_HZ as f32;
    let radius = input.profile.radius + input.profile.skin_width;
    for (i, v) in candidates(input.start, radius, input.desired, &s)
        .iter()
        .enumerate()
    {
        s.clear[i] = input
            .grid
            .segment_clear(input.start, (start_vec + *v * horizon).to_array())?;
    }
    let resolved = resolve(input.start, radius, input.desired, &s)?;
    Ok((s, resolved))
}

pub(super) fn sample_and_resolve_batch(
    inputs: &[CrowdEvalInput<'_>],
    frame: &[CrowdFrameEntry],
    spatial: &CrowdSpatialIndex2d,
) -> Result<Vec<(NavigationCrowdSample2d, [f32; 2])>, String> {
    if inputs.len() < PARALLEL_CROWD_THRESHOLD2D {
        let mut cand_indices = Vec::new();
        return inputs
            .iter()
            .map(|input| sample_and_resolve_one(input, frame, spatial, &mut cand_indices))
            .collect();
    }
    let min_chunk = (inputs.len() / crate::parallel::worker_count()).max(4);
    crate::parallel::try_map_indexed(inputs.len(), min_chunk, |idx| {
        let mut cand_indices = Vec::new();
        sample_and_resolve_one(&inputs[idx], frame, spatial, &mut cand_indices)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_resolve_crowd_batch2d_matches_sequential_bit_exact() {
        let requests: Vec<([f32; 2], f32, [f32; 2], NavigationCrowdSample2d)> = (0..64usize)
            .map(|i| {
                let owner = format!("f1000000-0000-4000-8000-{:012x}", i + 1);
                let start = [(i % 8) as f32 * 2., (i / 8) as f32 * 2.];
                let desired = [
                    if i % 2 == 0 { 2.0 } else { -1.5 },
                    if i % 3 == 0 { 1.0 } else { -0.5 },
                ];
                let neighbors: Vec<NavigationNeighbor2d> = (0..4usize)
                    .map(|j| {
                        let nid = format!("f2000000-0000-4000-8000-{:012x}", j + 1);
                        NavigationNeighbor2d {
                            entity: nid,
                            position: [
                                start[0] + (j as f32 - 1.5) * 0.6,
                                start[1] + ((j % 2) as f32 - 0.5) * 0.5,
                            ],
                            velocity: [-1.0 + j as f32 * 0.4, 0.25],
                            radius: 0.35,
                            priority: (j as i16) - 1,
                        }
                    })
                    .collect();
                let sample = NavigationCrowdSample2d {
                    owner,
                    policy: NavigationCrowd2d {
                        neighbor_distance: 6.0,
                        horizon_ticks: 30,
                        priority: (i % 5) as i16 - 2,
                    },
                    neighbors,
                    clear: [true; 9],
                };
                (start, 0.35, desired, sample)
            })
            .collect();

        let seq: Vec<[f32; 2]> = requests
            .iter()
            .map(|(s, r, d, sample)| resolve(*s, *r, *d, sample).unwrap())
            .collect();
        let par = resolve_crowd_batch2d(&requests).unwrap();
        assert_eq!(seq.len(), par.len());
        for (a, b) in seq.iter().zip(&par) {
            assert_eq!(a.map(f32::to_bits), b.map(f32::to_bits));
        }

        // Deterministic first-error parity when multiple samples are invalid.
        let mut bad = requests;
        bad[11].3.policy.horizon_ticks = 0;
        bad[48].3.neighbors.reverse();
        let seq_err = bad
            .iter()
            .try_for_each(|(s, r, d, sample)| resolve(*s, *r, *d, sample).map(|_| ()))
            .unwrap_err();
        let par_err = resolve_crowd_batch2d(&bad).unwrap_err();
        assert_eq!(seq_err, par_err);
    }

    #[test]
    fn spatial_hash_2d_crowd_neighbors_match_bruteforce_bit_exact() {
        let frame: Vec<CrowdFrameEntry> = (0..64usize)
            .map(|i| CrowdFrameEntry {
                grid: if i % 4 == 0 {
                    "grid-b".into()
                } else {
                    "grid-a".into()
                },
                neighbor: NavigationNeighbor2d {
                    entity: format!("f3000000-0000-4000-8000-{i:012x}"),
                    position: [(i % 8) as f32 * 1.9 - 6.0, (i / 8) as f32 * 1.9 - 6.0],
                    velocity: [(i % 3) as f32 - 1.0, (i % 5) as f32 * 0.25],
                    radius: 0.35,
                    priority: (i % 7) as i16 - 3,
                },
            })
            .collect();
        let mut spatial = CrowdSpatialIndex2d::new();
        spatial.build(&frame, 6.0);
        let mut found = Vec::new();
        for limit in [0.5_f32, 1.9, 3.8, 6.0, 30.0] {
            for entry in &frame {
                spatial.query_indices(
                    &frame,
                    &entry.neighbor.entity,
                    &entry.grid,
                    entry.neighbor.position,
                    limit,
                    &mut found,
                );
                let start_vec = Vec2::from_array(entry.neighbor.position);
                let expected: Vec<usize> = frame
                    .iter()
                    .enumerate()
                    .filter(|(_, other)| {
                        if other.neighbor.entity == entry.neighbor.entity
                            || other.grid != entry.grid
                        {
                            return false;
                        }
                        let diff = Vec2::from_array(other.neighbor.position) - start_vec;
                        diff.x.abs() <= limit && diff.y.abs() <= limit && diff.length() <= limit
                    })
                    .map(|(j, _)| j)
                    .collect();
                assert_eq!(
                    found, expected,
                    "2D spatial hash mismatch for {}, limit={limit}",
                    entry.neighbor.entity
                );
            }
        }
    }
}
