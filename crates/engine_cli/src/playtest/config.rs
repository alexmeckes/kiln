//! Scene resolution, entity/goal/hazard discovery, spatial projection, and
//! default outcome/score pointer detection for `kiln playtest`.

use super::cli::{ActionWeightSpec, PlaytestRequest, SpatialPlane, TargetPointSpec};
use crate::CliError;
use engine_core::{Engine, Transform};
use engine_model::Scene;
use engine_runtime::{ApplicationFactory, Simulation};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

// ---------------------------------------------------------------------------
// Action Space & Scene Introspection
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(super) struct ActionSpec {
    pub(super) name: String,
    pub(super) minimum: f32,
    pub(super) maximum: f32,
    pub(super) default: f32,
}

impl ActionSpec {
    pub(super) fn is_bipolar(&self) -> bool {
        self.minimum < 0.0 && self.maximum > 0.0
    }
}

#[derive(Clone, Debug)]
pub(super) struct ReachTarget {
    pub(super) entity_id: Option<String>,
    pub(super) label: String,
    pub(super) position: [f32; 3],
    pub(super) radius: f32,
}

#[derive(Clone, Debug)]
pub(super) struct ResolvedConfig {
    pub(super) scene_path: String,
    pub(super) runs: usize,
    pub(super) seeds: Vec<u64>,
    pub(super) max_ticks: u32,
    pub(super) hold_ticks: u32,
    pub(super) cell_size: f32,
    pub(super) plane: SpatialPlane,
    pub(super) actions: Vec<ActionSpec>,
    pub(super) player_entity: Option<String>,
    pub(super) goal_entities: Vec<String>,
    pub(super) hazard_entities: Vec<String>,
    pub(super) reach_targets: Vec<ReachTarget>,
    pub(super) reference_cell_count: usize,
    pub(super) win_pointer: Option<String>,
    pub(super) win_value: Option<Value>,
    pub(super) loss_pointer: Option<String>,
    pub(super) loss_value: Option<Value>,
    pub(super) score_pointer: Option<String>,
    pub(super) weights: BTreeMap<String, ActionWeightSpec>,
    pub(super) serial: bool,
}

pub(super) fn resolve_scene_path(
    project_root: &Path,
    explicit: Option<&str>,
) -> Result<String, CliError> {
    if let Some(raw) = explicit {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(CliError::new(
                "invalid_playtest_request",
                "scene must be a non-empty project-relative path",
                json!({ "scene": raw }),
            ));
        }
        return Ok(trimmed.to_owned());
    }
    let manifest_path = project_root.join("engine.toml");
    if manifest_path.is_file() {
        let raw =
            fs::read_to_string(&manifest_path).map_err(|err| CliError::io(&manifest_path, err))?;
        if let Ok(parsed) = toml::from_str::<toml::Value>(&raw)
            && let Some(entry) = parsed.get("entry_scene").and_then(toml::Value::as_str)
            && !entry.trim().is_empty()
        {
            return Ok(entry.trim().to_owned());
        }
    }
    if project_root.join("scene.json").is_file() {
        return Ok("scene.json".to_owned());
    }
    Err(CliError::new(
        "missing_scene",
        "No --scene provided and no entry_scene found in engine.toml",
        json!({ "hint": "Pass --scene <relative-scene-path> (for example --scene scenes/main.scene.json)." }),
    ))
}

pub(super) fn build_simulation(
    scene: &Scene,
    seed: u64,
    factory: Option<ApplicationFactory>,
) -> Result<Simulation, String> {
    let mut sim = match factory {
        Some(f) => Simulation::from_builder(f()?, scene.clone(), seed)?,
        None => Simulation::new(scene.clone(), seed)?,
    };
    sim.engine_mut().set_parallel_systems(false);
    Ok(sim)
}

pub(super) fn resolve_config(
    scene_path: &str,
    scene: &Scene,
    request: &PlaytestRequest,
    factory: Option<ApplicationFactory>,
) -> Result<ResolvedConfig, CliError> {
    let seeds: Vec<u64> = match &request.seeds {
        Some(explicit) => explicit.clone(),
        None => (0..request.runs)
            .map(|i| request.seed.wrapping_add(i as u64))
            .collect(),
    };
    let probe_seed = seeds.first().copied().unwrap_or(1);
    let probe = build_simulation(scene, probe_seed, factory).map_err(|error| {
        CliError::new(
            "playtest_init_failed",
            error,
            json!({ "scene": scene_path }),
        )
    })?;
    let engine = probe.engine();
    let catalog = engine.catalog();

    // 1. Discover action space from catalog + scene input maps.
    let mut action_map: BTreeMap<String, ActionSpec> = BTreeMap::new();
    if let Some(actions_obj) = catalog.get("actions").and_then(Value::as_object) {
        for (name, desc) in actions_obj {
            // Skip system meta-controls like pause/restart unless explicitly requested.
            let minimum = desc.get("minimum").and_then(Value::as_f64).unwrap_or(0.0) as f32;
            let maximum = desc.get("maximum").and_then(Value::as_f64).unwrap_or(1.0) as f32;
            let default = desc.get("default").and_then(Value::as_f64).unwrap_or(0.0) as f32;
            action_map.insert(
                name.clone(),
                ActionSpec {
                    name: name.clone(),
                    minimum,
                    maximum,
                    default,
                },
            );
        }
    }
    for entity in scene.entities.values() {
        if let Some(imap) = entity.components.get("engine.input_map@1")
            && let Some(bindings) = imap.get("bindings").and_then(Value::as_array)
        {
            for binding in bindings {
                if let Some(name) = binding.get("action").and_then(Value::as_str) {
                    action_map.entry(name.to_owned()).or_insert_with(|| {
                        let scale = binding.get("scale").and_then(Value::as_f64).unwrap_or(1.0);
                        let is_axis = scale < 0.0
                            || name.contains("move_")
                            || name.contains("axis")
                            || name == "aim"
                            || name == "orbit";
                        ActionSpec {
                            name: name.to_owned(),
                            minimum: if is_axis { -1.0 } else { 0.0 },
                            maximum: 1.0,
                            default: 0.0,
                        }
                    });
                }
            }
        }
    }

    let actions: Vec<ActionSpec> = if let Some(explicit) = &request.actions {
        let mut out = Vec::new();
        for name in explicit {
            if let Some(spec) = action_map.get(name) {
                out.push(spec.clone());
            } else {
                let is_axis = name.contains("move_") || name == "aim" || name == "orbit";
                out.push(ActionSpec {
                    name: name.clone(),
                    minimum: if is_axis { -1.0 } else { 0.0 },
                    maximum: 1.0,
                    default: 0.0,
                });
            }
        }
        out
    } else {
        let mut filtered: Vec<ActionSpec> = action_map
            .values()
            .filter(|a| !matches!(a.name.as_str(), "pause" | "restart" | "quit"))
            .cloned()
            .collect();
        if filtered.is_empty() {
            filtered = action_map.values().cloned().collect();
        }
        filtered
    };

    // 2. Determine spatial plane (XY for 2D scenes, XZ for 3D scenes).
    let plane = resolve_plane(request.plane, scene, &actions);

    // 3. Resolve player, goal, hazard entities and reachability targets.
    let player_entity = resolve_player_entity(scene, engine, request.player_entity.as_deref())?;
    let (goal_entities, hazard_entities) = resolve_goals_and_hazards(
        scene,
        player_entity.as_deref(),
        &request.goal_entities,
        &request.hazard_entities,
    );

    let reach_radius = request
        .reach_radius
        .unwrap_or_else(|| request.cell_size.max(2.5));
    let reach_targets = build_reach_targets(
        scene,
        player_entity.as_deref(),
        &goal_entities,
        &request.target_points,
        reach_radius,
    );
    let reference_cell_count = compute_reference_cell_count(scene, plane, request.cell_size);

    // 4. Auto-detect outcome/score pointers when omitted.
    let (auto_win, auto_loss, auto_score) = detect_default_pointers(engine);
    let win_pointer = request.win_pointer.clone().or(auto_win);
    let loss_pointer = request.loss_pointer.clone().or(auto_loss);
    let score_pointer = request.score_pointer.clone().or(auto_score);

    Ok(ResolvedConfig {
        scene_path: scene_path.to_owned(),
        runs: seeds.len(),
        seeds,
        max_ticks: request.max_ticks,
        hold_ticks: request.hold_ticks,
        cell_size: request.cell_size,
        plane,
        actions,
        player_entity,
        goal_entities,
        hazard_entities,
        reach_targets,
        reference_cell_count,
        win_pointer,
        win_value: request.win_value.clone(),
        loss_pointer,
        loss_value: request.loss_value.clone(),
        score_pointer,
        weights: request.weights.clone(),
        serial: request.serial,
    })
}

fn resolve_plane(requested: SpatialPlane, scene: &Scene, actions: &[ActionSpec]) -> SpatialPlane {
    if requested != SpatialPlane::Auto {
        return requested;
    }
    let has_2d_components = scene.entities.values().any(|e| {
        e.components.keys().any(|k| {
            k.contains("2d@")
                || k.contains("sprite")
                || k.contains("tilemap")
                || k.contains("grid_map")
        })
    });
    let has_move_y = actions.iter().any(|a| a.name == "move_y");
    let has_move_z = actions.iter().any(|a| a.name == "move_z");
    if has_move_z && !has_move_y {
        SpatialPlane::Xz
    } else if has_2d_components || has_move_y {
        SpatialPlane::Xy
    } else {
        SpatialPlane::Xz
    }
}

fn resolve_entity_ref(scene: &Scene, query: &str) -> Option<String> {
    if scene.entities.contains_key(query) {
        return Some(query.to_owned());
    }
    let mut matches: Vec<&String> = scene
        .entities
        .iter()
        .filter(|(_, e)| e.label.eq_ignore_ascii_case(query))
        .map(|(id, _)| id)
        .collect();
    matches.sort();
    matches.first().map(|id| (*id).clone())
}

fn resolve_player_entity(
    scene: &Scene,
    engine: &Engine,
    explicit: Option<&str>,
) -> Result<Option<String>, CliError> {
    if let Some(q) = explicit {
        return resolve_entity_ref(scene, q).map(Some).ok_or_else(|| {
            CliError::new(
                "unknown_player_entity",
                format!("Player entity '{q}' was not found in scene"),
                json!({ "player_entity": q }),
            )
        });
    }
    let mut candidates: Vec<(u8, String)> = Vec::new();
    for (id, entity) in &scene.entities {
        let label = entity.label.to_ascii_lowercase();
        let has_transform = entity.components.contains_key("engine.transform3d@1")
            || engine.world().get::<Transform>(id).is_some();
        if !has_transform {
            continue;
        }
        let score = if label.contains("player")
            || label.contains("hero")
            || label.contains("runner")
            || label.contains("marble")
            || label.contains("launcher")
            || entity
                .components
                .contains_key("engine.character_controller@1")
            || entity.components.contains_key("engine.character_motor2d@1")
        {
            0
        } else if label.contains("actor") || label.contains("character") || label.contains("ship") {
            1
        } else {
            continue;
        };
        candidates.push((score, id.clone()));
    }
    candidates.sort();
    Ok(candidates.into_iter().next().map(|(_, id)| id))
}

fn is_goal_label(label: &str) -> bool {
    const GOAL_WORDS: &[&str] = &[
        "goal",
        "objective",
        "relay",
        "crystal",
        "beacon",
        "coin",
        "prism",
        "pickup",
        "target",
        "gate",
        "extract",
        "exit",
        "finish",
        "flag",
        "gem",
        "star",
        "orb",
        "checkpoint",
    ];
    GOAL_WORDS.iter().any(|w| label.contains(w))
}

fn is_hazard_label(label: &str) -> bool {
    const HAZARD_WORDS: &[&str] = &[
        "hazard", "enemy", "drone", "sentinel", "spike", "trap", "lava", "pit", "turret", "boss",
        "guard", "sentry", "swarm", "laser", "bomb",
    ];
    HAZARD_WORDS.iter().any(|w| label.contains(w))
}

fn resolve_goals_and_hazards(
    scene: &Scene,
    player_id: Option<&str>,
    explicit_goals: &[String],
    explicit_hazards: &[String],
) -> (Vec<String>, Vec<String>) {
    let mut goals = Vec::new();
    if !explicit_goals.is_empty() {
        for g in explicit_goals {
            if let Some(id) = resolve_entity_ref(scene, g)
                && !goals.contains(&id)
            {
                goals.push(id);
            }
        }
    } else {
        for (id, entity) in &scene.entities {
            if Some(id.as_str()) == player_id {
                continue;
            }
            if !entity.components.contains_key("engine.transform3d@1") {
                continue;
            }
            let lower = entity.label.to_ascii_lowercase();
            if is_goal_label(&lower) && !is_hazard_label(&lower) {
                goals.push(id.clone());
            }
        }
    }
    goals.sort();

    let mut hazards = Vec::new();
    if !explicit_hazards.is_empty() {
        for h in explicit_hazards {
            if let Some(id) = resolve_entity_ref(scene, h)
                && !hazards.contains(&id)
            {
                hazards.push(id);
            }
        }
    } else {
        for (id, entity) in &scene.entities {
            if Some(id.as_str()) == player_id {
                continue;
            }
            if !entity.components.contains_key("engine.transform3d@1") {
                continue;
            }
            let lower = entity.label.to_ascii_lowercase();
            if is_hazard_label(&lower) {
                hazards.push(id.clone());
            }
        }
    }
    hazards.sort();
    (goals, hazards)
}

fn extract_scene_translation(entity: &engine_model::EntityDef) -> Option<[f32; 3]> {
    let t = entity
        .components
        .get("engine.transform3d@1")?
        .get("translation")?
        .as_array()?;
    if t.len() != 3 {
        return None;
    }
    let x = t[0].as_f64()? as f32;
    let y = t[1].as_f64()? as f32;
    let z = t[2].as_f64()? as f32;
    if x.is_finite() && y.is_finite() && z.is_finite() {
        Some([x, y, z])
    } else {
        None
    }
}

fn build_reach_targets(
    scene: &Scene,
    player_id: Option<&str>,
    goal_entities: &[String],
    explicit_points: &[TargetPointSpec],
    default_radius: f32,
) -> Vec<ReachTarget> {
    let mut targets = Vec::new();
    for pt in explicit_points {
        targets.push(ReachTarget {
            entity_id: None,
            label: pt.label.clone(),
            position: pt.position,
            radius: pt.radius.unwrap_or(default_radius),
        });
    }
    let mut seen_ids: BTreeSet<String> = BTreeSet::new();
    for id in goal_entities {
        if let Some(entity) = scene.entities.get(id)
            && let Some(pos) = extract_scene_translation(entity)
        {
            seen_ids.insert(id.clone());
            targets.push(ReachTarget {
                entity_id: Some(id.clone()),
                label: if entity.label.is_empty() {
                    id.clone()
                } else {
                    entity.label.clone()
                },
                position: pos,
                radius: default_radius,
            });
        }
    }
    // Also include authored navmesh region centroids if present in the scene.
    for (id, entity) in &scene.entities {
        if Some(id.as_str()) == player_id || seen_ids.contains(id) {
            continue;
        }
        if let Some(nav) = entity.components.get("engine.navigation_mesh@1")
            && let Some(verts) = nav.get("vertices").and_then(Value::as_array)
            && !verts.is_empty()
        {
            // Pick up to 4 extremal navmesh corners as reachability probes.
            let mut parsed: Vec<[f32; 3]> = Vec::new();
            for v in verts {
                if let Some(arr) = v.as_array()
                    && arr.len() == 3
                    && let (Some(x), Some(y), Some(z)) =
                        (arr[0].as_f64(), arr[1].as_f64(), arr[2].as_f64())
                {
                    parsed.push([x as f32, y as f32, z as f32]);
                }
            }
            if !parsed.is_empty() {
                let mut sum = [0.0f64; 3];
                for p in &parsed {
                    sum[0] += f64::from(p[0]);
                    sum[1] += f64::from(p[1]);
                    sum[2] += f64::from(p[2]);
                }
                let n = parsed.len() as f64;
                targets.push(ReachTarget {
                    entity_id: Some(id.clone()),
                    label: format!("navmesh:{}", entity.label),
                    position: [
                        (sum[0] / n) as f32,
                        (sum[1] / n) as f32,
                        (sum[2] / n) as f32,
                    ],
                    radius: default_radius.max(3.0),
                });
            }
        }
    }
    targets
}

pub(super) fn project_plane(pos: [f32; 3], plane: SpatialPlane) -> [f32; 2] {
    match plane {
        SpatialPlane::Xy => [pos[0], pos[1]],
        SpatialPlane::Xz | SpatialPlane::Auto => [pos[0], pos[2]],
    }
}

pub(super) fn to_grid_cell(pos: [f32; 3], plane: SpatialPlane, cell_size: f32) -> (i32, i32) {
    let p = project_plane(pos, plane);
    let cx = (p[0] / cell_size).floor() as i32;
    let cy = (p[1] / cell_size).floor() as i32;
    (cx, cy)
}

fn compute_reference_cell_count(scene: &Scene, plane: SpatialPlane, cell_size: f32) -> usize {
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut any = false;
    for entity in scene.entities.values() {
        if let Some(pos) = extract_scene_translation(entity) {
            let p = project_plane(pos, plane);
            min_x = min_x.min(p[0]);
            max_x = max_x.max(p[0]);
            min_y = min_y.min(p[1]);
            max_y = max_y.max(p[1]);
            any = true;
        }
    }
    if !any {
        return 1;
    }
    let cx_min = (min_x / cell_size).floor() as i64;
    let cx_max = (max_x / cell_size).floor() as i64;
    let cy_min = (min_y / cell_size).floor() as i64;
    let cy_max = (max_y / cell_size).floor() as i64;
    let w = (cx_max - cx_min + 1).clamp(1, 256) as usize;
    let h = (cy_max - cy_min + 1).clamp(1, 256) as usize;
    (w * h).max(1)
}

fn escape_pointer_segment(seg: &str) -> String {
    seg.replace('~', "~0").replace('/', "~1")
}

fn detect_default_pointers(engine: &Engine) -> (Option<String>, Option<String>, Option<String>) {
    let Ok(snap) = engine.snapshot() else {
        return (None, None, None);
    };
    let Ok(snap_val) = serde_json::to_value(&snap) else {
        return (None, None, None);
    };
    let Some(resources) = snap_val.get("resources").and_then(Value::as_object) else {
        return (None, None, None);
    };
    let mut win_ptr = None;
    let mut loss_ptr = None;
    let mut score_ptr = None;
    for (res_name, res_val) in resources {
        if res_name.starts_with("engine.") {
            continue;
        }
        let Some(obj) = res_val.as_object() else {
            continue;
        };
        let base = format!("/resources/{}", escape_pointer_segment(res_name));
        if win_ptr.is_none() {
            for key in ["phase", "completed", "victory", "won", "state"] {
                if obj.contains_key(key) {
                    win_ptr = Some(format!("{base}/{key}"));
                    break;
                }
            }
        }
        if loss_ptr.is_none() {
            for key in [
                "phase",
                "defeated",
                "game_over",
                "player_health",
                "health",
                "hp",
                "player_shields",
                "lives",
            ] {
                if obj.contains_key(key) {
                    loss_ptr = Some(format!("{base}/{key}"));
                    break;
                }
            }
        }
        if score_ptr.is_none() {
            for key in ["score", "points", "kills", "relays", "attuned_crystals"] {
                if obj.get(key).is_some_and(Value::is_number) {
                    score_ptr = Some(format!("{base}/{key}"));
                    break;
                }
            }
        }
    }
    (win_ptr, loss_ptr, score_ptr)
}
