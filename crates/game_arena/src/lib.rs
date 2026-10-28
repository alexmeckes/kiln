//! Bundled arena game plugin. This crate owns all arena-specific behavior.
//!
//! This first slice uses an explicit kinematic XZ collision model. Rendering,
//! clocks, filesystems, and browser APIs are deliberately absent from this crate.

use std::collections::{BTreeMap, BTreeSet};

use bevy_ecs::prelude::{Component, Entity, World};
use engine_model::Scene;
use glam::{Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};
#[cfg(test)]
use sha2::{Digest, Sha256};

pub const TICK_HZ: u32 = 60;
pub const MAX_ADVANCE_TICKS: u32 = 100_000;
pub const RUNTIME_VERSION: &str = "kinematic-arena-v1";
const DT: f32 = 1.0 / TICK_HZ as f32;
const MAX_EVENTS: usize = 64;
// Leave room for authored timers while keeping JSON counters exactly representable in JavaScript.
const MAX_TICK: u64 = 9_007_199_254_704_991;

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct InputFrame {
    pub move_x: f32,
    pub move_z: f32,
    pub dash: bool,
}

impl InputFrame {
    fn validate(self) -> Result<(), String> {
        if !self.move_x.is_finite()
            || !self.move_z.is_finite()
            || self.move_x.abs() > 1.0
            || self.move_z.abs() > 1.0
        {
            return Err("input axes must be finite numbers between -1 and 1".into());
        }
        Ok(())
    }
}

pub use engine_core::{GameEvent, RenderEntity};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Snapshot {
    pub tick: u64,
    pub seed: u64,
    pub score: u32,
    pub player_health: u32,
    pub dash_ready_tick: u64,
    pub dash_until_tick: u64,
    pub player_id: String,
    pub status: String,
    pub scene_revision: String,
    pub state_hash: String,
    pub entities: Vec<RenderEntity>,
    pub events: Vec<GameEvent>,
}

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct PlayerConfig {
    speed: f32,
    dash_speed: f32,
    dash_ticks: u32,
    cooldown_ticks: u32,
    health: u32,
}

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct EnemyConfig {
    speed: f32,
    damage: u32,
}

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct PickupConfig {
    amount: u32,
    respawn_ticks: u32,
}

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Body {
    visual: RenderEntity,
    solid: bool,
    fixed: bool,
    spawn: [f32; 3],
    player: Option<PlayerConfig>,
    enemy: Option<EnemyConfig>,
    pickup: Option<PickupConfig>,
    attack_ready_tick: u64,
    respawn_tick: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct State {
    tick: u64,
    seed: u64,
    #[serde(with = "decimal_u64")]
    rng: u64,
    score: u32,
    player_health: u32,
    player_id: String,
    dash_ready_tick: u64,
    dash_until_tick: u64,
    facing: [f32; 2],
    dash_direction: [f32; 2],
    dash_hits: BTreeSet<String>,
    collected: BTreeSet<String>,
    status: String,
    events: Vec<GameEvent>,
}

mod decimal_u64 {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(value: &u64, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&value.to_string())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

/// A checksummed, versioned checkpoint for this exact scene and runtime.
/// It is an integrity check, not a signature or an authorization mechanism.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Checkpoint {
    format: u32,
    runtime: String,
    scene_revision: String,
    state: State,
    bodies: Vec<Body>,
    checksum: String,
}

struct ArenaSimulation {
    #[cfg(test)]
    scene_revision: String,
    world: World,
    entities: BTreeMap<String, Entity>,
    state: State,
    #[cfg(test)]
    original_bodies: Vec<Body>,
}

#[cfg(test)]
fn digest(value: &impl Serialize) -> String {
    let bytes = serde_json::to_vec(value).expect("validated simulation state is serializable");
    format!("{:x}", Sha256::digest(bytes))
}

fn number<const N: usize>(value: &serde_json::Value, key: &str) -> [f32; N] {
    let array = value[key].as_array().expect("scene was validated");
    std::array::from_fn(|i| array[i].as_f64().expect("scene was validated") as f32)
}

fn local_transform(scene: &Scene, id: &str) -> Mat4 {
    // Validation already ruled out cycles. Iteration also handles deep, valid
    // hierarchies without consuming the browser's much smaller call stack.
    let mut chain = Vec::new();
    let mut current = Some(id);
    while let Some(id) = current {
        let entity = &scene.entities[id];
        chain.push(entity);
        current = entity.parent.as_deref();
    }
    chain
        .into_iter()
        .rev()
        .fold(Mat4::IDENTITY, |world, entity| {
            world
                * entity
                    .components
                    .get("engine.transform3d@1")
                    .map_or(Mat4::IDENTITY, |v| {
                        Mat4::from_scale_rotation_translation(
                            Vec3::from_array(number(v, "scale")),
                            Quat::from_array(number(v, "rotation")),
                            Vec3::from_array(number(v, "translation")),
                        )
                    })
        })
}

fn random(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

impl ArenaSimulation {
    pub fn new(scene: Scene, seed: u64) -> Result<Self, String> {
        let diagnostics = scene.validate();
        if !diagnostics.is_empty() {
            return Err(serde_json::to_string(&diagnostics).unwrap());
        }
        if seed > u32::MAX as u64 {
            return Err("prototype seeds must fit an unsigned 32-bit integer".into());
        }
        let mut state = State {
            tick: 0,
            seed,
            rng: seed ^ 0x9e37_79b9_7f4a_7c15,
            score: 0,
            player_health: 0,
            player_id: String::new(),
            dash_ready_tick: 0,
            dash_until_tick: 0,
            facing: [0.0, -1.0],
            dash_direction: [0.0, -1.0],
            dash_hits: BTreeSet::new(),
            collected: BTreeSet::new(),
            status: "running".into(),
            events: Vec::new(),
        };
        let mut bodies = Vec::new();
        for (id, entity) in &scene.entities {
            let transform = entity.components.get("engine.transform3d@1");
            if entity.components.contains_key("engine.body@1")
                && (entity.parent.is_some()
                    || transform.is_some_and(|v| {
                        let q: [f32; 4] = number(v, "rotation");
                        q[0].abs() > 1e-6 || q[1].abs() > 1e-6 || q[2].abs() > 1e-6
                    }))
            {
                return Err(format!(
                    "{id}: prototype XZ colliders require root-level, axis-aligned bodies"
                ));
            }
            let (scale, rotation, translation) =
                local_transform(&scene, id).to_scale_rotation_translation();
            if !scale.is_finite() || !rotation.is_finite() || !translation.is_finite() {
                return Err(format!("{id}: world transform is not finite"));
            }
            let shape = entity.components.get("engine.shape@1");
            let player: Option<PlayerConfig> = entity
                .components
                .get("game.player@1")
                .map(|v| serde_json::from_value(v.clone()).expect("validated player"));
            let enemy: Option<EnemyConfig> = entity
                .components
                .get("game.enemy@1")
                .map(|v| serde_json::from_value(v.clone()).expect("validated enemy"));
            let pickup: Option<PickupConfig> = entity
                .components
                .get("game.pickup@1")
                .map(|v| serde_json::from_value(v.clone()).expect("validated pickup"));
            if let Some(config) = &player {
                state.player_id = id.clone();
                state.player_health = config.health;
            }
            let physical = entity.components.get("engine.body@1");
            let role = if player.is_some() {
                "player"
            } else if enemy.is_some() {
                "enemy"
            } else if pickup.is_some() {
                "pickup"
            } else if physical.is_some() {
                "obstacle"
            } else {
                "decoration"
            };
            bodies.push(Body {
                visual: RenderEntity {
                    id: id.clone(),
                    label: entity.label.clone(),
                    kind: shape.map_or("none", |v| v["kind"].as_str().unwrap()).into(),
                    translation: translation.to_array(),
                    rotation: rotation.to_array(),
                    scale: scale.to_array(),
                    color: shape.map_or([0.5; 3], |v| number(v, "color")),
                    role: role.into(),
                    active: true,
                    sprite: None,
                    tilemap: None,
                    camera2d: None,
                    mesh_id: entity
                        .components
                        .get("engine.mesh@1")
                        .and_then(|v| v["asset"].as_str())
                        .map(str::to_owned),
                    mesh_node: None,
                    terrain: None,
                    environment_lighting: None,
                    reflection_probe: None,
                    lightmap: None,
                    debug_draw: None,
                    decal: None,
                    skin: None,
                    sprite_skin: None,
                    morph_weights: None,
                    lod: None,
                    mesh_lod: None,
                    roughness: 0.65,
                    metallic: 0.0,
                    material_override: false,
                    color_texture: None,
                    material_features: None,
                    surface: None,
                    render_pipeline: None,
                    procedural_mesh: None,
                    instance_set: None,
                    instance_burst: None,
                    gpu_particle_emitter: None,
                    gpu_particle_state: None,
                    view_texture: None,
                    light: None,
                    light2d: None,
                    light2d_environment: None,
                    light2d_receiver: None,
                    light2d_occluder: None,
                    world_matrix: None,
                },
                solid: physical.is_some_and(|v| v["solid"].as_bool().unwrap()),
                fixed: physical.is_some_and(|v| v["kind"] == "static"),
                spawn: translation.to_array(),
                player,
                enemy,
                pickup,
                attack_ready_tick: random(&mut state.rng) % 45,
                respawn_tick: None,
            });
        }
        if state.player_id.is_empty() {
            return Err("the prototype simulation requires exactly one game.player@1".into());
        }
        #[cfg(test)]
        let original_bodies = bodies.clone();
        let (world, entities) = world_from(bodies);
        Ok(Self {
            #[cfg(test)]
            scene_revision: scene.revision(),
            world,
            entities,
            state,
            #[cfg(test)]
            original_bodies,
        })
    }

    fn bodies(&self) -> Vec<Body> {
        self.entities
            .values()
            .map(|id| self.world.get::<Body>(*id).unwrap().clone())
            .collect()
    }

    #[cfg(test)]
    pub fn step(&mut self, input: InputFrame) -> Result<(), String> {
        input.validate()?;
        let next_tick = self
            .state
            .tick
            .checked_add(1)
            .ok_or("simulation tick overflow")?;
        if next_tick > MAX_TICK {
            return Err("simulation tick limit reached".into());
        }
        if self.state.status == "running" {
            self.tick(input);
        }
        self.state.tick = next_tick;
        Ok(())
    }

    #[cfg(test)]
    pub fn advance(&mut self, ticks: u32, input: InputFrame) -> Result<(), String> {
        input.validate()?;
        if ticks > MAX_ADVANCE_TICKS {
            return Err(format!("advance is limited to {MAX_ADVANCE_TICKS} ticks"));
        }
        let end_tick = self
            .state
            .tick
            .checked_add(ticks as u64)
            .ok_or("simulation tick overflow")?;
        if end_tick > MAX_TICK {
            return Err("simulation tick limit reached".into());
        }
        for _ in 0..ticks {
            self.step(input)?;
        }
        Ok(())
    }

    #[cfg(test)]
    fn tick(&mut self, input: InputFrame) {
        let mut frame = ArenaFrame {
            state: self.state.clone(),
            bodies: self.bodies(),
        };
        frame.tick(input);
        self.state = frame.state;
        for body in frame.bodies {
            let id = self.entities[&body.visual.id];
            *self.world.get_mut::<Body>(id).unwrap() = body;
        }
    }

    #[cfg(test)]
    pub fn snapshot(&self) -> Snapshot {
        let bodies = self.bodies();
        Snapshot {
            tick: self.state.tick,
            seed: self.state.seed,
            score: self.state.score,
            player_health: self.state.player_health,
            dash_ready_tick: self.state.dash_ready_tick,
            dash_until_tick: self.state.dash_until_tick,
            player_id: self.state.player_id.clone(),
            status: self.state.status.clone(),
            scene_revision: self.scene_revision.clone(),
            state_hash: digest(&(&self.scene_revision, &self.state, &bodies)),
            entities: bodies.into_iter().map(|b| b.visual).collect(),
            events: self.state.events.clone(),
        }
    }

    #[cfg(test)]
    pub fn checkpoint(&self) -> Checkpoint {
        let mut result = Checkpoint {
            format: 1,
            runtime: RUNTIME_VERSION.into(),
            scene_revision: self.scene_revision.clone(),
            state: self.state.clone(),
            bodies: self.bodies(),
            checksum: String::new(),
        };
        result.checksum = digest(&(
            &result.format,
            &result.runtime,
            &result.scene_revision,
            &result.state,
            &result.bodies,
        ));
        result
    }

    #[cfg(test)]
    pub fn restore(&mut self, checkpoint: Checkpoint) -> Result<(), String> {
        if checkpoint.format != 1
            || checkpoint.runtime != RUNTIME_VERSION
            || checkpoint.scene_revision != self.scene_revision
        {
            return Err("checkpoint does not match this scene/runtime version".into());
        }
        let expected = digest(&(
            &checkpoint.format,
            &checkpoint.runtime,
            &checkpoint.scene_revision,
            &checkpoint.state,
            &checkpoint.bodies,
        ));
        if checkpoint.checksum != expected {
            return Err("checkpoint checksum mismatch".into());
        }
        if checkpoint.bodies.len() != self.original_bodies.len()
            || checkpoint.state.player_id != self.state.player_id
            || checkpoint.state.seed > u32::MAX as u64
            || checkpoint.state.tick > MAX_TICK
            || checkpoint.state.events.len() > MAX_EVENTS
            || !["running", "won", "lost"].contains(&checkpoint.state.status.as_str())
            || !valid_direction(checkpoint.state.facing)
            || !valid_direction(checkpoint.state.dash_direction)
        {
            return Err("invalid checkpoint state".into());
        }
        for (body, original) in checkpoint.bodies.iter().zip(&self.original_bodies) {
            if body.visual.id != original.visual.id
                || body.visual.scale != original.visual.scale
                || body.visual.label != original.visual.label
                || body.visual.kind != original.visual.kind
                || body.visual.role != original.visual.role
                || body.visual.color != original.visual.color
                || body.visual.rotation != original.visual.rotation
                || body.player != original.player
                || body.enemy != original.enemy
                || body.pickup != original.pickup
                || body.solid != original.solid
                || body.fixed != original.fixed
                || body.spawn != original.spawn
                || !body.visual.translation.iter().all(|v| v.is_finite())
            {
                return Err("checkpoint entity configuration does not match the scene".into());
            }
        }
        // Prepare a complete replacement before touching the current world.
        let (world, entities) = world_from(checkpoint.bodies);
        self.world = world;
        self.entities = entities;
        self.state = checkpoint.state;
        Ok(())
    }
}

#[cfg(test)]
fn valid_direction(direction: [f32; 2]) -> bool {
    direction.iter().all(|v| v.is_finite() && v.abs() <= 1.0)
        && direction[0] * direction[0] + direction[1] * direction[1] <= 1.00001
}

struct ArenaFrame {
    state: State,
    bodies: Vec<Body>,
}
impl ArenaFrame {
    fn event(&mut self, kind: &str, entity_id: &str, other: Option<&str>, message: &str) {
        if self.state.events.len() == MAX_EVENTS {
            self.state.events.remove(0);
        }
        self.state.events.push(GameEvent {
            tick: self.state.tick,
            kind: kind.into(),
            entity_id: entity_id.into(),
            other_id: other.map(str::to_owned),
            message: message.into(),
        });
    }

    fn tick(&mut self, input: InputFrame) {
        let mut bodies = self.bodies.clone();
        let player_index = bodies.iter().position(|b| b.player.is_some()).unwrap();
        let config = bodies[player_index].player.clone().unwrap();
        let player_id = self.state.player_id.clone();
        let tick = self.state.tick;
        let mut movement = [input.move_x, input.move_z];
        let length = (movement[0] * movement[0] + movement[1] * movement[1]).sqrt();
        if length > 1.0 {
            movement[0] /= length;
            movement[1] /= length;
        }
        if length > 0.001 {
            self.state.facing = normalize(movement);
        }
        if input.dash && tick >= self.state.dash_ready_tick {
            self.state.dash_ready_tick = tick.saturating_add(config.cooldown_ticks as u64);
            self.state.dash_until_tick = tick.saturating_add(config.dash_ticks as u64);
            self.state.dash_direction = self.state.facing;
            self.state.dash_hits.clear();
            self.event("dash_started", &player_id, None, "Dash activated");
        }
        let dashing = tick < self.state.dash_until_tick;
        let speed = if dashing {
            config.dash_speed
        } else {
            config.speed
        };
        if dashing {
            movement = self.state.dash_direction;
        }
        let obstacles: Vec<Body> = bodies
            .iter()
            .filter(|b| b.fixed && b.solid && b.visual.active)
            .cloned()
            .collect();
        let origin = bodies[player_index].visual.translation;
        let player_radius =
            bodies[player_index].visual.scale[0].max(bodies[player_index].visual.scale[2]) * 0.5;
        let delta = [movement[0] * speed * DT, movement[1] * speed * DT];
        let segments = ((delta[0].abs().max(delta[1].abs()) / 0.1).ceil() as usize).max(1);
        let mut position = origin;
        for _ in 0..segments {
            position = move_against_walls(
                position,
                [delta[0] / segments as f32, delta[1] / segments as f32],
                player_radius,
                &obstacles,
            );
            if dashing {
                for body in &mut bodies {
                    if body.enemy.is_some()
                        && body.visual.active
                        && distance2(position, body.visual.translation)
                            < (player_radius + body.visual.scale[0] * 0.5 + 0.15).powi(2)
                        && self.state.dash_hits.insert(body.visual.id.clone())
                    {
                        body.visual.active = false;
                        body.respawn_tick = Some(tick.saturating_add(480));
                        self.event(
                            "enemy_hit",
                            &body.visual.id,
                            Some(&player_id),
                            "Enemy disabled by dash",
                        );
                    }
                }
            }
        }
        bodies[player_index].visual.translation = position;

        for body in &mut bodies {
            if !body.visual.active {
                if body.respawn_tick.is_some_and(|t| tick >= t) {
                    body.visual.active = true;
                    body.visual.translation = body.spawn;
                    body.respawn_tick = None;
                    body.attack_ready_tick = tick.saturating_add(60);
                    self.event("respawn", &body.visual.id, None, "Entity returned to spawn");
                } else {
                    continue;
                }
            }
            if let Some(pickup) = &body.pickup
                && distance2(position, body.visual.translation) < (player_radius + 0.55).powi(2)
            {
                self.state.score = self.state.score.saturating_add(pickup.amount);
                self.state.collected.insert(body.visual.id.clone());
                body.visual.active = false;
                body.respawn_tick = (pickup.respawn_ticks > 0)
                    .then_some(tick.saturating_add(pickup.respawn_ticks as u64));
                self.event(
                    "pickup_collected",
                    &body.visual.id,
                    Some(&player_id),
                    "Signal collected",
                );
            }
            if let Some(enemy) = &body.enemy {
                let direction = normalize([
                    position[0] - body.visual.translation[0],
                    position[2] - body.visual.translation[2],
                ]);
                let radius = body.visual.scale[0].max(body.visual.scale[2]) * 0.5;
                body.visual.translation = move_against_walls(
                    body.visual.translation,
                    [
                        direction[0] * enemy.speed * DT,
                        direction[1] * enemy.speed * DT,
                    ],
                    radius,
                    &obstacles,
                );
                if !dashing
                    && tick >= body.attack_ready_tick
                    && distance2(position, body.visual.translation)
                        < (player_radius + radius).powi(2)
                {
                    self.state.player_health =
                        self.state.player_health.saturating_sub(enemy.damage);
                    body.attack_ready_tick = tick.saturating_add(60);
                    self.event(
                        "player_damaged",
                        &player_id,
                        Some(&body.visual.id),
                        "Contact damage",
                    );
                }
            }
        }
        if self.state.player_health == 0 {
            self.state.status = "lost".into();
            self.event(
                "game_lost",
                &player_id,
                None,
                "Signal lost. Reset to try again.",
            );
        } else {
            let pickups = bodies.iter().filter(|b| b.pickup.is_some()).count();
            if pickups > 0 && self.state.collected.len() == pickups {
                self.state.status = "won".into();
                self.event("game_won", &player_id, None, "All signals recovered");
            }
        }
        self.bodies = bodies;
    }
}

fn world_from(bodies: Vec<Body>) -> (World, BTreeMap<String, Entity>) {
    let mut world = World::new();
    let entities = bodies
        .into_iter()
        .map(|body| {
            let id = body.visual.id.clone();
            (id, world.spawn(body).id())
        })
        .collect();
    (world, entities)
}

fn normalize(v: [f32; 2]) -> [f32; 2] {
    let length = (v[0] * v[0] + v[1] * v[1]).sqrt();
    if length > 0.000_01 {
        [v[0] / length, v[1] / length]
    } else {
        [0.0, 0.0]
    }
}

fn distance2(a: [f32; 3], b: [f32; 3]) -> f32 {
    (a[0] - b[0]).powi(2) + (a[2] - b[2]).powi(2)
}

fn move_against_walls(
    mut position: [f32; 3],
    delta: [f32; 2],
    radius: f32,
    walls: &[Body],
) -> [f32; 3] {
    // Sweep each axis against the rounded rectangle formed by a static box and
    // the actor's radius. Crossing a thin obstacle is detected even if neither
    // endpoint intersects it. This also bounds work independently of speed/size.
    for (axis, movement) in [(0, delta[0]), (2, delta[1])] {
        let other = 2 - axis;
        let start = position[axis];
        let mut end = start + movement;
        for wall in walls {
            let center = wall.visual.translation;
            let scale = wall.visual.scale;
            let distance = ((position[other] - center[other]).abs() - scale[other] * 0.5).max(0.0);
            if distance >= radius {
                continue;
            }
            let reach = (radius * radius - distance * distance).max(0.0).sqrt();
            let low = center[axis] - scale[axis] * 0.5 - reach;
            let high = center[axis] + scale[axis] * 0.5 + reach;
            if start <= low && end > low {
                end = low;
            } else if start >= high && end < high {
                end = high;
            } else if start > low && start < high {
                // Overlapping spawns can leave toward the nearest edge, but
                // cannot move deeper into an obstacle.
                let toward_low = start - low <= high - start;
                if (toward_low && movement > 0.0) || (!toward_low && movement < 0.0) {
                    end = start;
                }
            }
        }
        position[axis] = end;
    }
    position
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_model::{EntityDef, sample_scene};
    use serde_json::json;

    #[test]
    fn arena_plugin_reuses_authored_descriptors_without_forging_asset_metadata() {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(ArenaPlugin).unwrap();
        let catalog = builder.catalog();
        for name in ["game.player@1", "game.enemy@1", "game.pickup@1"] {
            assert_eq!(catalog["components"][name]["asset_references"], json!([]));
            assert!(catalog["components"][name]["fields"].is_object());
        }
        let engine = builder.build(sample_scene(), 7).unwrap();
        assert!(engine.checkpoint().is_ok());
    }

    #[test]
    fn startup_role_classification_preserves_authored_visibility() {
        let mut scene = sample_scene();
        let entity = scene.entities.values_mut().next().unwrap();
        entity.components.insert(
            "engine.presentation@1".into(),
            json!({"active":false,"role":"authored"}),
        );

        let mut builder = EngineBuilder::new();
        builder.add_plugin(ArenaTypesPlugin).unwrap();
        let engine = builder.build(scene, 7).unwrap();
        let presentation = engine.presentation_ref().first().unwrap();

        assert!(!presentation.active);
        assert_eq!(presentation.role, "decoration");
    }

    #[test]
    fn future_arena_asset_declarations_cannot_be_silently_discarded() {
        let mut catalog = engine_model::default_registry().catalog();
        catalog["components"]["game.player@1"]["asset_references"] = json!([{
            "kind":"texture","path":[{"kind":"field","name":"portrait","optional":false}],
        }]);
        assert!(arena_component_descriptor(&catalog, "game.player@1").is_err());
    }

    fn controlled_scene() -> Scene {
        let mut scene = sample_scene();
        scene
            .entities
            .retain(|_, e| e.components.contains_key("game.player@1"));
        let player = scene.entities.values_mut().next().unwrap();
        player.components.get_mut("engine.transform3d@1").unwrap()["translation"] =
            json!([0.0, 0.5, 0.0]);
        scene
    }

    fn add(
        scene: &mut Scene,
        id: &str,
        position: [f32; 3],
        scale: [f32; 3],
        marker: Option<(&str, serde_json::Value)>,
    ) {
        let mut components = BTreeMap::from([
            (
                "engine.transform3d@1".into(),
                json!({"translation":position,"rotation":[0,0,0,1],"scale":scale}),
            ),
            (
                "engine.shape@1".into(),
                json!({"kind":"box","color":[1,0.5,0]}),
            ),
            (
                "engine.body@1".into(),
                json!({"kind":if marker.is_some(){"dynamic"}else{"static"},"solid":marker.is_none()}),
            ),
        ]);
        if let Some((name, value)) = marker {
            components.insert(name.into(), value);
        }
        scene.entities.insert(
            id.into(),
            EntityDef {
                label: "Test object".into(),
                parent: None,
                components,
            },
        );
    }

    #[test]
    fn ten_replays_and_checkpoint_restore_match_every_tick() {
        let mut scene = sample_scene();
        scene
            .entities
            .retain(|_, e| !e.components.contains_key("game.pickup@1"));
        for entity in scene.entities.values_mut() {
            if let Some(player) = entity.components.get_mut("game.player@1") {
                player["health"] = json!(10000);
            }
        }
        let tape: Vec<_> = (0..10_000)
            .map(|t| InputFrame {
                move_x: if t % 240 < 120 { 1.0 } else { -1.0 },
                move_z: if t % 360 < 180 { 0.5 } else { -0.5 },
                dash: t % 301 == 0,
            })
            .collect();
        let mut baseline = ArenaSimulation::new(scene.clone(), 17).unwrap();
        let mut expected = Vec::new();
        let mut checkpoint = None;
        for (index, input) in tape.iter().enumerate() {
            baseline.step(*input).unwrap();
            expected.push(baseline.snapshot().state_hash);
            if index == 1_999 {
                checkpoint = Some(baseline.checkpoint());
            }
        }
        for _ in 0..9 {
            let mut run = ArenaSimulation::new(scene.clone(), 17).unwrap();
            for (i, input) in tape.iter().enumerate() {
                run.step(*input).unwrap();
                assert_eq!(run.snapshot().state_hash, expected[i]);
            }
        }
        let mut restored = ArenaSimulation::new(scene, 999).unwrap();
        restored.restore(checkpoint.unwrap()).unwrap();
        for i in 2_000..tape.len() {
            restored.step(tape[i]).unwrap();
            assert_eq!(restored.snapshot().state_hash, expected[i]);
        }
    }

    #[test]
    fn invalid_input_and_corrupt_checkpoint_do_not_mutate_world() {
        let mut run = ArenaSimulation::new(controlled_scene(), 5).unwrap();
        let before = run.snapshot();
        assert!(
            run.step(InputFrame {
                move_x: f32::NAN,
                ..Default::default()
            })
            .is_err()
        );
        assert_eq!(before, run.snapshot());
        let mut checkpoint = run.checkpoint();
        checkpoint.state.score = 999;
        assert!(run.restore(checkpoint).is_err());
        assert_eq!(before, run.snapshot());
    }

    #[test]
    fn checkpoint_validates_directions_even_with_a_matching_checksum() {
        let mut run = ArenaSimulation::new(controlled_scene(), 5).unwrap();
        let before = run.snapshot();
        let mut checkpoint = run.checkpoint();
        checkpoint.state.dash_direction = [1_000_000.0, 0.0];
        checkpoint.checksum = digest(&(
            &checkpoint.format,
            &checkpoint.runtime,
            &checkpoint.scene_revision,
            &checkpoint.state,
            &checkpoint.bodies,
        ));
        assert!(run.restore(checkpoint).is_err());
        assert_eq!(before, run.snapshot());
    }

    #[test]
    fn checkpoint_uses_lossless_rng_and_preserves_large_valid_visual_transforms() {
        let mut scene = controlled_scene();
        let id = "00000000-0000-4000-8000-000000000104";
        scene.entities.insert(
            id.into(),
            EntityDef {
                label: "Distant decoration".into(),
                parent: None,
                components: BTreeMap::from([(
                    "engine.transform3d@1".into(),
                    json!({
                        "translation": [10000,0,0], "rotation":[0,0,0,1], "scale":[1000,1000,1000]
                    }),
                )]),
            },
        );
        scene.entities.insert(
            "00000000-0000-4000-8000-000000000105".into(),
            EntityDef {
                label: "Distant child".into(),
                parent: Some(id.into()),
                components: BTreeMap::from([(
                    "engine.transform3d@1".into(),
                    json!({
                        "translation": [10000,0,0], "rotation":[0,0,0,1], "scale":[1,1,1]
                    }),
                )]),
            },
        );
        let mut run = ArenaSimulation::new(scene, 5).unwrap();
        let before = run.snapshot();
        let serialized = serde_json::to_string(&run.checkpoint()).unwrap();
        let value: serde_json::Value = serde_json::from_str(&serialized).unwrap();
        assert!(value["state"]["rng"].is_string());
        run.restore(serde_json::from_str(&serialized).unwrap())
            .unwrap();
        assert_eq!(before, run.snapshot());
    }

    #[test]
    fn dash_cooldown_is_exact_and_misses_still_consume_it() {
        let mut run = ArenaSimulation::new(controlled_scene(), 1).unwrap();
        let dash = InputFrame {
            dash: true,
            ..Default::default()
        };
        run.step(dash).unwrap();
        let ready = run.snapshot().dash_ready_tick;
        assert_eq!(ready, 300);
        run.advance(299, dash).unwrap();
        assert_eq!(
            run.snapshot()
                .events
                .iter()
                .filter(|e| e.kind == "dash_started")
                .count(),
            1
        );
        run.step(dash).unwrap();
        assert_eq!(
            run.snapshot()
                .events
                .iter()
                .filter(|e| e.kind == "dash_started")
                .count(),
            2
        );
        assert_eq!(run.snapshot().dash_ready_tick, 600);
    }

    #[test]
    fn fast_dash_cannot_pass_through_thin_wall() {
        let mut scene = controlled_scene();
        add(
            &mut scene,
            "00000000-0000-4000-8000-000000000101",
            [1.5, 0.5, 0.0],
            [0.1, 1.0, 5.0],
            None,
        );
        let mut run = ArenaSimulation::new(scene, 1).unwrap();
        run.advance(
            20,
            InputFrame {
                move_x: 1.0,
                move_z: 0.0,
                dash: true,
            },
        )
        .unwrap();
        let player = run
            .snapshot()
            .entities
            .into_iter()
            .find(|e| e.role == "player")
            .unwrap();
        assert!(
            player.translation[0] < 1.2,
            "tunneled to {}",
            player.translation[0]
        );
    }

    #[test]
    fn tiny_actors_and_fast_enemies_cannot_tunnel() {
        let mut scene = controlled_scene();
        scene
            .entities
            .values_mut()
            .next()
            .unwrap()
            .components
            .get_mut("engine.transform3d@1")
            .unwrap()["scale"] = json!([0.001, 0.001, 0.001]);
        add(
            &mut scene,
            "00000000-0000-4000-8000-000000000101",
            [0.043, 0.5, 0.0],
            [0.001, 1.0, 5.0],
            None,
        );
        add(
            &mut scene,
            "00000000-0000-4000-8000-000000000102",
            [0.7, 0.5, 0.0],
            [0.001, 0.001, 0.001],
            Some(("game.enemy@1", json!({"speed":100.0,"damage":1}))),
        );
        let mut run = ArenaSimulation::new(scene, 1).unwrap();
        run.step(InputFrame {
            move_x: 1.0,
            ..Default::default()
        })
        .unwrap();
        let snapshot = run.snapshot();
        let player = snapshot
            .entities
            .iter()
            .find(|e| e.role == "player")
            .unwrap();
        let enemy = snapshot
            .entities
            .iter()
            .find(|e| e.role == "enemy")
            .unwrap();
        assert!(player.translation[0] <= 0.0421, "tiny player crossed wall");
        assert!(enemy.translation[0] >= 0.0439, "fast enemy crossed wall");
    }

    #[test]
    fn enemy_is_hit_once_per_dash_activation() {
        let mut scene = controlled_scene();
        add(
            &mut scene,
            "00000000-0000-4000-8000-000000000102",
            [0.7, 0.5, 0.0],
            [0.8, 0.8, 0.8],
            Some(("game.enemy@1", json!({"speed":0.1,"damage":1}))),
        );
        let mut run = ArenaSimulation::new(scene, 1).unwrap();
        run.advance(
            12,
            InputFrame {
                move_x: 1.0,
                move_z: 0.0,
                dash: true,
            },
        )
        .unwrap();
        assert_eq!(
            run.snapshot()
                .events
                .iter()
                .filter(|e| e.kind == "enemy_hit")
                .count(),
            1
        );
        assert_eq!(
            run.snapshot().player_health,
            run.original_bodies
                .iter()
                .find_map(|b| b.player.as_ref())
                .unwrap()
                .health
        );
    }

    #[test]
    fn collectible_events_and_win_condition_are_observable() {
        let mut scene = controlled_scene();
        add(
            &mut scene,
            "00000000-0000-4000-8000-000000000103",
            [0.1, 0.5, 0.0],
            [0.4, 0.4, 0.4],
            Some(("game.pickup@1", json!({"amount":3,"respawn_ticks":0}))),
        );
        let mut run = ArenaSimulation::new(scene, 1).unwrap();
        run.step(InputFrame::default()).unwrap();
        assert_eq!(run.snapshot().score, 3);
        assert_eq!(run.snapshot().status, "won");
        assert!(
            run.snapshot()
                .events
                .iter()
                .any(|e| e.kind == "pickup_collected")
        );
    }

    #[test]
    fn changing_presentation_reads_does_not_advance_simulation() {
        let mut run = ArenaSimulation::new(controlled_scene(), 1).unwrap();
        let before = run.snapshot();
        for _ in 0..200 {
            let _ = run.snapshot();
        }
        assert_eq!(before, run.snapshot());
        run.advance(
            120,
            InputFrame {
                move_x: 1.0,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(run.snapshot().tick, 120);
    }
}

use engine_core::{
    EngineBuilder, EngineWorld, InputState, Plugin, Presentation, SystemDescriptor, TickContext,
    Transform,
};

impl InputFrame {
    pub fn into_input_state(self) -> Result<InputState, String> {
        self.validate()?;
        Ok(InputState {
            actions: BTreeMap::from([
                ("move_x".into(), self.move_x),
                ("move_z".into(), self.move_z),
                ("dash".into(), if self.dash { 1. } else { 0. }),
            ]),
            messages: Vec::new(),
        })
    }
}

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct ActorState {
    spawn: [f32; 3],
    attack_ready_tick: u64,
    respawn_tick: Option<u64>,
}

/// Register the game's authored types without enabling its systems.
/// Useful for static scene editing and for building a different composition.
pub struct ArenaTypesPlugin;
impl Plugin for ArenaTypesPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        builder.register_action("move_x", "Arena horizontal movement axis", -1., 1.)?;
        builder.register_action("move_z", "Arena depth movement axis", -1., 1.)?;
        builder.register_action(
            "dash",
            "Arena dash button: zero released, positive held",
            0.,
            1.,
        )?;
        let catalog = engine_model::default_registry().catalog();
        builder.register_component::<PlayerConfig>(
            "game.player@1",
            arena_component_descriptor(&catalog, "game.player@1")?,
            |v| validate_authored("game.player@1", v),
        )?;
        builder.register_component::<EnemyConfig>(
            "game.enemy@1",
            arena_component_descriptor(&catalog, "game.enemy@1")?,
            |v| validate_authored("game.enemy@1", v),
        )?;
        builder.register_component::<PickupConfig>(
            "game.pickup@1",
            arena_component_descriptor(&catalog, "game.pickup@1")?,
            |v| validate_authored("game.pickup@1", v),
        )?;
        builder
            .model_registry_mut()
            .register_scene_validator("game.arena.rules@1", engine_model::arena_scene_rules)?;
        builder.add_startup_system(
            SystemDescriptor::new("arena.presentation").writes("engine.presentation@1"),
            decorate,
        )?;
        Ok(())
    }
}
fn arena_component_descriptor(
    catalog: &serde_json::Value,
    name: &str,
) -> Result<serde_json::Value, String> {
    let mut descriptor = catalog["components"][name].clone();
    let fields = descriptor
        .as_object_mut()
        .ok_or_else(|| format!("Missing authored descriptor for {name}"))?;
    // The catalog owns this metadata; raw registration cannot assert it. Arena
    // currently has no asset fields. Fail explicitly if that contract changes,
    // so future dependencies must be registered through the typed API.
    if fields.remove("asset_references") != Some(serde_json::json!([])) {
        return Err(format!(
            "Arena component {name} must explicitly register its asset references"
        ));
    }
    Ok(descriptor)
}
fn validate_authored(kind: &str, value: &impl Serialize) -> Result<(), String> {
    let value = serde_json::to_value(value).map_err(|e| e.to_string())?;
    static REGISTRY: std::sync::OnceLock<engine_model::ComponentRegistry> =
        std::sync::OnceLock::new();
    let diagnostics = REGISTRY
        .get_or_init(engine_model::default_registry)
        .validate_component(kind, &value);
    if diagnostics.is_empty() {
        Ok(())
    } else {
        Err(serde_json::to_string(&diagnostics).unwrap())
    }
}
fn decorate(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    for id in world.ids() {
        // Arena owns role classification, but visibility is an authored
        // presentation choice. Startup must not reactivate intentionally hidden entities.
        let active = world
            .get::<Presentation>(&id)
            .is_none_or(|value| value.active);
        let role = if world.get::<PlayerConfig>(&id).is_some() {
            "player"
        } else if world.get::<EnemyConfig>(&id).is_some() {
            "enemy"
        } else if world.get::<PickupConfig>(&id).is_some() {
            "pickup"
        } else if world.get::<engine_core::Body>(&id).is_some() {
            "obstacle"
        } else {
            "decoration"
        };
        world.insert(
            &id,
            Presentation {
                active,
                role: role.into(),
            },
        )?;
    }
    Ok(())
}

/// Arena rules run as an ordinary registered system over the generic engine World.
/// Persistent state is registered as typed components/resources and checkpointed
/// by the kernel; no private ECS world participates in the running plugin.
pub struct ArenaPlugin;
impl Plugin for ArenaPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        ArenaTypesPlugin.build(builder)?;
        builder.register_component::<ActorState>("game.arena.actor_state@1",serde_json::json!({"scope":"runtime","fields":{"spawn":{"type":"number_array","length":3},"attack_ready_tick":{"type":"integer"},"respawn_tick":{"type":"integer_or_null"}}}),|state|if state.spawn.iter().all(|v|v.is_finite())&&state.attack_ready_tick<=MAX_TICK+36_000&&state.respawn_tick.is_none_or(|t|t<=MAX_TICK+36_000){Ok(())}else{Err("Invalid actor state".into())})?;
        let initial = State {
            tick: 0,
            seed: 0,
            rng: 1,
            score: 0,
            player_health: 0,
            player_id: String::new(),
            dash_ready_tick: 0,
            dash_until_tick: 0,
            facing: [0., -1.],
            dash_direction: [0., -1.],
            dash_hits: BTreeSet::new(),
            collected: BTreeSet::new(),
            status: "uninitialized".into(),
            events: vec![],
        };
        builder.register_resource("game.arena.state@1", initial, validate_state)?;
        builder.add_startup_system(
            SystemDescriptor::new("arena.initialize")
                .after("arena.presentation")
                .writes("game.arena.state@1")
                .writes("game.arena.actor_state@1"),
            initialize_arena,
        )?;
        builder.add_system(
            SystemDescriptor::new("arena.gameplay")
                .reads("game.player@1")
                .reads("game.enemy@1")
                .reads("game.pickup@1")
                .writes("engine.transform3d@1")
                .writes("engine.presentation@1")
                .writes("game.arena.state@1"),
            update_arena,
        )?;
        builder.add_restore_validator(validate_arena_world);
        Ok(())
    }
}
fn validate_state(state: &State) -> Result<(), String> {
    let direction = |v: [f32; 2]| {
        v.iter().all(|n| n.is_finite())
            && ((v[0] as f64).powi(2) + (v[1] as f64).powi(2) - 1.).abs() < 0.001
    };
    if state.tick > MAX_TICK
        || state.seed > u32::MAX as u64
        || state.player_health > 10000
        || state.events.len() > MAX_EVENTS
        || !direction(state.facing)
        || !direction(state.dash_direction)
        || !["uninitialized", "running", "won", "lost"].contains(&state.status.as_str())
    {
        Err("Invalid arena resource state".into())
    } else {
        Ok(())
    }
}
fn initialize_arena(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    let mut scene = world.scene()?;
    let legacy = engine_model::default_registry();
    for entity in scene.entities.values_mut() {
        entity.components.retain(|name, _| legacy.contains(name));
    }
    let initial = ArenaSimulation::new(scene, world.seed())?;
    for body in initial.bodies() {
        world.insert(
            &body.visual.id,
            ActorState {
                spawn: body.spawn,
                attack_ready_tick: body.attack_ready_tick,
                respawn_tick: None,
            },
        )?;
    }
    *world
        .resource_mut::<State>()
        .ok_or("Arena resource not registered")? = initial.state;
    Ok(())
}
fn validate_arena_world(world: &EngineWorld) -> Result<(), String> {
    let state = world.resource::<State>().ok_or("Arena resource missing")?;
    validate_state(state)?;
    if state.status == "uninitialized"
        || state.tick != world.tick()
        || world.get::<PlayerConfig>(&state.player_id).is_none()
        || world.query::<PlayerConfig>().len() != 1
    {
        return Err("Arena checkpoint player/tick invariant failed".into());
    }
    for id in &state.collected {
        if world.get::<PickupConfig>(id).is_none() {
            return Err("Collected ID is not a pickup".into());
        }
    }
    for id in &state.dash_hits {
        if world.get::<EnemyConfig>(id).is_none() {
            return Err("Dash hit ID is not an enemy".into());
        }
    }
    Ok(())
}
fn update_arena(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let mut state = world
        .resource::<State>()
        .ok_or("Missing arena state")?
        .clone();
    state.tick = context.tick;
    if state.status != "running" {
        state.tick = context.tick + 1;
        *world.resource_mut::<State>().unwrap() = state;
        return Ok(());
    }
    let mut bodies = vec![];
    for visual in world.presentation()? {
        let id = &visual.id;
        let physical = world.get::<engine_core::Body>(id);
        let actor = world.get::<ActorState>(id).cloned().unwrap_or(ActorState {
            spawn: visual.translation,
            attack_ready_tick: context.tick,
            respawn_tick: None,
        });
        bodies.push(Body {
            solid: physical.is_some_and(|p| p.solid),
            fixed: physical.is_some_and(|p| p.kind == "static"),
            spawn: actor.spawn,
            player: world.get::<PlayerConfig>(id).cloned(),
            enemy: world.get::<EnemyConfig>(id).cloned(),
            pickup: world.get::<PickupConfig>(id).cloned(),
            attack_ready_tick: actor.attack_ready_tick,
            respawn_tick: actor.respawn_tick,
            visual,
        });
    }
    if bodies.iter().filter(|body| body.player.is_some()).count() != 1 {
        return Err("Arena requires exactly one live player component".into());
    }
    let mut frame = ArenaFrame { state, bodies };
    frame.tick(InputFrame {
        move_x: context.input.action("move_x"),
        move_z: context.input.action("move_z"),
        dash: context.input.action("dash") > 0.,
    });
    frame.state.tick = context.tick + 1;
    for event in frame.state.events.iter().filter(|e| e.tick == context.tick) {
        if event.kind == "respawn" {
            world.mark_presentation_discontinuity();
        }
        world.emit(
            &event.kind,
            &event.entity_id,
            event.other_id.as_deref(),
            &event.message,
        );
    }
    for body in frame.bodies {
        if (body.player.is_some() || body.enemy.is_some() || body.pickup.is_some())
            && let Some(transform) = world.get_mut::<Transform>(&body.visual.id)
        {
            transform.translation = body.visual.translation;
        }
        world.insert(
            &body.visual.id,
            Presentation {
                active: body.visual.active,
                role: body.visual.role,
            },
        )?;
        world.insert(
            &body.visual.id,
            ActorState {
                spawn: body.spawn,
                attack_ready_tick: body.attack_ready_tick,
                respawn_tick: body.respawn_tick,
            },
        )?;
    }
    *world.resource_mut::<State>().unwrap() = frame.state;
    Ok(())
}

pub fn compatibility_snapshot(engine: &engine_core::Engine) -> Result<Snapshot, String> {
    let snapshot = engine.snapshot()?;
    let state = engine.world().resource::<State>();
    Ok(Snapshot {
        tick: snapshot.tick,
        seed: snapshot.seed,
        score: state.map_or(0, |s| s.score),
        player_health: state.map_or(0, |s| s.player_health),
        dash_ready_tick: state.map_or(0, |s| s.dash_ready_tick),
        dash_until_tick: state.map_or(0, |s| s.dash_until_tick),
        player_id: state.map_or_else(String::new, |s| s.player_id.clone()),
        status: if snapshot.fault.is_some() {
            "faulted".into()
        } else {
            state.map_or_else(|| "running".into(), |s| s.status.clone())
        },
        scene_revision: snapshot.scene_revision,
        state_hash: snapshot.state_hash,
        entities: snapshot.entities,
        events: state.map_or(snapshot.events, |s| s.events.clone()),
    })
}
