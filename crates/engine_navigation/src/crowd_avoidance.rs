//! Deterministic RVO / ORCA (Optimal Reciprocal Collision Avoidance) local crowd avoidance.
//!
//! Features:
//! - Deterministic uniform XZ spatial hash grid (`O(N * k)` neighbor lookup) ordered
//!   canonically by `agent.id` so results are bit-identical across runs and permuted
//!   input agent slices.
//! - Multi-level vertical floor isolation (`|a.y - b.y| > max(a.height, b.height) + layer_tolerance`)
//!   so agents on bridges/upper stories never deflect agents walking underneath.
//! - Exact 2D ORCA half-plane construction (`linear_program2` + `linear_program3` infeasible
//!   fallback) using `libm`-only transcendental math.

use serde::{Deserialize, Serialize};
use std::cell::RefCell;

/// Minimum agent count before [`CrowdAvoidanceSolver`] evaluates per-agent ORCA
/// half-planes and LP2/LP3 solves in parallel across [`engine_model::parallel`].
pub const PARALLEL_CROWD_AVOIDANCE_THRESHOLD: usize = 32;
const MAX_TL_WORKSPACE_CAP: usize = 2048;

const RVO_EPSILON: f32 = 1e-5;
const HEAD_ON_SYMMETRY_EPS: f32 = 1e-5;
const RIGHT_HAND_BIAS_RAD: f32 = 0.02;

/// Deterministic mixer for `agent.id` used strictly to break exact multi-agent
/// rotational/mirror deadlocks when active ORCA constraints stall an agent.
#[inline]
fn deterministic_id_unit(id: u64) -> f32 {
    let mut z = id.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    // Map top 24 bits deterministically to [0.0, 1.0).
    ((z >> 40) as f32) * (1.0 / 16_777_216.0)
}

fn default_agent_height() -> f32 {
    1.8
}

/// A crowd agent participating in deterministic RVO / ORCA local avoidance.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CrowdAgent {
    /// Stable unique agent identifier used for canonical deterministic tie-breaking.
    pub id: u64,
    /// Current 3D world position `[x, y, z]`.
    pub position: [f32; 3],
    /// Current 3D world velocity `[vx, vy, vz]`.
    pub velocity: [f32; 3],
    /// Desired 3D velocity `[vx, vy, vz]` toward the agent's next waypoint or goal.
    pub preferred_velocity: [f32; 3],
    /// Horizontal collision radius in metres.
    pub radius: f32,
    /// Maximum horizontal speed in metres per second.
    pub max_speed: f32,
    /// Vertical agent height in metres (default `1.8`).
    #[serde(default = "default_agent_height")]
    pub height: f32,
}

impl Default for CrowdAgent {
    fn default() -> Self {
        Self {
            id: 0,
            position: [0.0, 0.0, 0.0],
            velocity: [0.0, 0.0, 0.0],
            preferred_velocity: [0.0, 0.0, 0.0],
            radius: 0.35,
            max_speed: 3.0,
            height: default_agent_height(),
        }
    }
}

/// Configuration for [`CrowdAvoidanceSolver::step`].
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CrowdAvoidanceConfig {
    /// Horizontal neighbor search radius in metres (default `8.0`).
    pub neighbor_dist: f32,
    /// Maximum number of nearest eligible neighbors considered per agent (default `12`).
    pub max_neighbors: usize,
    /// Time horizon in seconds for collision-free velocity planning (default `2.0`).
    pub time_horizon: f32,
    /// Additional vertical buffer beyond `max(a.height, b.height)` for floor isolation (default `0.5`).
    pub layer_tolerance: f32,
    /// Simulation timestep in seconds used for resolving already-overlapping agents (default `1.0 / 60.0`).
    pub dt: f32,
}

impl Default for CrowdAvoidanceConfig {
    fn default() -> Self {
        Self {
            neighbor_dist: 8.0,
            max_neighbors: 12,
            time_horizon: 2.0,
            layer_tolerance: 0.5,
            dt: 1.0 / 60.0,
        }
    }
}

/// Stateless deterministic RVO / ORCA local crowd avoidance solver.
#[derive(Clone, Copy, Debug, Default)]
pub struct CrowdAvoidanceSolver;

/// Reusable scratch workspace for [`CrowdAvoidanceSolver::step_with_workspace`] and
/// [`CrowdAvoidanceSolver::step_into`], eliminating per-tick heap allocations.
#[derive(Clone, Debug, Default)]
pub struct CrowdAvoidanceWorkspace {
    grid: Vec<(i32, i32, u64, usize)>,
    canonical_indices: Vec<usize>,
    neighbors: Vec<(f32, u64, usize)>,
    orca_lines: Vec<OrcaLine>,
    proj_lines: Vec<OrcaLine>,
}

impl CrowdAvoidanceWorkspace {
    /// Create an empty reusable workspace.
    pub fn new() -> Self {
        Self::default()
    }

    fn cap(&mut self, max_cap: usize) {
        self.grid.clear();
        if self.grid.capacity() > max_cap {
            self.grid.shrink_to(max_cap);
        }
        self.canonical_indices.clear();
        if self.canonical_indices.capacity() > max_cap {
            self.canonical_indices.shrink_to(max_cap);
        }
        self.neighbors.clear();
        if self.neighbors.capacity() > 128 {
            self.neighbors.shrink_to(128);
        }
        self.orca_lines.clear();
        if self.orca_lines.capacity() > 128 {
            self.orca_lines.shrink_to(128);
        }
        self.proj_lines.clear();
        if self.proj_lines.capacity() > 128 {
            self.proj_lines.shrink_to(128);
        }
    }
}

thread_local! {
    static CROWD_AVOIDANCE_TL_WORKSPACE: RefCell<CrowdAvoidanceWorkspace> =
        RefCell::new(CrowdAvoidanceWorkspace::new());
}

#[derive(Clone, Copy, Debug)]
struct Vec2 {
    x: f32,
    z: f32,
}

impl Vec2 {
    #[inline]
    fn new(x: f32, z: f32) -> Self {
        Self {
            x: clean_zero(x),
            z: clean_zero(z),
        }
    }

    #[inline]
    fn add(self, o: Self) -> Self {
        Self::new(self.x + o.x, self.z + o.z)
    }

    #[inline]
    fn sub(self, o: Self) -> Self {
        Self::new(self.x - o.x, self.z - o.z)
    }

    #[inline]
    fn scale(self, s: f32) -> Self {
        Self::new(self.x * s, self.z * s)
    }

    #[inline]
    fn dot(self, o: Self) -> f32 {
        self.x * o.x + self.z * o.z
    }

    #[inline]
    fn det(self, o: Self) -> f32 {
        self.x * o.z - self.z * o.x
    }

    #[inline]
    fn len_sq(self) -> f32 {
        self.dot(self)
    }

    #[inline]
    fn len(self) -> f32 {
        libm::sqrtf(self.len_sq())
    }
}

#[inline]
fn clean_zero(v: f32) -> f32 {
    if v == 0.0 { 0.0 } else { v }
}

/// Directed 2D half-plane line: velocity `v` is feasible iff `det(direction, point - v) <= 0`.
#[derive(Clone, Copy, Debug)]
struct OrcaLine {
    point: Vec2,
    direction: Vec2,
}

fn validate_config_and_fields(
    agents: &[CrowdAgent],
    config: &CrowdAvoidanceConfig,
) -> Result<(), String> {
    if !config.neighbor_dist.is_finite() || config.neighbor_dist <= 0.0 {
        return Err("CrowdAvoidanceConfig.neighbor_dist must be finite and > 0".into());
    }
    if !config.time_horizon.is_finite() || config.time_horizon <= 0.0 {
        return Err("CrowdAvoidanceConfig.time_horizon must be finite and > 0".into());
    }
    if !config.layer_tolerance.is_finite() || config.layer_tolerance < 0.0 {
        return Err("CrowdAvoidanceConfig.layer_tolerance must be finite and >= 0".into());
    }
    if !config.dt.is_finite() || config.dt <= 0.0 {
        return Err("CrowdAvoidanceConfig.dt must be finite and > 0".into());
    }

    for (idx, a) in agents.iter().enumerate() {
        if !a.position.iter().all(|v| v.is_finite())
            || !a.velocity.iter().all(|v| v.is_finite())
            || !a.preferred_velocity.iter().all(|v| v.is_finite())
        {
            return Err(format!(
                "CrowdAgent {} (index {idx}) contains non-finite vector components",
                a.id
            ));
        }
        if !a.radius.is_finite() || a.radius <= 0.0 {
            return Err(format!("CrowdAgent {} radius must be finite and > 0", a.id));
        }
        if !a.max_speed.is_finite() || a.max_speed < 0.0 {
            return Err(format!(
                "CrowdAgent {} max_speed must be finite and >= 0",
                a.id
            ));
        }
        if !a.height.is_finite() || a.height <= 0.0 {
            return Err(format!("CrowdAgent {} height must be finite and > 0", a.id));
        }
    }
    Ok(())
}

#[inline]
fn cell_coord(value: f32, inv_cell_size: f32) -> i32 {
    let scaled = libm::floorf(value * inv_cell_size);
    scaled.clamp(-1_000_000_000.0, 1_000_000_000.0) as i32
}

/// Rotate a 2D vector by `angle_rad` using `libm`.
#[inline]
fn rotate_2d(v: Vec2, angle_rad: f32) -> Vec2 {
    let c = libm::cosf(angle_rad);
    let s = libm::sinf(angle_rad);
    Vec2::new(v.x * c - v.z * s, v.x * s + v.z * c)
}

/// Construct the 2D ORCA half-plane for agent `a` with respect to neighbor `b`.
fn build_orca_line(a: &CrowdAgent, b: &CrowdAgent, config: &CrowdAvoidanceConfig) -> OrcaLine {
    let rel_pos = Vec2::new(b.position[0] - a.position[0], b.position[2] - a.position[2]);
    let vel_a = Vec2::new(a.velocity[0], a.velocity[2]);
    let vel_b = Vec2::new(b.velocity[0], b.velocity[2]);
    let rel_vel = vel_a.sub(vel_b);

    let dist_sq = rel_pos.len_sq();
    let combined_radius = a.radius + b.radius;
    let combined_radius_sq = combined_radius * combined_radius;

    let inv_time_horizon = 1.0 / config.time_horizon;

    let (direction, u) = if dist_sq > combined_radius_sq {
        // No current overlap.
        let w = rel_vel.sub(rel_pos.scale(inv_time_horizon));
        let w_len_sq = w.len_sq();
        let dot_product1 = w.dot(rel_pos);

        if dot_product1 < 0.0 && dot_product1 * dot_product1 > combined_radius_sq * w_len_sq {
            // Project onto the cut-off circle.
            let w_len = libm::sqrtf(w_len_sq);
            let mut unit_w = if w_len > RVO_EPSILON {
                w.scale(1.0 / w_len)
            } else {
                let d = libm::sqrtf(dist_sq);
                Vec2::new(-rel_pos.x / d, -rel_pos.z / d)
            };
            // Break exact 180-degree head-on equilibrium on the cut-off circle with a tiny
            // deterministic right-hand passing tilt so opposing agents smoothly sidestep.
            if rel_pos.det(w).abs() <= HEAD_ON_SYMMETRY_EPS * libm::sqrtf(dist_sq) * (w_len + 1.0) {
                unit_w = rotate_2d(unit_w, -RIGHT_HAND_BIAS_RAD);
            }
            let dir = Vec2::new(unit_w.z, -unit_w.x);
            let u_vec = unit_w.scale(combined_radius * inv_time_horizon - w_len);
            (dir, u_vec)
        } else {
            // Project onto left or right leg of the velocity obstacle cone.
            let leg = libm::sqrtf((dist_sq - combined_radius_sq).max(0.0));
            let dir = if rel_pos.det(w) > 0.0 {
                // Left leg.
                Vec2::new(
                    rel_pos.x * leg - rel_pos.z * combined_radius,
                    rel_pos.x * combined_radius + rel_pos.z * leg,
                )
                .scale(1.0 / dist_sq)
            } else {
                // Right leg (also selected on exact collinear symmetry -> natural right-hand pass).
                Vec2::new(
                    rel_pos.x * leg + rel_pos.z * combined_radius,
                    -rel_pos.x * combined_radius + rel_pos.z * leg,
                )
                .scale(-1.0 / dist_sq)
            };
            let dot_product2 = rel_vel.dot(dir);
            let u_vec = dir.scale(dot_product2).sub(rel_vel);
            (dir, u_vec)
        }
    } else {
        // Collision / overlap: resolve within a single timestep `dt`.
        let inv_dt = 1.0 / config.dt;
        let w = rel_vel.sub(rel_pos.scale(inv_dt));
        let w_len = w.len();
        let unit_w = if w_len > RVO_EPSILON {
            w.scale(1.0 / w_len)
        } else if dist_sq > RVO_EPSILON * RVO_EPSILON {
            let d = libm::sqrtf(dist_sq);
            Vec2::new(-rel_pos.x / d, -rel_pos.z / d)
        } else if a.id < b.id {
            Vec2::new(-1.0, 0.0)
        } else {
            Vec2::new(1.0, 0.0)
        };
        let dir = Vec2::new(unit_w.z, -unit_w.x);
        let u_vec = unit_w.scale(combined_radius * inv_dt - w_len);
        (dir, u_vec)
    };

    let point = vel_a.add(u.scale(0.5));
    OrcaLine { point, direction }
}

/// 1D linear program along `lines[line_no]` subject to `lines[0..line_no]` and `|v| <= radius`.
fn linear_program1(
    lines: &[OrcaLine],
    line_no: usize,
    radius: f32,
    opt_vel: Vec2,
    direction_opt: bool,
) -> Option<Vec2> {
    let line = lines[line_no];
    let dot_product = line.point.dot(line.direction);
    let discriminant = dot_product * dot_product + radius * radius - line.point.len_sq();
    if discriminant < 0.0 {
        return None;
    }

    let sqrt_disc = libm::sqrtf(discriminant);
    let mut t_left = -dot_product - sqrt_disc;
    let mut t_right = -dot_product + sqrt_disc;

    for other in &lines[..line_no] {
        let denominator = line.direction.det(other.direction);
        let numerator = other.direction.det(line.point.sub(other.point));
        if denominator.abs() <= RVO_EPSILON {
            if numerator < 0.0 {
                return None;
            }
            continue;
        }
        let t = numerator / denominator;
        if denominator >= 0.0 {
            t_right = t_right.min(t);
        } else {
            t_left = t_left.max(t);
        }
        if t_left > t_right {
            return None;
        }
    }

    let t = if direction_opt {
        if opt_vel.dot(line.direction) > 0.0 {
            t_right
        } else {
            t_left
        }
    } else {
        line.direction
            .dot(opt_vel.sub(line.point))
            .clamp(t_left, t_right)
    };

    Some(line.point.add(line.direction.scale(t)))
}

/// 2D linear program minimizing `|v - opt_vel|` (or maximizing `v . opt_vel` when `direction_opt`)
/// subject to `lines` and `|v| <= radius`. Returns `(first_failed_line, best_velocity)`.
fn linear_program2(
    lines: &[OrcaLine],
    radius: f32,
    opt_vel: Vec2,
    direction_opt: bool,
) -> (usize, Vec2) {
    let mut result = if direction_opt {
        opt_vel.scale(radius)
    } else if opt_vel.len_sq() > radius * radius {
        let l = opt_vel.len();
        if l > RVO_EPSILON {
            opt_vel.scale(radius / l)
        } else {
            Vec2::new(0.0, 0.0)
        }
    } else {
        opt_vel
    };

    for i in 0..lines.len() {
        if lines[i].direction.det(lines[i].point.sub(result)) > 0.0 {
            let temp = result;
            if let Some(next) = linear_program1(lines, i, radius, opt_vel, direction_opt) {
                result = next;
            } else {
                return (i, temp);
            }
        }
    }

    (lines.len(), result)
}

/// 3D-space projection fallback when 2D ORCA constraints are mutually infeasible:
/// minimizes the maximum violation distance across all ORCA half-planes within `|v| <= radius`.
fn linear_program3(
    lines: &[OrcaLine],
    begin_line: usize,
    radius: f32,
    mut result: Vec2,
    proj_lines: &mut Vec<OrcaLine>,
) -> Vec2 {
    let mut distance = 0.0_f32;
    proj_lines.clear();

    for i in begin_line..lines.len() {
        let violation = lines[i].direction.det(lines[i].point.sub(result));
        if violation > distance {
            proj_lines.clear();
            for j in 0..i {
                let determinant = lines[i].direction.det(lines[j].direction);
                let point = if determinant.abs() <= RVO_EPSILON {
                    if lines[i].direction.dot(lines[j].direction) > 0.0 {
                        // Same direction: line j is redundant relative to line i.
                        continue;
                    }
                    // Opposite parallel directions: equal-violation bisector midpoint.
                    lines[i].point.add(lines[j].point).scale(0.5)
                } else {
                    let t =
                        lines[j].direction.det(lines[i].point.sub(lines[j].point)) / determinant;
                    lines[i].point.add(lines[i].direction.scale(t))
                };

                let diff = lines[j].direction.sub(lines[i].direction);
                let diff_len = diff.len();
                if diff_len <= RVO_EPSILON {
                    continue;
                }
                let direction = diff.scale(1.0 / diff_len);
                proj_lines.push(OrcaLine { point, direction });
            }

            let temp = result;
            let opt_dir = Vec2::new(-lines[i].direction.z, lines[i].direction.x);
            let (fail, next) = linear_program2(proj_lines, radius, opt_dir, true);
            if fail == proj_lines.len() {
                result = next;
            } else {
                result = temp;
            }
            distance = lines[i].direction.det(lines[i].point.sub(result));
        }
    }

    result
}

#[allow(clippy::too_many_arguments)]
fn solve_single_agent(
    agent_idx: usize,
    agents: &[CrowdAgent],
    grid: &[(i32, i32, u64, usize)],
    config: &CrowdAvoidanceConfig,
    inv_cell_size: f32,
    neighbor_dist_sq: f32,
    neighbors: &mut Vec<(f32, u64, usize)>,
    orca_lines: &mut Vec<OrcaLine>,
    proj_lines: &mut Vec<OrcaLine>,
) -> [f32; 3] {
    let a = &agents[agent_idx];
    let cx = cell_coord(a.position[0], inv_cell_size);
    let cz = cell_coord(a.position[2], inv_cell_size);

    neighbors.clear();
    if config.max_neighbors > 0 {
        for dx in -1..=1 {
            for dz in -1..=1 {
                let target = (cx + dx, cz + dz);
                let start = grid.partition_point(|&(gx, gz, _, _)| (gx, gz) < target);
                for &(gx, gz, nb_id, nb_idx) in &grid[start..] {
                    if (gx, gz) != target {
                        break;
                    }
                    if nb_idx == agent_idx {
                        continue;
                    }
                    let b = &agents[nb_idx];
                    // Vertical floor isolation: ignore agents on other stories/bridges.
                    let vertical_sep = (a.position[1] - b.position[1]).abs();
                    let vertical_limit = a.height.max(b.height) + config.layer_tolerance;
                    if vertical_sep > vertical_limit {
                        continue;
                    }

                    let d_x = b.position[0] - a.position[0];
                    let d_z = b.position[2] - a.position[2];
                    let dist_sq = d_x * d_x + d_z * d_z;
                    if dist_sq > neighbor_dist_sq {
                        continue;
                    }
                    neighbors.push((dist_sq, nb_id, nb_idx));
                }
            }
        }

        neighbors.sort_by(|lhs, rhs| lhs.0.total_cmp(&rhs.0).then_with(|| lhs.1.cmp(&rhs.1)));
        neighbors.truncate(config.max_neighbors);
    }

    let pref_xz = Vec2::new(a.preferred_velocity[0], a.preferred_velocity[2]);
    let clamped_pref = if pref_xz.len_sq() > a.max_speed * a.max_speed {
        let l = pref_xz.len();
        if l > RVO_EPSILON {
            pref_xz.scale(a.max_speed / l)
        } else {
            Vec2::new(0.0, 0.0)
        }
    } else {
        pref_xz
    };
    let new_xz = if neighbors.is_empty() {
        clamped_pref
    } else {
        orca_lines.clear();
        for &(_, _, nb_idx) in neighbors.iter() {
            orca_lines.push(build_orca_line(a, &agents[nb_idx], config));
        }
        let constrained = orca_lines
            .iter()
            .any(|line| line.direction.det(line.point.sub(clamped_pref)) > 0.0);
        if !constrained {
            clamped_pref
        } else {
            // Apply a tiny deterministic right-hand passing preference (plus a sub-percent
            // `agent.id`-keyed tie-break) to the LP objective only when avoidance is active,
            // breaking exact multi-agent rotational symmetry (e.g. symmetric circle swaps)
            // without altering the exact ORCA safety half-planes.
            let mut solve_for_opt = |opt: Vec2| {
                let (line_fail, candidate) = linear_program2(orca_lines, a.max_speed, opt, false);
                if line_fail < orca_lines.len() {
                    linear_program3(orca_lines, line_fail, a.max_speed, candidate, proj_lines)
                } else {
                    candidate
                }
            };
            let u = deterministic_id_unit(a.id);
            let base_angle = RIGHT_HAND_BIAS_RAD + (u - 0.5) * 0.08;
            let base_scale = 0.92 + u * 0.08;
            let mut best = solve_for_opt(rotate_2d(pref_xz.scale(base_scale), base_angle));
            // If symmetric congestion stalls progress, try a stronger right-hand
            // passing objective under the exact same ORCA half-plane constraints.
            let pref_len_sq = clamped_pref.len_sq();
            if pref_len_sq > 1e-4 && best.len_sq() < 0.25 * pref_len_sq {
                let escape_angle = 0.35 + u * 0.55;
                let escape_scale = 0.65 + u * 0.35;
                let escape = solve_for_opt(rotate_2d(pref_xz.scale(escape_scale), escape_angle));
                if escape.len_sq() > best.len_sq() && escape.dot(clamped_pref) >= -0.1 {
                    best = escape;
                }
            }
            best
        }
    };

    // Preserve vertical velocity proportionally on sloped surfaces; identically 0 on flat ground.
    let pref_y = clean_zero(a.preferred_velocity[1]);
    let new_y = if pref_y == 0.0 {
        0.0
    } else {
        let pref_horiz = pref_xz.len();
        let scale = if pref_horiz > RVO_EPSILON {
            (new_xz.len() / pref_horiz).clamp(0.0, 1.0)
        } else {
            1.0
        };
        clean_zero(pref_y * scale)
    };

    // Final defensive clamp to max_speed in XZ.
    let final_xz = if new_xz.len_sq() > a.max_speed * a.max_speed + 1e-6 {
        let l = new_xz.len();
        if l > RVO_EPSILON {
            new_xz.scale(a.max_speed / l)
        } else {
            Vec2::new(0.0, 0.0)
        }
    } else {
        new_xz
    };

    [clean_zero(final_xz.x), new_y, clean_zero(final_xz.z)]
}

fn prepare_workspace(
    agents: &[CrowdAgent],
    config: &CrowdAvoidanceConfig,
    workspace: &mut CrowdAvoidanceWorkspace,
) -> Result<(f32, f32), String> {
    validate_config_and_fields(agents, config)?;
    workspace.canonical_indices.clear();
    workspace.grid.clear();
    if agents.is_empty() {
        return Ok((0.0, 0.0));
    }

    // Build canonical index order by `(agent.id, idx)` and verify duplicate IDs in O(N)
    // without allocating a per-tick `BTreeSet<u64>`.
    workspace.canonical_indices.extend(0..agents.len());
    workspace
        .canonical_indices
        .sort_unstable_by_key(|&idx| (agents[idx].id, idx));
    for pair in workspace.canonical_indices.windows(2) {
        let id = agents[pair[0]].id;
        if id == agents[pair[1]].id {
            return Err(format!("Duplicate CrowdAgent id {id}"));
        }
    }

    let inv_cell_size = 1.0 / config.neighbor_dist;
    let neighbor_dist_sq = config.neighbor_dist * config.neighbor_dist;

    // Build flat deterministic spatial hash grid sorted by (cell_x, cell_z, agent.id).
    workspace.grid.reserve(agents.len());
    for (idx, agent) in agents.iter().enumerate() {
        let cx = cell_coord(agent.position[0], inv_cell_size);
        let cz = cell_coord(agent.position[2], inv_cell_size);
        workspace.grid.push((cx, cz, agent.id, idx));
    }
    workspace
        .grid
        .sort_unstable_by_key(|&(cx, cz, id, _)| (cx, cz, id));
    Ok((inv_cell_size, neighbor_dist_sq))
}

impl CrowdAvoidanceSolver {
    /// Compute collision-free new 3D velocities for every agent in `agents`.
    ///
    /// The returned vector has the same length and ordering as `agents`, while internal
    /// spatial hashing and neighbor ordering are canonicalized by `agent.id` so the velocity
    /// computed for each agent ID is bit-identical across runs, worker counts, and input
    /// slice permutations.
    pub fn step(
        agents: &[CrowdAgent],
        config: &CrowdAvoidanceConfig,
    ) -> Result<Vec<[f32; 3]>, String> {
        let mut ws = CROWD_AVOIDANCE_TL_WORKSPACE
            .try_with(|cell| {
                cell.try_borrow_mut()
                    .map(|mut slot| std::mem::take(&mut *slot))
                    .unwrap_or_default()
            })
            .unwrap_or_default();
        let result = Self::step_with_workspace(agents, config, &mut ws);
        ws.cap(MAX_TL_WORKSPACE_CAP);
        let _ = CROWD_AVOIDANCE_TL_WORKSPACE.try_with(|cell| {
            if let Ok(mut slot) = cell.try_borrow_mut() {
                *slot = ws;
            }
        });
        result
    }

    /// Compute collision-free new 3D velocities using a caller-owned reusable
    /// [`CrowdAvoidanceWorkspace`].
    pub fn step_with_workspace(
        agents: &[CrowdAgent],
        config: &CrowdAvoidanceConfig,
        workspace: &mut CrowdAvoidanceWorkspace,
    ) -> Result<Vec<[f32; 3]>, String> {
        let mut output = Vec::with_capacity(agents.len());
        Self::step_into(agents, config, workspace, &mut output)?;
        Ok(output)
    }

    /// Compute collision-free new 3D velocities directly into `output` using a reusable
    /// [`CrowdAvoidanceWorkspace`], parallelizing per-agent ORCA solves via
    /// [`engine_model::parallel`] when `agents.len() >= PARALLEL_CROWD_AVOIDANCE_THRESHOLD`.
    pub fn step_into(
        agents: &[CrowdAgent],
        config: &CrowdAvoidanceConfig,
        workspace: &mut CrowdAvoidanceWorkspace,
        output: &mut Vec<[f32; 3]>,
    ) -> Result<(), String> {
        let (inv_cell_size, neighbor_dist_sq) = prepare_workspace(agents, config, workspace)?;
        output.clear();
        if agents.is_empty() {
            return Ok(());
        }
        output.resize(agents.len(), [0.0_f32; 3]);

        let workers = engine_model::parallel::worker_count();
        if agents.len() >= PARALLEL_CROWD_AVOIDANCE_THRESHOLD && workers > 1 {
            let grid = workspace.grid.as_slice();
            let min_chunk = (agents.len() / workers).max(4);
            let scratch_cap = config.max_neighbors.min(64);
            engine_model::parallel::for_each_chunk_mut(output, min_chunk, |offset, chunk| {
                let mut neighbors = Vec::with_capacity(scratch_cap);
                let mut orca_lines = Vec::with_capacity(scratch_cap);
                let mut proj_lines = Vec::with_capacity(scratch_cap);
                for (local_i, slot) in chunk.iter_mut().enumerate() {
                    *slot = solve_single_agent(
                        offset + local_i,
                        agents,
                        grid,
                        config,
                        inv_cell_size,
                        neighbor_dist_sq,
                        &mut neighbors,
                        &mut orca_lines,
                        &mut proj_lines,
                    );
                }
            });
        } else {
            let grid = workspace.grid.as_slice();
            for &agent_idx in &workspace.canonical_indices {
                output[agent_idx] = solve_single_agent(
                    agent_idx,
                    agents,
                    grid,
                    config,
                    inv_cell_size,
                    neighbor_dist_sq,
                    &mut workspace.neighbors,
                    &mut workspace.orca_lines,
                    &mut workspace.proj_lines,
                );
            }
        }

        Ok(())
    }

    #[cfg(test)]
    fn step_sequential_reference(
        agents: &[CrowdAgent],
        config: &CrowdAvoidanceConfig,
        workspace: &mut CrowdAvoidanceWorkspace,
    ) -> Result<Vec<[f32; 3]>, String> {
        let (inv_cell_size, neighbor_dist_sq) = prepare_workspace(agents, config, workspace)?;
        if agents.is_empty() {
            return Ok(Vec::new());
        }
        let mut output = vec![[0.0_f32; 3]; agents.len()];
        let grid = workspace.grid.as_slice();
        for &agent_idx in &workspace.canonical_indices {
            output[agent_idx] = solve_single_agent(
                agent_idx,
                agents,
                grid,
                config,
                inv_cell_size,
                neighbor_dist_sq,
                &mut workspace.neighbors,
                &mut workspace.orca_lines,
                &mut workspace.proj_lines,
            );
        }
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compute_preferred_vel(pos: [f32; 3], goal: [f32; 3], max_speed: f32) -> [f32; 3] {
        let dx = goal[0] - pos[0];
        let dz = goal[2] - pos[2];
        let dist = libm::sqrtf(dx * dx + dz * dz);
        if dist <= 0.05 {
            return [0.0, 0.0, 0.0];
        }
        let speed = max_speed.min(dist * 2.0);
        [dx / dist * speed, 0.0, dz / dist * speed]
    }

    #[test]
    fn head_on_two_agent_swap_resolves_smoothly_with_zero_overlap() {
        let config = CrowdAvoidanceConfig {
            neighbor_dist: 8.0,
            max_neighbors: 12,
            time_horizon: 2.0,
            layer_tolerance: 0.5,
            dt: 1.0 / 60.0,
        };
        let goals = [[5.0, 0.0, 0.0], [-5.0, 0.0, 0.0]];
        let mut agents = vec![
            CrowdAgent {
                id: 1,
                position: [-5.0, 0.0, 0.0],
                velocity: [2.0, 0.0, 0.0],
                preferred_velocity: [2.0, 0.0, 0.0],
                radius: 0.5,
                max_speed: 2.0,
                height: 1.8,
            },
            CrowdAgent {
                id: 2,
                position: [5.0, 0.0, 0.0],
                velocity: [-2.0, 0.0, 0.0],
                preferred_velocity: [-2.0, 0.0, 0.0],
                radius: 0.5,
                max_speed: 2.0,
                height: 1.8,
            },
        ];

        let mut min_dist = f32::INFINITY;
        for _ in 0..600 {
            for (agent, goal) in agents.iter_mut().zip(goals.iter()) {
                agent.preferred_velocity =
                    compute_preferred_vel(agent.position, *goal, agent.max_speed);
            }
            let new_vels = CrowdAvoidanceSolver::step(&agents, &config).unwrap();
            for (agent, vel) in agents.iter_mut().zip(new_vels.iter()) {
                agent.velocity = *vel;
                agent.position[0] += vel[0] * config.dt;
                agent.position[2] += vel[2] * config.dt;
            }
            let dx = agents[0].position[0] - agents[1].position[0];
            let dz = agents[0].position[2] - agents[1].position[2];
            let dist = libm::sqrtf(dx * dx + dz * dz);
            min_dist = min_dist.min(dist);
        }

        // Combined radius is 1.0 m: zero overlap must be maintained throughout the swap.
        assert!(
            min_dist >= 0.99,
            "Head-on agents overlapped: min_dist = {min_dist}"
        );
        for (agent, goal) in agents.iter().zip(goals.iter()) {
            let dx = agent.position[0] - goal[0];
            let dz = agent.position[2] - goal[2];
            let err = libm::sqrtf(dx * dx + dz * dz);
            assert!(
                err < 0.25,
                "Agent {} did not reach goal: err = {err}, pos = {:?}",
                agent.id,
                agent.position
            );
        }
    }

    #[test]
    fn circle_swap_32_agents_converges_without_overlap() {
        let n = 32usize;
        let circle_radius = 12.0_f32;
        let agent_radius = 0.4_f32;
        let max_speed = 2.0_f32;
        let config = CrowdAvoidanceConfig {
            neighbor_dist: 8.0,
            max_neighbors: 12,
            time_horizon: 2.5,
            layer_tolerance: 0.5,
            dt: 1.0 / 30.0,
        };

        let mut agents = Vec::with_capacity(n);
        let mut goals = Vec::with_capacity(n);
        for i in 0..n {
            let angle = (i as f32) * (2.0 * core::f32::consts::PI) / (n as f32);
            let x = circle_radius * libm::cosf(angle);
            let z = circle_radius * libm::sinf(angle);
            agents.push(CrowdAgent {
                id: (i as u64) + 100,
                position: [x, 0.0, z],
                velocity: [0.0, 0.0, 0.0],
                preferred_velocity: [0.0, 0.0, 0.0],
                radius: agent_radius,
                max_speed,
                height: 1.8,
            });
            goals.push([-x, 0.0, -z]);
        }

        let mut min_pair_dist = f32::INFINITY;
        for _ in 0..900 {
            for (agent, goal) in agents.iter_mut().zip(goals.iter()) {
                agent.preferred_velocity =
                    compute_preferred_vel(agent.position, *goal, agent.max_speed);
            }
            let new_vels = CrowdAvoidanceSolver::step(&agents, &config).unwrap();
            for (agent, vel) in agents.iter_mut().zip(new_vels.iter()) {
                agent.velocity = *vel;
                agent.position[0] += vel[0] * config.dt;
                agent.position[2] += vel[2] * config.dt;
            }
            for i in 0..n {
                for j in (i + 1)..n {
                    let dx = agents[i].position[0] - agents[j].position[0];
                    let dz = agents[i].position[2] - agents[j].position[2];
                    let d = libm::sqrtf(dx * dx + dz * dz);
                    min_pair_dist = min_pair_dist.min(d);
                }
            }
        }

        // Combined radius is 0.8 m; verify separation is preserved across the dense 32-agent crossing.
        assert!(
            min_pair_dist >= 2.0 * agent_radius - 0.05,
            "32-agent circle swap violated minimum pairwise separation: {min_pair_dist}"
        );
        for (agent, goal) in agents.iter().zip(goals.iter()) {
            let dx = agent.position[0] - goal[0];
            let dz = agent.position[2] - goal[2];
            let err = libm::sqrtf(dx * dx + dz * dz);
            assert!(
                err < 0.5,
                "Agent {} failed to converge to opposite goal: err = {err}",
                agent.id
            );
        }
    }

    #[test]
    fn bridge_vs_underpass_vertical_isolation_prevents_deflection() {
        let config = CrowdAvoidanceConfig::default();
        let agents = vec![
            CrowdAgent {
                id: 10,
                position: [0.0, 0.0, 0.0],
                velocity: [2.0, 0.0, 0.0],
                preferred_velocity: [2.0, 0.0, 0.0],
                radius: 0.5,
                max_speed: 2.0,
                height: 1.8,
            },
            CrowdAgent {
                id: 20,
                position: [0.0, 3.0, 0.0],
                velocity: [-2.0, 0.0, 0.0],
                preferred_velocity: [-2.0, 0.0, 0.0],
                radius: 0.5,
                max_speed: 2.0,
                height: 1.8,
            },
        ];

        let new_vels = CrowdAvoidanceSolver::step(&agents, &config).unwrap();
        assert_eq!(new_vels[0], [2.0, 0.0, 0.0]);
        assert_eq!(new_vels[1], [-2.0, 0.0, 0.0]);
    }

    #[test]
    fn stress_256_agents_bit_identical_across_runs_and_permutations() {
        let n = 256usize;
        let config = CrowdAvoidanceConfig::default();
        let mut agents = Vec::with_capacity(n);

        // Place 256 agents in a dense multi-floor 16x16 grid with cross-cutting preferred velocities.
        for i in 0..n {
            let gx = (i % 16) as f32 * 1.5;
            let gz = (i / 16) as f32 * 1.5;
            let floor_y = if i % 4 == 0 { 3.5 } else { 0.0 };
            let angle = (i as f32) * 0.73;
            let vx = 2.5 * libm::cosf(angle);
            let vz = 2.5 * libm::sinf(angle);
            agents.push(CrowdAgent {
                id: (i as u64 + 1) * 37,
                position: [gx, floor_y, gz],
                velocity: [vx * 0.5, 0.0, vz * 0.5],
                preferred_velocity: [vx, 0.0, vz],
                radius: 0.4,
                max_speed: 3.0,
                height: 1.8,
            });
        }

        let baseline = CrowdAvoidanceSolver::step(&agents, &config).unwrap();
        let repeat = CrowdAvoidanceSolver::step(&agents, &config).unwrap();
        assert_eq!(baseline.len(), n);
        for (a, b) in baseline.iter().zip(repeat.iter()) {
            assert_eq!(
                [a[0].to_bits(), a[1].to_bits(), a[2].to_bits()],
                [b[0].to_bits(), b[1].to_bits(), b[2].to_bits()]
            );
            let speed = libm::sqrtf(a[0] * a[0] + a[2] * a[2]);
            assert!(speed <= 3.0 + 1e-4, "velocity exceeded max_speed: {speed}");
        }

        // Permute input order deterministically and verify every agent ID gets bit-identical output.
        let mut permuted: Vec<(usize, CrowdAgent)> = agents.into_iter().enumerate().collect();
        let mut seed: u64 = 0xDEAD_BEEF_9876_5432;
        for i in (1..permuted.len()).rev() {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let j = (seed as usize) % (i + 1);
            permuted.swap(i, j);
        }
        let perm_agents: Vec<CrowdAgent> = permuted.iter().map(|(_, a)| *a).collect();
        let perm_out = CrowdAvoidanceSolver::step(&perm_agents, &config).unwrap();

        for ((orig_idx, _), perm_vel) in permuted.iter().zip(perm_out.iter()) {
            let base_vel = baseline[*orig_idx];
            assert_eq!(
                [
                    base_vel[0].to_bits(),
                    base_vel[1].to_bits(),
                    base_vel[2].to_bits()
                ],
                [
                    perm_vel[0].to_bits(),
                    perm_vel[1].to_bits(),
                    perm_vel[2].to_bits()
                ],
                "Velocity bit mismatch for original index {orig_idx}"
            );
        }
    }

    #[test]
    fn rejects_invalid_config_and_duplicate_ids() {
        let bad_cfg = CrowdAvoidanceConfig {
            time_horizon: 0.0,
            ..CrowdAvoidanceConfig::default()
        };
        assert!(CrowdAvoidanceSolver::step(&[], &bad_cfg).is_err());

        let dup_agents = vec![
            CrowdAgent {
                id: 7,
                ..CrowdAgent::default()
            },
            CrowdAgent {
                id: 7,
                position: [2.0, 0.0, 0.0],
                ..CrowdAgent::default()
            },
        ];
        assert!(CrowdAvoidanceSolver::step(&dup_agents, &CrowdAvoidanceConfig::default()).is_err());
    }

    #[test]
    fn parallel_orca_and_reused_workspace_match_sequential_bit_exact() {
        let n = 192usize;
        let config = CrowdAvoidanceConfig {
            neighbor_dist: 6.0,
            max_neighbors: 12,
            time_horizon: 2.0,
            layer_tolerance: 0.5,
            dt: 1.0 / 60.0,
        };
        let mut agents = Vec::with_capacity(n);
        for i in 0..n {
            // Dense overlapping + multi-floor + sloped preferred_velocity to trigger LP2 + LP3.
            let gx = (i % 16) as f32 * 0.85;
            let gz = (i / 16) as f32 * 0.85;
            let floor_y = if i % 5 == 0 { 3.5 } else { 0.0 };
            let angle = (i as f32) * 1.17;
            let vx = 3.0 * libm::cosf(angle);
            let vz = 3.0 * libm::sinf(angle);
            let vy = if i % 7 == 0 { 0.4 } else { 0.0 };
            agents.push(CrowdAgent {
                id: (i as u64 + 1) * 97,
                position: [gx, floor_y, gz],
                velocity: [vx * 0.7, vy * 0.5, vz * 0.7],
                preferred_velocity: [vx, vy, vz],
                radius: 0.45,
                max_speed: 3.0,
                height: 1.8,
            });
        }

        let mut seq_ws = CrowdAvoidanceWorkspace::new();
        let mut par_ws = CrowdAvoidanceWorkspace::new();
        let mut par_out = Vec::new();
        for step in 0..6 {
            let seq =
                CrowdAvoidanceSolver::step_sequential_reference(&agents, &config, &mut seq_ws)
                    .unwrap();
            CrowdAvoidanceSolver::step_into(&agents, &config, &mut par_ws, &mut par_out).unwrap();
            let par_step = CrowdAvoidanceSolver::step(&agents, &config).unwrap();
            assert_eq!(seq.len(), par_out.len());
            for (idx, ((s, p), ps)) in seq.iter().zip(&par_out).zip(&par_step).enumerate() {
                assert_eq!(
                    s.map(f32::to_bits),
                    p.map(f32::to_bits),
                    "parallel workspace mismatch at step {step}, idx {idx}"
                );
                assert_eq!(
                    s.map(f32::to_bits),
                    ps.map(f32::to_bits),
                    "parallel step() mismatch at step {step}, idx {idx}"
                );
            }
            for (a, v) in agents.iter_mut().zip(&par_out) {
                a.velocity = *v;
                a.position[0] += v[0] * config.dt;
                a.position[2] += v[2] * config.dt;
            }
        }
    }
}
