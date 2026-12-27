//! Scene resolution, entity/goal/hazard discovery, spatial projection, and
//! default outcome/score pointer detection for `kiln playtest`.

use super::cli::{ActionWeightSpec, PlaytestRequest, SpatialPlane, TargetPointSpec};
use crate::CliError;
use engine_core::validation_policy::RELEASE_VALIDATION_EVERY;
use engine_core::{Engine, PresentationMode, Transform, ValidationPolicy};
use engine_model::Scene;
use engine_runtime::{ApplicationFactory, Simulation};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LossPointerKind {
    Vital,
    Flag,
    Other,
}

#[derive(Clone, Debug)]
pub(super) struct WeightedCandidate {
    pub(super) name: String,
    pub(super) weight: f64,
    pub(super) value: Option<f32>,
    pub(super) hold_ticks: Option<u32>,
    pub(super) action_index: Option<usize>,
}

#[derive(Clone, Debug)]
pub(super) struct ResolvedConfig {
    pub(super) replay_options: BTreeMap<String, Value>,
    pub(super) scene_path: String,
    pub(super) runs: usize,
    pub(super) seeds: Vec<u64>,
    pub(super) max_ticks: u32,
    pub(super) hold_ticks: u32,
    pub(super) cell_size: f32,
    pub(super) plane: SpatialPlane,
    pub(super) actions: Vec<ActionSpec>,
    pub(super) secondary_action_indices: Vec<usize>,
    pub(super) player_entity: Option<String>,
    pub(super) goal_entities: Vec<String>,
    pub(super) hazard_entities: Vec<String>,
    pub(super) reach_targets: Vec<ReachTarget>,
    pub(super) reference_cell_count: usize,
    pub(super) win_pointer: Option<String>,
    pub(super) win_value: Option<Value>,
    pub(super) loss_pointer: Option<String>,
    pub(super) loss_pointer_kind: LossPointerKind,
    pub(super) loss_value: Option<Value>,
    pub(super) score_pointer: Option<String>,
    pub(super) disable_presentation: bool,
    pub(super) weights: BTreeMap<String, ActionWeightSpec>,
    pub(super) weighted_candidates: Vec<WeightedCandidate>,
    pub(super) weighted_total: f64,
    pub(super) serial: bool,
}

pub fn resolve_scene_path(project_root: &Path, explicit: Option<&str>) -> Result<String, CliError> {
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
        let path = engine_cli_core::confined_path(project_root, "engine.toml", false)?;
        let raw = engine_cli_core::read_bounded(&path, engine_cli_core::MAX_DOCUMENT_BYTES)?;
        let text = std::str::from_utf8(&raw)
            .map_err(|err| CliError::new("invalid_manifest", err.to_string(), json!({})))?;
        if let Ok(parsed) = toml::from_str::<toml::Value>(text)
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

// A batch may share a decoded built-in scene. A custom factory can supply
// per-instance state, so invoke it for every start, including the probe.
pub(super) enum EpisodeSource<'a> {
    Prepared(Box<engine_core::PreparedScene>),
    Fresh(&'a Scene, Option<ApplicationFactory>),
}

impl<'a> EpisodeSource<'a> {
    pub(super) fn new(
        scene: &'a Scene,
        factory: Option<ApplicationFactory>,
    ) -> Result<Self, String> {
        match factory {
            Some(_) => Ok(Self::Fresh(scene, factory)),
            None => Simulation::prepare_scene(scene.clone()).map(|s| Self::Prepared(Box::new(s))),
        }
    }

    fn start(&self, seed: u64, disable_presentation: bool) -> Result<Simulation, String> {
        let mut sim = match self {
            Self::Prepared(template) => Simulation::from_engine(template.build(seed)?),
            Self::Fresh(scene, None) => Simulation::new((*scene).clone(), seed)?,
            Self::Fresh(scene, Some(factory)) => {
                let mut builder = factory()?;
                if disable_presentation {
                    builder.set_presentation_mode(PresentationMode::Disabled);
                }
                Simulation::from_builder(builder, (*scene).clone(), seed)?
            }
        };
        if disable_presentation && !matches!(self, Self::Fresh(_, Some(_))) {
            sim.engine_mut()
                .set_presentation_mode(PresentationMode::Disabled);
        }
        sim.engine_mut().set_parallel_systems(false);
        Ok(sim)
    }

    pub(super) fn episode(
        &self,
        seed: u64,
        disable_presentation: bool,
    ) -> Result<Simulation, String> {
        let mut sim = self.start(seed, disable_presentation)?;
        sim.engine_mut()
            .set_validation_policy(ValidationPolicy::Periodic {
                every: RELEASE_VALIDATION_EVERY,
            })?;
        Ok(sim)
    }
}

// An independent attempt to reproduce a fault must not reuse a batch template.
pub(super) fn build_episode_simulation(
    scene: &Scene,
    seed: u64,
    factory: Option<ApplicationFactory>,
    disable_presentation: bool,
) -> Result<Simulation, String> {
    EpisodeSource::Fresh(scene, factory).episode(seed, disable_presentation)
}

fn classify_loss_pointer(pointer: Option<&str>) -> LossPointerKind {
    let Some(pointer) = pointer else {
        return LossPointerKind::Other;
    };
    let lower = pointer.to_ascii_lowercase();
    if lower.ends_with("/hp")
        || lower.ends_with("/health")
        || lower.ends_with("/player_health")
        || lower.ends_with("/lives")
        || lower.ends_with("/shields")
        || lower.ends_with("/player_shields")
    {
        LossPointerKind::Vital
    } else if lower.ends_with("/lost")
        || lower.ends_with("/defeated")
        || lower.ends_with("/game_over")
        || lower.ends_with("/dead")
        || lower.ends_with("/fallen")
    {
        LossPointerKind::Flag
    } else {
        LossPointerKind::Other
    }
}

fn is_secondary_action_name(name: &str) -> bool {
    !matches!(
        name,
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
}

pub(super) fn resolve_config(
    scene_path: &str,
    scene: &Scene,
    request: &PlaytestRequest,
    source: &EpisodeSource<'_>,
) -> Result<ResolvedConfig, CliError> {
    let seeds: Vec<u64> = match &request.seeds {
        Some(explicit) => explicit.clone(),
        None => (0..request.runs)
            .map(|i| request.seed.wrapping_add(i as u64))
            .collect(),
    };
    let probe_seed = seeds.first().copied().unwrap_or(1);
    let mut probe = source.start(probe_seed, false).map_err(|error| {
        CliError::new(
            "playtest_init_failed",
            error,
            json!({ "scene": scene_path }),
        )
    })?;
    let catalog = probe.engine().catalog_ref();

    // 1. Discover action space from catalog + scene input maps.
    // Only actions present in `catalog["actions"]` are admitted by `Engine::step`.
    let mut catalog_action_names: BTreeSet<String> = BTreeSet::new();
    let mut action_map: BTreeMap<String, ActionSpec> = BTreeMap::new();
    if let Some(actions_obj) = catalog.get("actions").and_then(Value::as_object) {
        for (name, desc) in actions_obj {
            catalog_action_names.insert(name.clone());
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
    let mut input_map_actions: BTreeSet<String> = BTreeSet::new();
    for entity in scene.entities.values() {
        if let Some(imap) = entity.components.get("engine.input_map@1")
            && let Some(bindings) = imap.get("bindings").and_then(Value::as_array)
        {
            for binding in bindings {
                if let Some(name) = binding.get("action").and_then(Value::as_str) {
                    input_map_actions.insert(name.to_owned());
                    if catalog_action_names.is_empty() {
                        action_map.entry(name.to_owned()).or_insert_with(|| {
                            let scale = binding.get("scale").and_then(Value::as_f64).unwrap_or(1.0);
                            let is_axis = scale < 0.0 || is_bipolar_axis_name(name);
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
    }

    let script_actions = collect_script_actions(scene);

    let has_custom_game_resources = catalog
        .get("resources")
        .and_then(Value::as_object)
        .is_some_and(|res| res.keys().any(|k| !k.starts_with("engine.")));

    let actions: Vec<ActionSpec> = if let Some(explicit) = &request.actions {
        let mut out = Vec::new();
        for name in explicit {
            if let Some(spec) = action_map.get(name) {
                out.push(spec.clone());
            } else {
                let is_axis = is_bipolar_axis_name(name);
                out.push(ActionSpec {
                    name: name.clone(),
                    minimum: if is_axis { -1.0 } else { 0.0 },
                    maximum: 1.0,
                    default: 0.0,
                });
            }
        }
        out
    } else if !script_actions.is_empty() && !has_custom_game_resources {
        // Scripted scene running on the bundled runtime: prefer admitted actions actually read
        // by scripts or bound in the scene's input map so unused default catalog actions don't
        // dilute random/explore policies, while never emitting unregistered actions that would
        // fail input admission.
        let mut preferred: BTreeSet<String> = script_actions;
        preferred.extend(input_map_actions);
        let selected: Vec<ActionSpec> = preferred
            .into_iter()
            .filter(|name| !matches!(name.as_str(), "pause" | "restart" | "quit"))
            .filter(|name| catalog_action_names.is_empty() || catalog_action_names.contains(name))
            .filter_map(|name| action_map.get(&name).cloned())
            .collect();
        if selected.is_empty() {
            action_map
                .values()
                .filter(|a| !matches!(a.name.as_str(), "pause" | "restart" | "quit"))
                .cloned()
                .collect()
        } else {
            selected
        }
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
    let player_entity =
        resolve_player_entity(scene, probe.engine(), request.player_entity.as_deref())?;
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

    // 4. Auto-detect outcome/score pointers when omitted (including scripted globals).
    let (auto_win, auto_loss, auto_score) = detect_default_pointers(&mut probe, scene);
    let win_pointer = request.win_pointer.clone().or(auto_win);
    let loss_pointer = request.loss_pointer.clone().or(auto_loss);
    let score_pointer = request.score_pointer.clone().or(auto_score);
    let loss_pointer_kind = classify_loss_pointer(loss_pointer.as_deref());
    let disable_presentation = ![
        win_pointer.as_deref(),
        loss_pointer.as_deref(),
        score_pointer.as_deref(),
    ]
    .into_iter()
    .flatten()
    .any(|ptr| ptr.starts_with("/presentation"));
    let secondary_action_indices: Vec<usize> = actions
        .iter()
        .enumerate()
        .filter_map(|(idx, action)| is_secondary_action_name(action.name.as_str()).then_some(idx))
        .collect();
    let mut weighted_candidates = Vec::new();
    let mut weighted_total = 0.0f64;
    for (name, spec) in &request.weights {
        let weight = f64::from(spec.weight());
        if weight > 0.0 {
            let action_index = actions.iter().position(|a| a.name == *name);
            weighted_candidates.push(WeightedCandidate {
                name: name.clone(),
                weight,
                value: spec.value(),
                hold_ticks: spec.hold_ticks(),
                action_index,
            });
            weighted_total += weight;
        }
    }

    Ok(ResolvedConfig {
        replay_options: replay_options(request)?,
        scene_path: scene_path.to_owned(),
        runs: seeds.len(),
        seeds,
        max_ticks: request.max_ticks,
        hold_ticks: request.hold_ticks,
        cell_size: request.cell_size,
        plane,
        actions,
        secondary_action_indices,
        player_entity,
        goal_entities,
        hazard_entities,
        reach_targets,
        reference_cell_count,
        win_pointer,
        win_value: request.win_value.clone(),
        loss_pointer,
        loss_pointer_kind,
        loss_value: request.loss_value.clone(),
        score_pointer,
        disable_presentation,
        weights: request.weights.clone(),
        weighted_candidates,
        weighted_total,
        serial: request.serial,
    })
}

// The compact recipe on every outlier is itself a one-run PlaytestRequest.
// Preserve caller overrides without duplicating the batch seed list or selector.
// An exported scenario is independent of this recipe and future policy changes.
fn replay_options(request: &PlaytestRequest) -> Result<BTreeMap<String, Value>, CliError> {
    let raw = serde_json::to_value(request).map_err(crate::serialization_error)?;
    let defaults =
        serde_json::to_value(PlaytestRequest::default()).map_err(crate::serialization_error)?;
    let mut options = BTreeMap::from([("runs".into(), json!(1))]);
    for (key, value) in raw.as_object().expect("playtest request") {
        if !matches!(
            key.as_str(),
            "scene"
                | "policy"
                | "seed"
                | "seeds"
                | "runs"
                | "max_ticks"
                | "hold_ticks"
                | "actions"
                | "serial"
                | "compare_policies"
                | "replay"
                | "replay_policy"
        ) && defaults.get(key) != Some(value)
        {
            options.insert(key.clone(), value.clone());
        }
    }
    Ok(options)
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
        let role = presentation_role(entity);
        let score = if role == Some("player")
            || label.contains("player")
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

fn presentation_role(entity: &engine_model::EntityDef) -> Option<&str> {
    entity
        .components
        .get("engine.presentation@1")
        .and_then(|v| v.get("role"))
        .and_then(Value::as_str)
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
        "relic",
        "shard",
        "key",
        "treasure",
        "chest",
        "trophy",
        "token",
        "portal",
    ];
    GOAL_WORDS.iter().any(|w| label.contains(w))
}

fn is_hazard_label(label: &str) -> bool {
    const HAZARD_WORDS: &[&str] = &[
        "hazard", "enemy", "drone", "sentinel", "spike", "trap", "lava", "pit", "turret", "boss",
        "guard", "sentry", "swarm", "laser", "bomb", "warden", "fire", "flame", "blade", "saw",
        "patrol", "stalker", "wraith", "monster", "slime", "ghost",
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
            let role = presentation_role(entity);
            let lower = entity.label.to_ascii_lowercase();
            let role_goal = matches!(role, Some("collectible" | "goal" | "objective" | "exit"));
            let role_hazard = matches!(role, Some("hazard" | "enemy"));
            if !role_hazard && (role_goal || (is_goal_label(&lower) && !is_hazard_label(&lower))) {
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
            let role = presentation_role(entity);
            let lower = entity.label.to_ascii_lowercase();
            if matches!(role, Some("hazard" | "enemy")) || is_hazard_label(&lower) {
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

fn is_bipolar_axis_name(name: &str) -> bool {
    matches!(
        name,
        "move_x"
            | "move_y"
            | "move_z"
            | "move_horizontal"
            | "move_vertical"
            | "aim"
            | "orbit"
            | "steer"
            | "throttle"
            | "turn"
    ) || name.contains("axis")
}

fn collect_script_actions(scene: &Scene) -> BTreeSet<String> {
    let mut actions = BTreeSet::new();
    for entity in scene.entities.values() {
        let Some(source) = entity
            .components
            .get("engine.script@1")
            .and_then(|v| v.get("source"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        for fn_name in [
            "action_pressed(",
            "input_down(",
            "input_pressed(",
            "is_pressed(",
            "action_value(",
        ] {
            let mut rest = source;
            while let Some(idx) = rest.find(fn_name) {
                rest = &rest[idx + fn_name.len()..];
                if let Some((arg, after)) = parse_script_string_literal(rest.trim_start()) {
                    actions.insert(arg.to_owned());
                    rest = after;
                }
            }
        }
        for fn_name in ["input_axis(", "get_input_axis("] {
            let mut rest = source;
            while let Some(idx) = rest.find(fn_name) {
                rest = &rest[idx + fn_name.len()..];
                if let Some((neg, after_neg)) = parse_script_string_literal(rest.trim_start()) {
                    actions.insert(neg.to_owned());
                    let after_comma = after_neg
                        .trim_start()
                        .strip_prefix(',')
                        .map(str::trim_start);
                    if let Some(second) = after_comma
                        && let Some((pos, after_pos)) = parse_script_string_literal(second)
                    {
                        actions.insert(pos.to_owned());
                        rest = after_pos;
                        continue;
                    }
                    rest = after_neg;
                }
            }
        }
    }
    actions
}

fn parse_script_string_literal(input: &str) -> Option<(&str, &str)> {
    let after_quote = input.strip_prefix('"')?;
    let end_quote = after_quote.find('"')?;
    let key = &after_quote[..end_quote];
    if key.is_empty() || key.len() > 64 || key.contains('\\') {
        return None;
    }
    Some((key, &after_quote[end_quote + 1..]))
}

fn collect_script_global_keys(scene: &Scene) -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    for entity in scene.entities.values() {
        let Some(source) = entity
            .components
            .get("engine.script@1")
            .and_then(|v| v.get("source"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        for fn_name in ["game_set(", "game_add("] {
            let mut rest = source;
            while let Some(idx) = rest.find(fn_name) {
                rest = &rest[idx + fn_name.len()..];
                let trimmed = rest.trim_start();
                if let Some(after_quote) = trimmed.strip_prefix('"')
                    && let Some(end_quote) = after_quote.find('"')
                {
                    let key = &after_quote[..end_quote];
                    if !key.is_empty() && key.len() <= 64 && !key.contains('\\') {
                        keys.insert(key.to_owned());
                    }
                    rest = &after_quote[end_quote + 1..];
                }
            }
        }
    }
    keys
}

fn detect_default_pointers(
    probe: &mut Simulation,
    scene: &Scene,
) -> (Option<String>, Option<String>, Option<String>) {
    // Advance one empty tick on the throwaway probe so tick-0 script initializers
    // (e.g. `if tick() == 0 { game_set("score", 0); ... }`) populate `engine.script_state@1/globals`.
    let _ = probe.engine_mut().step(engine_core::InputState::default());

    let Some(catalog_resources) = probe
        .engine()
        .catalog_ref()
        .get("resources")
        .and_then(Value::as_object)
    else {
        return (None, None, None);
    };
    let mut win_ptr = None;
    let mut loss_ptr = None;
    let mut score_ptr = None;

    // 1. Custom game resources (non-`engine.*`) take priority when present.
    // Read registered resources directly instead of building a full `Engine::snapshot()`
    // (which serializes every entity and runs sequential canonical `state_hash()`).
    for res_name in catalog_resources.keys() {
        if res_name.starts_with("engine.") {
            continue;
        }
        let Ok(res_val) = probe.engine().world().checked_resource_json(res_name) else {
            continue;
        };
        let Some(obj) = res_val.as_object() else {
            continue;
        };
        let base = format!("/resources/{}", escape_pointer_segment(res_name));
        if win_ptr.is_none() {
            for key in ["won", "victory", "completed", "phase", "status", "state"] {
                if obj.contains_key(key) {
                    win_ptr = Some(format!("{base}/{key}"));
                    break;
                }
            }
        }
        if loss_ptr.is_none() {
            for key in [
                "lost",
                "defeated",
                "game_over",
                "phase",
                "status",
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

    // 2. Fallback to `engine.script_state@1/globals/*` (for `runtime = "scripted"` games).
    if win_ptr.is_none() || loss_ptr.is_none() || score_ptr.is_none() {
        let mut script_keys = collect_script_global_keys(scene);
        let script_state_val = catalog_resources
            .contains_key("engine.script_state@1")
            .then(|| {
                probe
                    .engine()
                    .world()
                    .checked_resource_json("engine.script_state@1")
                    .ok()
            })
            .flatten();
        let runtime_globals = script_state_val
            .as_ref()
            .and_then(|v| v.get("globals"))
            .and_then(Value::as_object);
        if let Some(globals) = runtime_globals {
            for key in globals.keys() {
                script_keys.insert(key.clone());
            }
        }
        if !script_keys.is_empty() {
            let base = format!(
                "/resources/{}/globals",
                escape_pointer_segment("engine.script_state@1")
            );
            if win_ptr.is_none() {
                for key in ["won", "victory", "completed", "escaped", "status", "phase"] {
                    if script_keys.contains(key) {
                        win_ptr = Some(format!("{base}/{}", escape_pointer_segment(key)));
                        break;
                    }
                }
            }
            if loss_ptr.is_none() {
                for key in [
                    "lost",
                    "defeated",
                    "game_over",
                    "fallen",
                    "status",
                    "phase",
                    "player_health",
                    "health",
                    "hp",
                    "player_shields",
                    "lives",
                ] {
                    if script_keys.contains(key) {
                        loss_ptr = Some(format!("{base}/{}", escape_pointer_segment(key)));
                        break;
                    }
                }
            }
            if score_ptr.is_none() {
                for key in [
                    "score",
                    "points",
                    "relics",
                    "prisms_collected",
                    "kills",
                    "coins",
                ] {
                    let is_num = runtime_globals
                        .and_then(|g| g.get(key))
                        .is_none_or(Value::is_number);
                    if script_keys.contains(key) && is_num {
                        score_ptr = Some(format!("{base}/{}", escape_pointer_segment(key)));
                        break;
                    }
                }
            }
        }
    }

    (win_ptr, loss_ptr, score_ptr)
}
