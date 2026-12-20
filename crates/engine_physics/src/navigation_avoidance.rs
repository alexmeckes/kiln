//! Deterministic bounded local steering. Neighbor inputs are sampled together
//! before any agent submits motion; UUID order never becomes movement authority.
use super::*;
use glam::Vec2;
use std::cell::RefCell;

/// Minimum active steering agents before 3D avoidance evaluates candidates in parallel.
pub const PARALLEL_AVOIDANCE_THRESHOLD3D: usize = 32;
const MAX_AVOIDANCE_SCRATCH_CAP: usize = MAX_NAVIGATION_AGENTS;

thread_local! {
    static AVOIDANCE_GEOMETRY_SCRATCH: RefCell<Vec<(Vec2, Vec2, f32)>> =
        const { RefCell::new(Vec::new()) };
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationAvoidance {
    pub neighbor_distance: f32,
    pub horizon_seconds: f32,
    pub margin: f32,
}
impl NavigationAvoidance {
    pub fn validate(&self) -> Result<(), String> {
        if !self.neighbor_distance.is_finite()
            || !(0.1..=100.).contains(&self.neighbor_distance)
            || !self.horizon_seconds.is_finite()
            || !(0.05..=5.).contains(&self.horizon_seconds)
            || !self.margin.is_finite()
            || !(0. ..=2.).contains(&self.margin)
        {
            return Err(
                "Avoidance requires neighbor distance 0.1..100, horizon 0.05..5 and margin 0..2"
                    .into(),
            );
        }
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationNeighbor {
    pub entity: String,
    pub foot: [f32; 3],
    pub radius: f32,
    pub height: f32,
    pub velocity: [f32; 2],
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationSteeringSample {
    pub corridor: engine_features::NavigationBakedRegion,
    pub owner: NavigationNeighbor,
    pub settings: NavigationAvoidance,
    pub neighbors: Vec<NavigationNeighbor>,
}

/// The same completed-frame eligibility rule is used before retaining samples
/// and while replaying them. Omitted agents cannot influence any candidate score.
pub(crate) fn relevant_neighbor(
    owner: &NavigationNeighbor,
    neighbor: &NavigationNeighbor,
    settings: &NavigationAvoidance,
) -> bool {
    if neighbor.foot[1] >= owner.foot[1] + owner.height
        || owner.foot[1] >= neighbor.foot[1] + neighbor.height
    {
        return false;
    }
    let diff =
        Vec2::new(neighbor.foot[0], neighbor.foot[2]) - Vec2::new(owner.foot[0], owner.foot[2]);
    let limit = settings.neighbor_distance;
    diff.x.abs() <= limit && diff.y.abs() <= limit && diff.length() <= limit
}

pub(crate) fn steer(
    preferred: [f32; 3],
    sample: &NavigationSteeringSample,
) -> Result<[f32; 3], String> {
    sample.settings.validate()?;
    let valid = |n: &NavigationNeighbor| {
        canonical_id(&n.entity)
            && finite_point(&n.foot)
            && n.radius.is_finite()
            && (0.001..=1000.).contains(&n.radius)
            && n.height.is_finite()
            && (2. * n.radius..=2000.).contains(&n.height)
            && n.velocity.iter().all(|v| v.is_finite() && v.abs() <= 120.)
    };
    if !valid(&sample.owner)
        || sample.neighbors.len() >= MAX_NAVIGATION_AGENTS
        || sample
            .neighbors
            .iter()
            .any(|n| !valid(n) || n.entity == sample.owner.entity)
        || !sample
            .neighbors
            .windows(2)
            .all(|pair| pair[0].entity < pair[1].entity)
    {
        return Err(
            "Avoidance sample requires bounded distinct UUID-sorted neighbor observations".into(),
        );
    }
    if !(3..=16).contains(&sample.corridor.vertices.len())
        || sample
            .corridor
            .vertices
            .iter()
            .flatten()
            .any(|v| !v.is_finite() || v.abs() > 100000.)
    {
        return Err("Avoidance corridor is invalid".into());
    }
    let mut corridor_edges = [(Vec2::ZERO, Vec2::ZERO, 0.0_f32); 16];
    let edge_count = sample.corridor.vertices.len();
    for (i, a) in sample.corridor.vertices.iter().enumerate() {
        let b = sample.corridor.vertices[(i + 1) % edge_count];
        let a_xz = Vec2::new(a[0], a[2]);
        let edge = Vec2::new(b[0] - a[0], b[2] - a[2]);
        corridor_edges[i] = (a_xz, edge, 0.0001 * edge.length());
    }
    let corridor_edges = &corridor_edges[..edge_count];
    let inside = |p: Vec2| {
        corridor_edges
            .iter()
            .all(|&(a_xz, edge, tol)| edge.perp_dot(p - a_xz) <= tol)
    };
    let velocity = Vec2::new(preferred[0], preferred[2]) * engine_core::TICK_HZ as f32;
    let mut candidates = [Vec2::ZERO; 17];
    // Fixed relative-angle order gives head-on agents the same passing convention.
    // Frozen UUID-sorted observations remove agent iteration order as an input.
    static STEERING_AXES: std::sync::OnceLock<[Vec2; 8]> = std::sync::OnceLock::new();
    let axes = STEERING_AXES.get_or_init(|| {
        [0f32, 0.4, -0.4, 0.8, -0.8, 1.3, -1.3, std::f32::consts::PI].map(Vec2::from_angle)
    });
    for (index, &axis) in axes.iter().enumerate() {
        let (sin, cos) = (axis.y, axis.x);
        let candidate = Vec2::new(
            cos * velocity.x - sin * velocity.y,
            sin * velocity.x + cos * velocity.y,
        );
        candidates[index * 2] = candidate;
        candidates[index * 2 + 1] = candidate * 0.5;
    }
    let origin = Vec2::new(sample.owner.foot[0], sample.owner.foot[2]);
    // Eligibility, relative origin and capsule clearance are invariant across
    // candidates. Reuse a bounded thread-local buffer across calls (both on the
    // main thread and parallel worker threads) to eliminate per-call allocations
    // while keeping UUID accumulation order bit-for-bit identical.
    let mut geometry = AVOIDANCE_GEOMETRY_SCRATCH.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut buf| std::mem::take(&mut *buf))
            .unwrap_or_default()
    });
    geometry.clear();
    for neighbor in &sample.neighbors {
        if relevant_neighbor(&sample.owner, neighbor, &sample.settings) {
            geometry.push((
                Vec2::new(neighbor.foot[0], neighbor.foot[2]) - origin,
                Vec2::from_array(neighbor.velocity),
                sample.owner.radius + neighbor.radius + sample.settings.margin,
            ));
        }
    }
    let mut best = (f32::INFINITY, Vec2::ZERO);
    for candidate in candidates {
        if !inside(origin + candidate / engine_core::TICK_HZ as f32) {
            continue;
        }
        let mut penalty = (candidate - velocity).length_squared();
        for &(offset, neighbor_velocity, required) in &geometry {
            let relative = candidate - neighbor_velocity;
            let time = if relative.length_squared() > 1e-8 {
                (offset.dot(relative) / relative.length_squared())
                    .clamp(0., sample.settings.horizon_seconds)
            } else {
                0.
            };
            let separation = (offset - relative * time).length();
            if separation < required {
                penalty += 10000. + (required - separation) * 10000.;
            }
        }
        if penalty < best.0 {
            best = (penalty, candidate);
        }
    }
    geometry.clear();
    if geometry.capacity() > MAX_AVOIDANCE_SCRATCH_CAP {
        geometry.shrink_to(MAX_AVOIDANCE_SCRATCH_CAP);
    }
    AVOIDANCE_GEOMETRY_SCRATCH.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = geometry;
        }
    });
    Ok([
        best.1.x / engine_core::TICK_HZ as f32,
        0.,
        best.1.y / engine_core::TICK_HZ as f32,
    ])
}

/// Evaluates a batch of independent 3D avoidance samples into disjoint output slots.
/// Fans out across the persistent worker pool when `requests.len() >= 32` with bit-exact
/// parity to sequential `steer` and deterministic ascending first-error priority.
pub fn steer_batch(
    requests: &[([f32; 3], NavigationSteeringSample)],
) -> Result<Vec<[f32; 3]>, String> {
    if requests.len() < PARALLEL_AVOIDANCE_THRESHOLD3D {
        return requests
            .iter()
            .map(|(preferred, sample)| steer(*preferred, sample))
            .collect();
    }
    let min_chunk = (requests.len() / crate::parallel::worker_count()).max(4);
    crate::parallel::try_map_indexed(requests.len(), min_chunk, |idx| {
        let (preferred, sample) = &requests[idx];
        steer(*preferred, sample)
    })
}

pub(crate) fn steer_batch_refs(
    requests: &[([f32; 3], &NavigationSteeringSample)],
) -> Result<Vec<[f32; 3]>, String> {
    if requests.len() < PARALLEL_AVOIDANCE_THRESHOLD3D {
        return requests
            .iter()
            .map(|(preferred, sample)| steer(*preferred, sample))
            .collect();
    }
    let min_chunk = (requests.len() / crate::parallel::worker_count()).max(4);
    crate::parallel::try_map_indexed(requests.len(), min_chunk, |idx| {
        let (preferred, sample) = &requests[idx];
        steer(*preferred, sample)
    })
}

#[cfg(test)]
#[path = "../tests/support/navigation_avoidance_reference.rs"]
mod reference;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pruning_irrelevant_neighbors_preserves_exact_steering_and_boundaries() {
        let owner = NavigationNeighbor {
            entity: "98000000-0000-4000-8000-000000000000".into(),
            foot: [0., 0., 0.],
            radius: 0.4,
            height: 1.8,
            velocity: [1., 0.],
        };
        let settings = NavigationAvoidance {
            neighbor_distance: 3.,
            horizon_seconds: 1.,
            margin: 0.1,
        };
        let neighbors: Vec<_> = [
            [1., 0., 0.],
            [3., 0., 0.],
            [3.001, 0., 0.],
            [1., 1.8, 0.],
            [1., -1.8, 0.],
            [1., 1.799, 0.],
        ]
        .into_iter()
        .enumerate()
        .map(|(i, foot)| NavigationNeighbor {
            entity: format!("98000000-0000-4000-8000-{:012}", i + 1),
            foot,
            velocity: [-1., 0.],
            ..owner.clone()
        })
        .collect();
        let sample = NavigationSteeringSample {
            owner,
            settings,
            neighbors,
            corridor: engine_features::NavigationBakedRegion {
                vertices: vec![
                    [-10., 0., -10.],
                    [-10., 0., 10.],
                    [10., 0., 10.],
                    [10., 0., -10.],
                ],
                normal: [0., 1., 0.],
                slope_degrees: 0.,
                clearance: engine_features::NavigationClearance {
                    radius: 0.5,
                    height: 2.,
                },
            },
        };
        let mut pruned = sample.clone();
        pruned
            .neighbors
            .retain(|n| relevant_neighbor(&sample.owner, n, &sample.settings));
        assert_eq!(pruned.neighbors.len(), 3);
        for preferred in [[0.02, 0., 0.], [0., 0., 0.02], [-0.02, 0., 0.], [0.; 3]] {
            assert_eq!(
                steer(preferred, &sample).unwrap().map(f32::to_bits),
                steer(preferred, &pruned).unwrap().map(f32::to_bits)
            );
        }
    }
    fn stress_sample(count: usize, seed: u32) -> NavigationSteeringSample {
        let mut state = seed + 1;
        let mut next = || {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            (state >> 8) as f32 / 16777216.
        };
        let owner = NavigationNeighbor {
            entity: "98000000-0000-4000-8000-000000000000".into(),
            foot: [if seed.is_multiple_of(2) { 0. } else { 9.99 }, 0., 0.],
            radius: 0.4,
            height: 1.8,
            velocity: [0., 0.],
        };
        NavigationSteeringSample {
            neighbors: (0..count)
                .map(|i| NavigationNeighbor {
                    entity: format!("98000000-0000-4000-8000-{:012x}", i + 1),
                    foot: [
                        owner.foot[0] + next() * 10. - 5.,
                        next() * 4. - 2.,
                        next() * 10. - 5.,
                    ],
                    velocity: [next() * 8. - 4., next() * 8. - 4.],
                    radius: 0.4,
                    height: 1.8,
                })
                .collect(),
            owner,
            settings: NavigationAvoidance {
                neighbor_distance: [0.1, 3., 100.][seed as usize % 3],
                horizon_seconds: [0.05, 1., 5.][seed as usize % 3],
                margin: [0., 0.1, 2.][seed as usize % 3],
            },
            corridor: engine_features::NavigationBakedRegion {
                vertices: vec![
                    [-10., 0., -10.],
                    [-10., 0., 10.],
                    [10., 0., 10.],
                    [10., 0., -10.],
                ],
                normal: [0., 1., 0.],
                slope_degrees: 0.,
                clearance: engine_features::NavigationClearance {
                    radius: 0.5,
                    height: 2.,
                },
            },
        }
    }
    #[test]
    fn candidate_scores_preserve_reference_motion_bits() {
        for count in [0, 1, 8, 32, 64, 127] {
            for seed in 0..64 {
                let sample = stress_sample(count, seed);
                for preferred in [
                    [0.; 3],
                    [0.03, 0., 0.],
                    [-0.03, 0., 0.],
                    [0., 0., 0.03],
                    [0.02, 0., -0.02],
                    [2., 0., 0.],
                ] {
                    assert_eq!(
                        steer(preferred, &sample).unwrap().map(f32::to_bits),
                        reference::steer(preferred, &sample)
                            .unwrap()
                            .map(f32::to_bits),
                        "count={count}, seed={seed}, preferred={preferred:?}"
                    );
                }
            }
        }
    }
    #[test]
    fn invalid_samples_keep_reference_rejections() {
        let sample = stress_sample(8, 1);
        let mut invalid = vec![sample.clone(); 5];
        invalid[0].neighbors.reverse();
        invalid[1].neighbors[0].entity = sample.owner.entity.clone();
        invalid[2].neighbors[0].radius = f32::NAN;
        invalid[3].settings.horizon_seconds = 0.;
        invalid[4].corridor.vertices.clear();
        for sample in invalid {
            let actual = steer([0.03, 0., 0.], &sample);
            assert!(actual.is_err());
            assert_eq!(actual, reference::steer([0.03, 0., 0.], &sample));
        }
    }
    #[test]
    fn parallel_steer_batch_matches_sequential_bit_exact() {
        let requests: Vec<([f32; 3], NavigationSteeringSample)> = (0..64u32)
            .map(|seed| {
                let preferred = match seed % 4 {
                    0 => [0.03, 0., 0.],
                    1 => [-0.03, 0., 0.],
                    2 => [0., 0., 0.03],
                    _ => [0.02, 0., -0.02],
                };
                (preferred, stress_sample(24, seed))
            })
            .collect();
        let seq: Vec<[f32; 3]> = requests
            .iter()
            .map(|(p, s)| steer(*p, s).unwrap())
            .collect();
        let par = steer_batch(&requests).unwrap();
        assert_eq!(seq.len(), par.len());
        for (a, b) in seq.iter().zip(&par) {
            assert_eq!(a.map(f32::to_bits), b.map(f32::to_bits));
        }
        let refs: Vec<([f32; 3], &NavigationSteeringSample)> =
            requests.iter().map(|(p, s)| (*p, s)).collect();
        let par_refs = steer_batch_refs(&refs).unwrap();
        for (a, b) in seq.iter().zip(&par_refs) {
            assert_eq!(a.map(f32::to_bits), b.map(f32::to_bits));
        }

        // Deterministic first-error parity when multiple samples are invalid.
        let mut bad = requests;
        bad[19].1.settings.horizon_seconds = 0.;
        bad[45].1.corridor.vertices.clear();
        let seq_err = bad
            .iter()
            .try_for_each(|(p, s)| steer(*p, s).map(|_| ()))
            .unwrap_err();
        let par_err = steer_batch(&bad).unwrap_err();
        assert_eq!(seq_err, par_err);
    }
    #[test]
    #[ignore = "manual release CPU comparison; no wall-clock assertion on busy hosts"]
    fn steering_paired_benchmark() {
        use std::{hint::black_box, time::Instant};
        let mut cases = Vec::new();
        for count in [0, 8, 32, 64, 127] {
            let samples: Vec<_> = (0..16).map(|seed| stress_sample(count, seed)).collect();
            let mut reference_times = Vec::new();
            let mut optimized_times = Vec::new();
            for trial in 0..13 {
                for optimized in if trial % 2 == 0 {
                    [false, true]
                } else {
                    [true, false]
                } {
                    let start = Instant::now();
                    for _ in 0..64 {
                        for sample in &samples {
                            let result = if optimized {
                                steer(black_box([0.03, 0., 0.01]), black_box(sample))
                            } else {
                                reference::steer(black_box([0.03, 0., 0.01]), black_box(sample))
                            };
                            black_box(result.unwrap());
                        }
                    }
                    if trial > 0 {
                        if optimized {
                            &mut optimized_times
                        } else {
                            &mut reference_times
                        }
                        .push(start.elapsed().as_secs_f64() * 1000.);
                    }
                }
            }
            reference_times.sort_by(f64::total_cmp);
            optimized_times.sort_by(f64::total_cmp);
            cases.push(serde_json::json!({"neighbors":count,"calls_per_trial":1024,"trials":12,"reference_median_ms":reference_times[6],"optimized_median_ms":optimized_times[6],"reference_trials_ms":reference_times,"optimized_trials_ms":optimized_times}));
        }
        println!(
            "{}",
            serde_json::json!({"scope":"isolated release steering, alternating paired trials; includes validation; no full-frame claim","cases":cases})
        );
    }

    #[test]
    fn wave47_avoidance_scratch_preserves_exact_steering_and_bounded_cap() {
        // Warm scratch with a 32-neighbor sample, then verify exact parity and zero growth.
        let sample = stress_sample(32, 7);
        let first = steer([0.03, 0., 0.01], &sample).unwrap();
        let expected = reference::steer([0.03, 0., 0.01], &sample).unwrap();
        assert_eq!(first.map(f32::to_bits), expected.map(f32::to_bits));

        let cap_after_first = AVOIDANCE_GEOMETRY_SCRATCH.with(|cell| cell.borrow().capacity());
        assert!(cap_after_first <= MAX_AVOIDANCE_SCRATCH_CAP);

        for seed in 0..32 {
            let s = stress_sample(32, seed);
            let actual = steer([0.02, 0., -0.02], &s).unwrap();
            let ref_out = reference::steer([0.02, 0., -0.02], &s).unwrap();
            assert_eq!(actual.map(f32::to_bits), ref_out.map(f32::to_bits));
        }

        // Parallel batch steering must match sequential bit-for-bit.
        let batch: Vec<_> = (0..40)
            .map(|seed| ([0.03, 0., 0.01], stress_sample(24, seed)))
            .collect();
        let seq: Vec<_> = batch
            .iter()
            .map(|(p, s)| reference::steer(*p, s).unwrap())
            .collect();
        let par = steer_batch(&batch).unwrap();
        for (a, b) in seq.iter().zip(&par) {
            assert_eq!(a.map(f32::to_bits), b.map(f32::to_bits));
        }

        let cap_final = AVOIDANCE_GEOMETRY_SCRATCH.with(|cell| cell.borrow().capacity());
        assert!(cap_final <= MAX_AVOIDANCE_SCRATCH_CAP);
    }
}
