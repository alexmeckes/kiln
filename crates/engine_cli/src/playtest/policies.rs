//! Deterministic bot input policies (`noop`, `random`, `weighted`, `explore`, `goal_seek`).

use super::cli::{ActionWeightSpec, BotPolicyKind, SpatialPlane};
use super::config::{ActionSpec, ResolvedConfig, project_plane, to_grid_cell};
use super::{DEFAULT_GOAL_INTERACT_RADIUS, DEFAULT_HAZARD_AVOID_RADIUS, DeterministicRng};
use engine_core::{Engine, InputState, Transform};
use std::collections::BTreeMap;

// ---------------------------------------------------------------------------
// Bot Decision Policies
// ---------------------------------------------------------------------------

pub(super) struct BotEpisodeState {
    hold_ticks: u32,
    remaining_hold: u32,
    cached_input: InputState,
    local_visits: BTreeMap<(i32, i32), u32>,
    last_cell: Option<(i32, i32)>,
}

impl BotEpisodeState {
    pub(super) fn new(hold_ticks: u32) -> Self {
        Self {
            hold_ticks: hold_ticks.max(1),
            remaining_hold: 0,
            cached_input: InputState::default(),
            local_visits: BTreeMap::new(),
            last_cell: None,
        }
    }

    pub(super) fn next_input(
        &mut self,
        policy: BotPolicyKind,
        tick: u32,
        engine: &Engine,
        config: &ResolvedConfig,
        rng: &mut DeterministicRng,
    ) -> InputState {
        if policy == BotPolicyKind::Noop || config.actions.is_empty() {
            return InputState::default();
        }
        // Track player cell visits for `explore` and `goal_seek` fallback.
        if let Some(pid) = config.player_entity.as_deref()
            && let Some(tf) = engine.world().get::<Transform>(pid)
        {
            let cell = to_grid_cell(tf.translation, config.plane, config.cell_size);
            *self.local_visits.entry(cell).or_insert(0) += 1;
            if self.last_cell != Some(cell) {
                self.last_cell = Some(cell);
                if matches!(policy, BotPolicyKind::Explore | BotPolicyKind::GoalSeek) {
                    // Re-evaluate promptly upon entering a new grid cell.
                    self.remaining_hold = 0;
                }
            }
        }

        if self.remaining_hold > 0 {
            self.remaining_hold -= 1;
            return self.cached_input.clone();
        }

        let (input, hold) = match policy {
            BotPolicyKind::Noop | BotPolicyKind::Compare => {
                (InputState::default(), self.hold_ticks)
            }
            BotPolicyKind::Random => (sample_random_input(&config.actions, rng), self.hold_ticks),
            BotPolicyKind::Weighted => sample_weighted_input(config, rng, self.hold_ticks),
            BotPolicyKind::Explore => (
                sample_explore_input(engine, config, &self.local_visits, rng),
                self.hold_ticks,
            ),
            BotPolicyKind::GoalSeek => (
                sample_goal_seek_input(tick, engine, config, &self.local_visits, rng),
                self.hold_ticks.clamp(1, 4),
            ),
        };
        self.cached_input = input.clone();
        self.remaining_hold = hold.saturating_sub(1);
        input
    }
}

fn sample_random_input(actions: &[ActionSpec], rng: &mut DeterministicRng) -> InputState {
    let mut map = BTreeMap::new();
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
    InputState {
        actions: map,
        messages: Vec::new(),
    }
}

fn sample_weighted_input(
    config: &ResolvedConfig,
    rng: &mut DeterministicRng,
    default_hold: u32,
) -> (InputState, u32) {
    if config.weights.is_empty() {
        return (sample_random_input(&config.actions, rng), default_hold);
    }
    let mut candidates: Vec<(&str, &ActionWeightSpec, Option<&ActionSpec>)> = Vec::new();
    let mut total_weight = 0.0f64;
    for (name, spec) in &config.weights {
        let w = f64::from(spec.weight());
        if w > 0.0 {
            let meta = config.actions.iter().find(|a| a.name == *name);
            candidates.push((name.as_str(), spec, meta));
            total_weight += w;
        }
    }
    if candidates.is_empty() || total_weight <= 0.0 {
        return (InputState::default(), default_hold);
    }
    let mut pick = f64::from(rng.next_f32()) * total_weight;
    let mut chosen = candidates[0];
    for c in &candidates {
        let w = f64::from(c.1.weight());
        if pick < w {
            chosen = *c;
            break;
        }
        pick -= w;
    }
    let (name, spec, meta) = chosen;
    let value = match spec.value() {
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
    let mut map = BTreeMap::new();
    map.insert(name.to_owned(), value);
    let hold = spec.hold_ticks().unwrap_or(default_hold);
    (
        InputState {
            actions: map,
            messages: Vec::new(),
        },
        hold,
    )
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

fn sample_explore_input(
    engine: &Engine,
    config: &ResolvedConfig,
    visits: &BTreeMap<(i32, i32), u32>,
    rng: &mut DeterministicRng,
) -> InputState {
    let Some(pid) = config.player_entity.as_deref() else {
        return sample_random_input(&config.actions, rng);
    };
    let Some(tf) = engine.world().get::<Transform>(pid) else {
        return sample_random_input(&config.actions, rng);
    };
    let cell = to_grid_cell(tf.translation, config.plane, config.cell_size);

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

    let mut input = steer_vector_to_input(best_dir, config, false, false, rng);
    // Periodically trigger secondary actions (jump/dash/interact/attack) to unlock doors/ledges.
    if rng.gen_range(5) == 0 {
        trigger_secondary_action(&config.actions, &mut input.actions, rng);
    }
    input
}

fn sample_goal_seek_input(
    tick: u32,
    engine: &Engine,
    config: &ResolvedConfig,
    visits: &BTreeMap<(i32, i32), u32>,
    rng: &mut DeterministicRng,
) -> InputState {
    let Some(pid) = config.player_entity.as_deref() else {
        return sample_random_input(&config.actions, rng);
    };
    let Some(player_tf) = engine.world().get::<Transform>(pid) else {
        return sample_random_input(&config.actions, rng);
    };
    let player_p = project_plane(player_tf.translation, config.plane);

    // Find nearest active goal entity (or fallback to unvisited explicit target points).
    let mut nearest_goal: Option<([f32; 2], f32)> = None;
    for gid in &config.goal_entities {
        let Some(view) = engine.world().entity_view(gid) else {
            continue;
        };
        if !view.is_active() {
            continue;
        }
        let Some(gtf) = view.get::<Transform>() else {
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
        return sample_explore_input(engine, config, visits, rng);
    };
    let goal_dir = steer;

    let mut near_hazard = false;
    for hid in &config.hazard_entities {
        let Some(view) = engine.world().entity_view(hid) else {
            continue;
        };
        if !view.is_active() {
            continue;
        }
        let Some(htf) = view.get::<Transform>() else {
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
    steer_vector_to_input(dir, config, want_interact, want_evade, rng)
}

fn steer_vector_to_input(
    dir: [f32; 2],
    config: &ResolvedConfig,
    want_interact: bool,
    want_evade: bool,
    rng: &mut DeterministicRng,
) -> InputState {
    let mut map = BTreeMap::new();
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
        return sample_random_input(&config.actions, rng);
    }

    InputState {
        actions: map,
        messages: Vec::new(),
    }
}

fn trigger_secondary_action(
    actions: &[ActionSpec],
    map: &mut BTreeMap<String, f32>,
    rng: &mut DeterministicRng,
) {
    let secondaries: Vec<&ActionSpec> = actions
        .iter()
        .filter(|a| {
            !matches!(
                a.name.as_str(),
                "move_x"
                    | "move_y"
                    | "move_z"
                    | "move_left"
                    | "move_right"
                    | "move_up"
                    | "move_down"
                    | "cursor_left"
                    | "cursor_right"
                    | "cursor_up"
                    | "cursor_down"
                    | "orbit"
            )
        })
        .collect();
    if secondaries.is_empty() {
        return;
    }
    let chosen = secondaries[rng.gen_range(secondaries.len())];
    map.insert(chosen.name.clone(), chosen.maximum);
}

#[inline]
fn quantize_axis(v: f32) -> f32 {
    // Clean 1/16th steps keep replays compact and deterministic.
    (v * 16.0).round() / 16.0
}
