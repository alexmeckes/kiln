//! Deterministic bot input policies (`noop`, `random`, `weighted`, `explore`, `goal_seek`).

use super::cli::{BotPolicyKind, SpatialPlane};
use super::config::{ActionSpec, ResolvedConfig, project_plane};
use super::{DEFAULT_GOAL_INTERACT_RADIUS, DEFAULT_HAZARD_AVOID_RADIUS, DeterministicRng};
use engine_core::{Engine, InputState, Transform};
use std::collections::{BTreeMap, HashMap};

// ---------------------------------------------------------------------------
// Bot Decision Policies
// ---------------------------------------------------------------------------

pub(super) struct BotEpisodeState {
    policy: BotPolicyKind,
    hold_ticks: u32,
    remaining_hold: u32,
    cached_input: InputState,
    last_cell: Option<(i32, i32)>,
}

impl BotEpisodeState {
    pub(super) fn new(policy: BotPolicyKind, hold_ticks: u32) -> Self {
        Self {
            policy,
            hold_ticks: hold_ticks.max(1),
            remaining_hold: 0,
            cached_input: InputState::default(),
            last_cell: None,
        }
    }

    pub(super) fn prepare_input(
        &mut self,
        tick: u32,
        player_spatial: Option<((i32, i32), [f32; 2])>,
        visits: &HashMap<(i32, i32), u32>,
        engine: &Engine,
        config: &ResolvedConfig,
        rng: &mut DeterministicRng,
    ) -> &mut InputState {
        let policy = self.policy;
        if policy == BotPolicyKind::Noop || config.actions.is_empty() {
            if !self.cached_input.actions.is_empty() {
                self.cached_input.actions.clear();
            }
            return &mut self.cached_input;
        }
        // Re-evaluate promptly upon entering a new grid cell for spatial policies.
        if let Some((cell, _)) = player_spatial
            && self.last_cell != Some(cell)
        {
            self.last_cell = Some(cell);
            if matches!(policy, BotPolicyKind::Explore | BotPolicyKind::GoalSeek) {
                self.remaining_hold = 0;
            }
        }

        if self.remaining_hold > 0 {
            self.remaining_hold -= 1;
            return &mut self.cached_input;
        }

        self.cached_input.actions.clear();
        let hold = match policy {
            BotPolicyKind::Noop | BotPolicyKind::Compare => self.hold_ticks,
            BotPolicyKind::Random => {
                fill_random_input(&config.actions, &mut self.cached_input.actions, rng);
                self.hold_ticks
            }
            BotPolicyKind::Weighted => {
                fill_weighted_input(config, &mut self.cached_input.actions, rng, self.hold_ticks)
            }
            BotPolicyKind::Explore => {
                fill_explore_input(
                    player_spatial.map(|(cell, _)| cell),
                    config,
                    visits,
                    &mut self.cached_input.actions,
                    rng,
                );
                self.hold_ticks
            }
            BotPolicyKind::GoalSeek => {
                fill_goal_seek_input(
                    tick,
                    player_spatial,
                    engine,
                    config,
                    visits,
                    &mut self.cached_input.actions,
                    rng,
                );
                self.hold_ticks.clamp(1, 4)
            }
        };
        self.remaining_hold = hold.saturating_sub(1);
        &mut self.cached_input
    }
}

fn fill_random_input(
    actions: &[ActionSpec],
    map: &mut BTreeMap<String, f32>,
    rng: &mut DeterministicRng,
) {
    for action in actions {
        let value = if action.is_bipolar() {
            match rng.gen_range(3) {
                0 => action.minimum,
                1 => action.default,
                _ => action.maximum,
            }
        } else if rng.gen_range(2) == 1 {
            action.maximum
        } else {
            action.default
        };
        if value.abs() > 1e-6 || value != action.default {
            map.insert(action.name.clone(), value);
        }
    }
}

fn fill_weighted_input(
    config: &ResolvedConfig,
    map: &mut BTreeMap<String, f32>,
    rng: &mut DeterministicRng,
    default_hold: u32,
) -> u32 {
    if config.weights.is_empty() {
        fill_random_input(&config.actions, map, rng);
        return default_hold;
    }
    if config.weighted_candidates.is_empty() || config.weighted_total <= 0.0 {
        return default_hold;
    }
    let mut pick = f64::from(rng.next_f32()) * config.weighted_total;
    let mut chosen = &config.weighted_candidates[0];
    for candidate in &config.weighted_candidates {
        if pick < candidate.weight {
            chosen = candidate;
            break;
        }
        pick -= candidate.weight;
    }
    let meta = chosen.action_index.map(|idx| &config.actions[idx]);
    let value = match chosen.value {
        Some(v) => match meta {
            Some(m) => v.clamp(m.minimum, m.maximum),
            None => v,
        },
        None => match meta {
            Some(m) if m.is_bipolar() => {
                if rng.gen_range(2) == 0 {
                    m.minimum
                } else {
                    m.maximum
                }
            }
            Some(m) => m.maximum,
            None => 1.0,
        },
    };
    map.insert(chosen.name.clone(), value);
    chosen.hold_ticks.unwrap_or(default_hold)
}

const COMPASS_8: [(i32, i32); 8] = [
    (1, 0),
    (-1, 0),
    (0, 1),
    (0, -1),
    (1, 1),
    (1, -1),
    (-1, 1),
    (-1, -1),
];

fn fill_explore_input(
    player_cell: Option<(i32, i32)>,
    config: &ResolvedConfig,
    visits: &HashMap<(i32, i32), u32>,
    map: &mut BTreeMap<String, f32>,
    rng: &mut DeterministicRng,
) {
    let Some(cell) = player_cell else {
        fill_random_input(&config.actions, map, rng);
        return;
    };

    let mut best_dir = [1.0f32, 0.0f32];
    let mut best_score = f32::NEG_INFINITY;
    for (dx, dy) in COMPASS_8 {
        let n1 = (cell.0 + dx, cell.1 + dy);
        let n2 = (cell.0 + dx * 2, cell.1 + dy * 2);
        let v1 = visits.get(&n1).copied().unwrap_or(0);
        let v2 = visits.get(&n2).copied().unwrap_or(0);
        let novelty = (if v1 == 0 {
            2.0
        } else {
            1.0 / (1.0 + v1 as f32)
        }) + 0.5
            * (if v2 == 0 {
                1.5
            } else {
                1.0 / (1.0 + v2 as f32)
            });
        let jitter = rng.next_f32() * 0.25;
        let score = novelty + jitter;
        if score > best_score {
            best_score = score;
            let len = ((dx * dx + dy * dy) as f32).sqrt();
            best_dir = [dx as f32 / len, dy as f32 / len];
        }
    }

    steer_vector_into_input(best_dir, config, false, false, map, rng);
    // Periodically trigger secondary actions (jump/dash/interact/attack) to unlock doors/ledges.
    if rng.gen_range(5) == 0 {
        trigger_secondary_action(config, map, rng);
    }
}

fn fill_goal_seek_input(
    tick: u32,
    player_spatial: Option<((i32, i32), [f32; 2])>,
    engine: &Engine,
    config: &ResolvedConfig,
    visits: &HashMap<(i32, i32), u32>,
    map: &mut BTreeMap<String, f32>,
    rng: &mut DeterministicRng,
) {
    let Some((player_cell, player_p)) = player_spatial else {
        fill_random_input(&config.actions, map, rng);
        return;
    };

    let world = engine.world();
    let check_active = world.has_activation_overrides();

    // Find nearest active goal entity (or fallback to unvisited explicit target points).
    let mut nearest_goal: Option<([f32; 2], f32)> = None;
    for gid in &config.goal_entities {
        if check_active && !world.is_entity_active(gid) {
            continue;
        }
        let Some(gtf) = world.get::<Transform>(gid) else {
            continue;
        };
        let gp = project_plane(gtf.translation, config.plane);
        let dx = gp[0] - player_p[0];
        let dy = gp[1] - player_p[1];
        let d = (dx * dx + dy * dy).sqrt();
        if nearest_goal.is_none_or(|(_, best)| d < best) {
            nearest_goal = Some((gp, d));
        }
    }
    if nearest_goal.is_none() {
        for target in &config.reach_targets {
            if target.entity_id.is_none() {
                let tp = project_plane(target.position, config.plane);
                let dx = tp[0] - player_p[0];
                let dy = tp[1] - player_p[1];
                let d = (dx * dx + dy * dy).sqrt();
                if d > target.radius * 0.6 && nearest_goal.is_none_or(|(_, best)| d < best) {
                    nearest_goal = Some((tp, d));
                }
            }
        }
    }

    // Compute attraction + smooth potential-field hazard repulsion with tangential sidestep.
    let mut steer = [0.0f32, 0.0f32];
    let near_goal = if let Some((gp, dist)) = nearest_goal {
        if dist > 1e-4 {
            steer[0] += (gp[0] - player_p[0]) / dist;
            steer[1] += (gp[1] - player_p[1]) / dist;
        }
        dist <= DEFAULT_GOAL_INTERACT_RADIUS
    } else {
        fill_explore_input(Some(player_cell), config, visits, map, rng);
        return;
    };
    let goal_dir = steer;

    let mut near_hazard = false;
    for hid in &config.hazard_entities {
        if check_active && !world.is_entity_active(hid) {
            continue;
        }
        let Some(htf) = world.get::<Transform>(hid) else {
            continue;
        };
        let hp = project_plane(htf.translation, config.plane);
        let dx = player_p[0] - hp[0];
        let dy = player_p[1] - hp[1];
        let dist = (dx * dx + dy * dy).sqrt();
        if dist < DEFAULT_HAZARD_AVOID_RADIUS {
            near_hazard = true;
            let safe_d = dist.max(0.25);
            let away = [dx / safe_d, dy / safe_d];
            let closeness = (1.0 - dist / DEFAULT_HAZARD_AVOID_RADIUS).clamp(0.0, 1.0);
            let repel = closeness * closeness * 3.2 + closeness * 0.6;
            // Choose the perpendicular tangent aligned with the goal to curve around obstacles
            // instead of chattering head-on against the repulsion boundary.
            let tangent_a = [-away[1], away[0]];
            let dot = tangent_a[0] * goal_dir[0] + tangent_a[1] * goal_dir[1];
            let tangent = if dot >= 0.0 {
                tangent_a
            } else {
                [-tangent_a[0], -tangent_a[1]]
            };
            let slide = closeness * 1.1;
            steer[0] += away[0] * repel + tangent[0] * slide;
            steer[1] += away[1] * repel + tangent[1] * slide;
        }
    }

    // Add tiny deterministic tie-break jitter so symmetric obstacles don't deadlock bots.
    steer[0] += (rng.next_f32() - 0.5) * 0.12;
    steer[1] += (rng.next_f32() - 0.5) * 0.12;
    let mag = (steer[0] * steer[0] + steer[1] * steer[1]).sqrt();
    let dir = if mag > 1e-4 {
        [steer[0] / mag, steer[1] / mag]
    } else {
        [1.0, 0.0]
    };

    let want_interact = near_goal && tick.is_multiple_of(2);
    let want_evade = near_hazard && tick.is_multiple_of(3);
    steer_vector_into_input(dir, config, want_interact, want_evade, map, rng);
}

fn steer_vector_into_input(
    dir: [f32; 2],
    config: &ResolvedConfig,
    want_interact: bool,
    want_evade: bool,
    map: &mut BTreeMap<String, f32>,
    rng: &mut DeterministicRng,
) {
    let mut mapped_movement = false;

    for action in &config.actions {
        let name = action.name.as_str();
        match name {
            "move_x" | "aim" | "steer" => {
                let v = dir[0].clamp(action.minimum, action.maximum);
                if v.abs() > 0.05 {
                    map.insert(action.name.clone(), quantize_axis(v));
                }
                mapped_movement = true;
            }
            "move_y" if config.plane == SpatialPlane::Xy => {
                let v = dir[1].clamp(action.minimum, action.maximum);
                if v.abs() > 0.05 {
                    map.insert(action.name.clone(), quantize_axis(v));
                }
                mapped_movement = true;
            }
            "move_z" if config.plane != SpatialPlane::Xy => {
                let v = dir[1].clamp(action.minimum, action.maximum);
                if v.abs() > 0.05 {
                    map.insert(action.name.clone(), quantize_axis(v));
                }
                mapped_movement = true;
            }
            "move_right" | "cursor_right" | "right" => {
                if dir[0] > 0.25 {
                    map.insert(action.name.clone(), action.maximum);
                }
                mapped_movement = true;
            }
            "move_left" | "cursor_left" | "left" => {
                if dir[0] < -0.25 {
                    map.insert(action.name.clone(), action.maximum);
                }
                mapped_movement = true;
            }
            "move_up" | "cursor_up" | "up" | "forward" => {
                // On 2D XY, up is +Y; on 3D XZ, up/forward is -Z (screen north).
                let active = if config.plane == SpatialPlane::Xy {
                    dir[1] > 0.25
                } else {
                    dir[1] < -0.25
                };
                if active {
                    map.insert(action.name.clone(), action.maximum);
                }
                mapped_movement = true;
            }
            "move_down" | "cursor_down" | "down" | "backward" => {
                // On 2D XY, down is -Y; on 3D XZ, down/backward is +Z (screen south).
                let active = if config.plane == SpatialPlane::Xy {
                    dir[1] < -0.25
                } else {
                    dir[1] > 0.25
                };
                if active {
                    map.insert(action.name.clone(), action.maximum);
                }
                mapped_movement = true;
            }
            "interact" | "confirm" | "launch" | "fire" | "use" if want_interact => {
                map.insert(action.name.clone(), action.maximum);
            }
            "dash" | "jump" | "sprint" | "pulse_nova" | "attack" if want_evade => {
                map.insert(action.name.clone(), action.maximum);
            }
            _ => {}
        }
    }

    if !mapped_movement {
        map.clear();
        fill_random_input(&config.actions, map, rng);
    }
}

fn trigger_secondary_action(
    config: &ResolvedConfig,
    map: &mut BTreeMap<String, f32>,
    rng: &mut DeterministicRng,
) {
    let secondaries = &config.secondary_action_indices;
    if secondaries.is_empty() {
        return;
    }
    let chosen = &config.actions[secondaries[rng.gen_range(secondaries.len())]];
    map.insert(chosen.name.clone(), chosen.maximum);
}

#[inline]
fn quantize_axis(v: f32) -> f32 {
    // Clean 1/16th steps keep replays compact and deterministic.
    (v * 16.0).round() / 16.0
}
