//! An ordinary game crate: engine registration, game rules and checkpointed state.
//! No arena module and no changes to the kernel are required.
use engine_core::{
    Component, EngineBuilder, EngineWorld, Plugin, SystemDescriptor, TickContext, Transform,
};
use engine_features::{AudioSource, play_audio, stop_audio};
use engine_physics::RigidBody;
use glam::Vec3;
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const STATE: &str = "workshop.state@1";
pub const MARBLE: &str = "workshop.marble@1";
pub const LAUNCHER: &str = "10000000-0000-4000-8000-000000000010";
pub const TARGET: &str = "10000000-0000-4000-8000-000000000011";
pub const CHIME: &str = "10000000-0000-4000-8000-000000000012";
const GOAL: u32 = 6;
const LANES: [f32; 3] = [0., -2., 2.];

#[derive(Component, Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Marble {
    pub slot: u32,
    pub live: bool,
    pub fired_tick: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkshopState {
    pub score: u32,
    pub shots: u32,
    pub misses: u32,
    pub aim_x: f32,
    pub target_x: f32,
    pub next_slot: u32,
    pub ready_tick: u64,
    pub launch_held: bool,
    pub completed: bool,
    pub status: String,
}
impl Default for WorkshopState {
    fn default() -> Self {
        Self {
            score: 0,
            shots: 0,
            misses: 0,
            aim_x: 0.,
            target_x: 0.,
            next_slot: 0,
            ready_tick: 0,
            launch_held: false,
            completed: false,
            status: "Aim at the amber gate. Deliver six marbles.".into(),
        }
    }
}

pub struct WorkshopPlugin;
impl Plugin for WorkshopPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        builder.register_component::<Marble>(
            MARBLE,
            json!({
                "requires": ["engine.transform3d@1", "engine.rigid_body@1"],
                "fields": {
                    "slot": {"type":"integer","minimum":0,"maximum":7},
                    "live": {"type":"boolean"},
                    "fired_tick": {"type":"integer","minimum":0,"maximum":engine_core::MAX_TICK}
                }
            }),
            |value| {
                if value.slot < 8 && value.fired_tick <= engine_core::MAX_TICK {
                    Ok(())
                } else {
                    Err("Marble slot/timer exceeds its game contract".into())
                }
            },
        )?;
        builder.register_resource(STATE, WorkshopState::default(), |state| {
            if state.score > GOAL
                || !state.aim_x.is_finite()
                || state.aim_x.abs() > 3.
                || !LANES.contains(&state.target_x)
                || state.next_slot >= 8
                || state.ready_tick > engine_core::MAX_TICK
                || state.status.len() > 256
                || state.completed != (state.score == GOAL)
            {
                Err("Invalid workshop save state".into())
            } else {
                Ok(())
            }
        })?;
        builder.register_action("aim", "Move the launcher horizontally", -1., 1.)?;
        builder.register_action("launch", "Launch one marble on a new press", 0., 1.)?;
        builder.add_startup_system(
            SystemDescriptor::new("workshop.initialize")
                .after("features.initialize")
                .before("physics.initialize")
                .reads(MARBLE),
            initialize,
        )?;
        builder.add_system(
            SystemDescriptor::new("workshop.controls")
                .after("features.animation")
                .before("physics.step")
                .writes(STATE)
                .writes(MARBLE)
                .writes("engine.transform3d@1")
                .writes(engine_physics::RIGID_BODY),
            controls,
        )?;
        builder.add_system(
            SystemDescriptor::new("workshop.deliveries")
                .after("physics.step")
                .before("features.audio")
                .before("features.ui")
                .reads("engine.transform3d@1")
                .writes(STATE)
                .writes(MARBLE)
                .writes(engine_features::AUDIO_STATE),
            deliveries,
        )?;
        Ok(())
    }
}

pub fn build() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    // This order lets FeaturesPlugin put authored animation before Rapier.
    builder.add_plugin(engine_physics::PhysicsPlugin)?;
    builder.add_plugin(engine_features::FeaturesPlugin)?;
    builder.add_plugin(WorkshopPlugin)?;
    Ok(builder)
}

pub fn application() -> Result<EngineBuilder, String> {
    let mut builder = build()?;
    builder.set_application_identity(
        option_env!("ENGINE_PROJECT_BUILD_ID").unwrap_or("kinetic-workshop-local-tests"),
    )?;
    if let Some(identity) = option_env!("ENGINE_PROJECT_AUTHORING_ID") {
        builder.set_authoring_identity(identity)?;
    }
    Ok(builder)
}

fn initialize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    let mut slots: Vec<_> = world
        .query::<Marble>()
        .iter()
        .map(|id| world.get::<Marble>(id).unwrap().slot)
        .collect();
    slots.sort_unstable();
    if slots != (0..8).collect::<Vec<_>>() {
        return Err(
            "Workshop requires exactly eight marble prefab instances, slots 0 through 7".into(),
        );
    }
    if world.get::<Transform>(LAUNCHER).is_none()
        || world.get::<Transform>(TARGET).is_none()
        || world.get::<AudioSource>(CHIME).is_none()
    {
        return Err("Workshop launcher, gate or chime is missing".into());
    }
    Ok(())
}

fn controls(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let mut state = world
        .resource::<WorkshopState>()
        .ok_or("Missing workshop resource")?
        .clone();
    state.aim_x = (state.aim_x + context.input.action("aim") * 3. * context.dt).clamp(-3., 3.);
    world
        .get_mut::<Transform>(LAUNCHER)
        .ok_or("Missing launcher")?
        .translation[0] = state.aim_x;
    let pressed = context.input.action("launch") > 0.5;
    if pressed && !state.launch_held && context.tick >= state.ready_tick && !state.completed {
        let id = world
            .query::<Marble>()
            .into_iter()
            .find(|id| world.get::<Marble>(id).unwrap().slot == state.next_slot)
            .ok_or("Marble pool is incomplete")?;
        let parent_inverse = world
            .parent(&id)
            .map(|parent| world.world_matrix(parent))
            .transpose()?
            .unwrap_or(glam::Mat4::IDENTITY)
            .inverse();
        let mut transform = world
            .get::<Transform>(&id)
            .ok_or("Marble has no transform")?
            .clone();
        transform.translation = parent_inverse
            .transform_point3(Vec3::new(state.aim_x, 1.15, -3.8))
            .to_array();
        transform.rotation = [0., 0., 0., 1.];
        let mut body = world
            .get::<RigidBody>(&id)
            .ok_or("Marble has no body")?
            .clone();
        body.velocity = [0., 1.5, 8.];
        body.gravity_scale = 1.;
        world.insert(&id, transform)?;
        world.insert(&id, body)?;
        let mut marble = world.get::<Marble>(&id).unwrap().clone();
        marble.live = true;
        marble.fired_tick = context.tick;
        world.insert(&id, marble)?;
        state.next_slot = (state.next_slot + 1) % 8;
        state.shots = state.shots.saturating_add(1);
        state.ready_tick = context.tick.saturating_add(45).min(engine_core::MAX_TICK);
        state.status = "Marble in flight — line up the next delivery.".into();
        world.emit("workshop.launched", &id, Some(LAUNCHER), "Marble launched");
    }
    state.launch_held = pressed;
    *world.resource_mut::<WorkshopState>().unwrap() = state;
    Ok(())
}

fn deliveries(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let mut state = world
        .resource::<WorkshopState>()
        .ok_or("Missing workshop resource")?
        .clone();
    let mut chime = false;
    for id in world.query::<Marble>() {
        let mut marble = world.get::<Marble>(&id).unwrap().clone();
        if !marble.live {
            continue;
        }
        let position = world.world_matrix(&id)?.transform_point3(Vec3::ZERO);
        let arrived = position.z >= 2.8;
        let expired = context.tick.saturating_sub(marble.fired_tick) > 360 || position.y < -3.;
        if !arrived && !expired {
            continue;
        }
        marble.live = false;
        world.insert(&id, marble)?;
        if arrived && (position.x - state.target_x).abs() < 0.65 && !state.completed {
            state.score += 1;
            state.completed = state.score == GOAL;
            state.target_x = LANES[state.score as usize % LANES.len()];
            state.status = if state.completed {
                "Workshop complete! Six clean deliveries. Save your result.".into()
            } else {
                "Delivered! Follow the amber gate to its next lane.".into()
            };
            chime = true;
            world.emit(
                "workshop.delivered",
                &id,
                Some(TARGET),
                "Correct lane delivery",
            );
        } else if !state.completed {
            state.misses = state.misses.saturating_add(1);
            state.status = "Missed the amber lane. Adjust aim and try again.".into();
            world.emit(
                "workshop.missed",
                &id,
                Some(TARGET),
                "Delivery missed its lane",
            );
        }
    }
    world
        .get_mut::<Transform>(TARGET)
        .ok_or("Missing target")?
        .translation[0] = state.target_x;
    world
        .get_mut::<Transform>(CHIME)
        .ok_or("Missing chime transform")?
        .translation[0] = state.target_x;
    if chime {
        stop_audio(world, CHIME)?;
        play_audio(world, CHIME)?;
    }
    *world.resource_mut::<WorkshopState>().unwrap() = state;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::InputState;
    use engine_model::Scene;
    use std::collections::BTreeMap;
    fn engine() -> engine_core::Engine {
        let builder = build().unwrap();
        let scene = Scene::from_json_with_registry(
            include_str!("../../scenes/main.scene.json"),
            builder.model_registry(),
        )
        .unwrap();
        builder.build(scene, 17).unwrap()
    }
    fn input(aim: f32, launch: bool) -> InputState {
        InputState {
            actions: BTreeMap::from([
                ("aim".into(), aim),
                ("launch".into(), if launch { 1. } else { 0. }),
            ]),
         messages: Vec::new(),}
    }
    #[test]
    fn a_delivery_updates_custom_state_ui_and_audio() {
        let mut engine = engine();
        engine.step(input(0., true)).unwrap();
        for _ in 0..90 {
            engine.step(input(0., false)).unwrap();
        }
        let state = engine.world().resource::<WorkshopState>().unwrap();
        assert_eq!((state.shots, state.score, state.target_x), (1, 1, -2.));
        let snapshot = engine.snapshot().unwrap();
        assert!(
            snapshot
                .events
                .iter()
                .any(|event| event.kind == "workshop.delivered")
        );
        assert!(
            engine
                .world()
                .get::<engine_features::AudioState>(CHIME)
                .unwrap()
                .generation
                >= 2
        );
        assert_eq!(
            engine
                .world()
                .get::<engine_features::UiState>("10000000-0000-4000-8000-000000000102")
                .unwrap()
                .text,
            "DELIVERIES  1 / 6"
        );
    }
    #[test]
    fn held_input_cannot_auto_fire_and_checkpoints_resume_physics() {
        let mut original = engine();
        for _ in 0..23 {
            original.step(input(0., true)).unwrap();
        }
        let wire = serde_json::to_string(&original.checkpoint().unwrap()).unwrap();
        let mut resumed = engine();
        resumed
            .restore(serde_json::from_str(&wire).unwrap())
            .unwrap();
        for _ in 0..100 {
            original.step(input(0., true)).unwrap();
            resumed.step(input(0., true)).unwrap();
        }
        assert_eq!(
            original.world().resource::<WorkshopState>().unwrap().shots,
            1
        );
        assert_eq!(
            original.snapshot().unwrap().state_hash,
            resumed.snapshot().unwrap().state_hash
        );
    }
    #[test]
    fn a_player_can_complete_all_six_deliveries() {
        let mut engine = engine();
        for _ in 0..900 {
            let state = engine.world().resource::<WorkshopState>().unwrap();
            if state.completed {
                break;
            }
            let difference = state.target_x - state.aim_x;
            let live = engine
                .world()
                .query::<Marble>()
                .iter()
                .any(|id| engine.world().get::<Marble>(id).unwrap().live);
            let launch = !live
                && difference.abs() < 0.025
                && engine.tick() >= state.ready_tick
                && !state.launch_held;
            engine
                .step(input((difference / 0.05).clamp(-1., 1.), launch))
                .unwrap();
        }
        let state = engine.world().resource::<WorkshopState>().unwrap();
        assert!(state.completed, "game failed to finish: {state:?}");
        assert_eq!((state.score, state.shots, state.misses), (6, 6, 0));
    }

    #[test]
    fn prefab_metadata_matches_the_real_expansion() {
        let builder = build().unwrap();
        let scene = Scene::from_json_with_registry(
            include_str!("../../scenes/main.scene.json"),
            builder.model_registry(),
        )
        .unwrap();
        let template: engine_features::PrefabTemplate =
            serde_json::from_str(include_str!("../../prefabs/marble.prefab.json")).unwrap();
        for (id, entity) in &scene.entities {
            let Some(value) = entity.components.get(engine_features::PREFAB_INSTANCE) else {
                continue;
            };
            let link: engine_features::PrefabLink = serde_json::from_value(value.clone()).unwrap();
            let instance = engine_features::PrefabInstance {
                id: id.clone(),
                template_id: template.id.clone(),
                parent: entity.parent.clone(),
                transform: serde_json::from_value(
                    entity.components["engine.transform3d@1"].clone(),
                )
                .unwrap(),
                source: link.source.clone(),
                overrides: link.overrides.clone(),
            };
            let expanded =
                engine_features::expand_prefab(&template, &instance, builder.model_registry())
                    .unwrap();
            assert_eq!(link.template_revision, expanded.template_revision);
            for (child, definition) in expanded.entities {
                assert_eq!(
                    engine_core::canonical_hash(&scene.entities[&child]).unwrap(),
                    engine_core::canonical_hash(&definition).unwrap(),
                    "Prefab child {child} differs from its engine expansion"
                );
            }
        }
    }
}
