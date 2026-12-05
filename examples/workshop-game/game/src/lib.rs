//! An ordinary game crate: engine registration, game rules and checkpointed state.
//! No arena module and no changes to the kernel are required.
use engine_core::time::{PausePolicy, TimeDomain, TimePlugin, TimerId, TimerOutcome};
use engine_core::{
    Component, EngineBuilder, EngineWorld, Plugin, SystemDescriptor, TickContext, Transform,
};
use engine_features::{AudioSource, play_audio, stop_audio};
use engine_physics::RigidBody;
use glam::Vec3;
use serde::{Deserialize, Serialize};
use serde_json::json;

mod panel;

pub const STATE: &str = "workshop.state@1";
pub const MARBLE: &str = "workshop.marble@1";
pub const LAUNCHER: &str = "10000000-0000-4000-8000-000000000010";
pub const TARGET: &str = "10000000-0000-4000-8000-000000000011";
pub const CHIME: &str = "10000000-0000-4000-8000-000000000012";
const GOAL: u32 = 6;
pub const FOCUS_DURATION: u32 = 180;
pub const FOCUS_COOLDOWN: u32 = 360;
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
    pub focus_held: bool,
    pub focus_timer: Option<TimerId>,
    pub focus_active_ticks: u32,
    pub focus_cooldown_ticks: u32,
    pub focus_activations: u32,
    pub focus_status: String,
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
            focus_held: false,
            focus_timer: None,
            focus_active_ticks: 0,
            focus_cooldown_ticks: 0,
            focus_activations: 0,
            focus_status: "FOCUS READY / F".into(),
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
                || state.focus_active_ticks > FOCUS_DURATION
                || state.focus_cooldown_ticks > FOCUS_COOLDOWN
                || (state.focus_active_ticks > 0 && state.focus_cooldown_ticks > 0)
                || state.focus_timer.is_some()
                    != (state.focus_active_ticks > 0 || state.focus_cooldown_ticks > 0)
                || state.focus_status.len() > 64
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
        builder.register_action("focus", "Widen the delivery gate for three seconds", 0., 1.)?;
        builder.enable_player_controls("pause")?;
        panel::register(builder)?;
        let startup = SystemDescriptor::new("workshop.initialize")
            .before("physics.initialize")
            .reads(MARBLE);
        #[cfg(not(feature = "focused-composition"))]
        let startup = startup.after("features.initialize");
        #[cfg(feature = "focused-composition")]
        let startup = startup
            .after("animation.initialize")
            .after("audio.initialize")
            .after("ui.initialize")
            .after("input.validate");
        builder.add_startup_system(startup, initialize)?;
        builder.add_system(
            SystemDescriptor::new("workshop.controls")
                .after("features.animation")
                .before("physics.step")
                .writes(STATE)
                .writes("engine.time_domains@1")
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
    // Install Rapier first so either animation player orders clips before the physics step.
    builder.add_plugin(engine_physics::PhysicsPlugin)?;
    #[cfg(not(feature = "focused-composition"))]
    builder.add_plugin(engine_features::FeaturesPlugin)?;
    #[cfg(feature = "focused-composition")]
    {
        use engine_features::{
            AnimationPlugin, AudioPlugin, InputPlugin, PrefabTypesPlugin, PropertyTargetsPlugin,
            TweenPlugin, UiPlugin,
        };
        builder.add_plugin(PrefabTypesPlugin)?;
        builder.add_plugin(AnimationPlugin)?;
        builder.add_plugin(AudioPlugin)?;
        builder.add_plugin(InputPlugin)?;
        builder.add_plugin(UiPlugin)?;
        builder.add_plugin(PropertyTargetsPlugin)?;
        builder.add_plugin(TweenPlugin)?;
    }
    builder.add_plugin(TimePlugin {
        domains: vec![TimeDomain {
            name: "game".into(),
            pause_policy: PausePolicy::FollowPlayer,
            scale: 1024,
        }],
    })?;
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
    // Consume and retire each one-shot before requesting the next. Repeated
    // activations retain one live timer, without accumulating terminal tickets.
    // This game keeps its gameplay domain at the registered fixed 1x speed;
    // remaining tick counts are sampled for the HUD at that same boundary.
    if let Some(timer) = state.focus_timer {
        let was_active = state.focus_active_ticks > 0;
        state.focus_active_ticks = state.focus_active_ticks.saturating_sub(1);
        state.focus_cooldown_ticks = state.focus_cooldown_ticks.saturating_sub(1);
        let observation = world.timer(timer).ok_or("Missing focus timer")?;
        if observation.outcome != TimerOutcome::Active {
            let outcome = world
                .take_timer_observation(timer)
                .ok_or("Missing focus timer")?;
            state.focus_timer = None;
            if outcome.pending_firings > 0 && was_active {
                state.focus_cooldown_ticks = FOCUS_COOLDOWN;
                state.focus_timer =
                    Some(world.start_timer("game", FOCUS_COOLDOWN as u64, None, None)?);
            }
            state.focus_active_ticks = 0;
        }
    }
    let panel_open = panel::is_open(world);
    let focus_pressed = context.input.action("focus") > 0.5;
    if focus_pressed
        && !state.focus_held
        && state.focus_timer.is_none()
        && !state.completed
        && !panel_open
    {
        state.focus_timer = Some(world.start_timer("game", FOCUS_DURATION as u64, None, None)?);
        state.focus_active_ticks = FOCUS_DURATION;
        state.focus_activations = state.focus_activations.saturating_add(1);
        world.emit(
            "workshop.focus",
            LAUNCHER,
            Some(TARGET),
            "Delivery gate widened",
        );
    }
    state.focus_held = focus_pressed;
    state.focus_status = if state.focus_active_ticks > 0 {
        format!("FOCUS ACTIVE / {}s", state.focus_active_ticks.div_ceil(60))
    } else if state.focus_cooldown_ticks > 0 {
        format!(
            "FOCUS RECHARGING / {}s",
            state.focus_cooldown_ticks.div_ceil(60)
        )
    } else {
        "FOCUS READY / F".into()
    };
    world
        .get_mut::<Transform>(TARGET)
        .ok_or("Missing target")?
        .scale[0] = if state.focus_active_ticks > 0 {
        2.75
    } else {
        1.55
    };
    let aim = if panel_open {
        0.
    } else {
        context.input.action("aim")
    };
    state.aim_x = (state.aim_x + aim * 3. * context.dt).clamp(-3., 3.);
    world
        .get_mut::<Transform>(LAUNCHER)
        .ok_or("Missing launcher")?
        .translation[0] = state.aim_x;
    let pressed = context.input.action("launch") > 0.5;
    if pressed
        && !state.launch_held
        && context.tick >= state.ready_tick
        && !state.completed
        && !panel_open
    {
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
        let tolerance = if state.focus_active_ticks > 0 {
            1.25
        } else {
            0.65
        };
        if arrived && (position.x - state.target_x).abs() < tolerance && !state.completed {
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
    // Read authored content at test runtime so scene edits can reuse the game binary.
    fn authored(relative: &str) -> String {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join(relative);
        std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
    }

    fn engine() -> engine_core::Engine {
        let builder = build().unwrap();
        let scene = Scene::from_json_with_registry(
            &authored("scenes/main.scene.json"),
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
            messages: Vec::new(),
        }
    }
    #[test]
    fn factory_installs_the_selected_gameplay_domains() {
        let builder = build().unwrap();
        let registry = builder.model_registry();
        assert!(registry.contains(engine_features::ANIMATION));
        assert!(registry.contains(engine_features::PREFAB_INSTANCE));
        assert_eq!(
            registry.contains(engine_features::NAVIGATION_MESH),
            !cfg!(feature = "focused-composition")
        );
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

    fn focus_input(focus: bool) -> InputState {
        InputState {
            actions: BTreeMap::from([("focus".into(), if focus { 1. } else { 0. })]),
            messages: Vec::new(),
        }
    }

    #[test]
    fn focus_widens_delivery_then_expires_and_requires_a_fresh_ready_press() {
        let mut engine = engine();
        engine.step(focus_input(true)).unwrap();
        for _ in 1..180 {
            engine.step(focus_input(true)).unwrap();
        }
        assert_eq!(
            engine
                .world()
                .resource::<WorkshopState>()
                .unwrap()
                .focus_active_ticks,
            1
        );
        engine.step(focus_input(true)).unwrap();
        let state = engine.world().resource::<WorkshopState>().unwrap();
        assert_eq!(
            (state.focus_active_ticks, state.focus_cooldown_ticks),
            (0, 360)
        );
        assert_eq!(
            engine.world().get::<Transform>(TARGET).unwrap().scale[0],
            1.55
        );
        for _ in 0..400 {
            engine.step(focus_input(true)).unwrap();
        }
        assert_eq!(
            engine
                .world()
                .resource::<WorkshopState>()
                .unwrap()
                .focus_activations,
            1
        );
        engine.step(focus_input(false)).unwrap();
        engine.step(focus_input(true)).unwrap();
        let state = engine.world().resource::<WorkshopState>().unwrap();
        assert_eq!(
            (state.focus_active_ticks, state.focus_activations),
            (180, 2)
        );
        assert_eq!(
            engine.world().get::<Transform>(TARGET).unwrap().scale[0],
            2.75
        );
    }

    #[test]
    fn focus_turns_an_off_center_miss_into_a_delivery() {
        for focused in [false, true] {
            let mut engine = engine();
            for _ in 0..20 {
                engine.step(input(1., false)).unwrap();
            }
            let mut launch = input(0., true);
            launch
                .actions
                .insert("focus".into(), if focused { 1. } else { 0. });
            engine.step(launch).unwrap();
            for _ in 0..119 {
                engine.step(input(0., false)).unwrap();
            }
            assert_eq!(
                engine.world().resource::<WorkshopState>().unwrap().score,
                u32::from(focused)
            );
        }
    }

    #[test]
    fn paused_focus_and_cooldown_saves_continue_exactly() {
        for checkpoint_tick in [30, 210] {
            let mut original = engine();
            original.step(focus_input(true)).unwrap();
            for _ in 1..checkpoint_tick {
                original.step(focus_input(true)).unwrap();
            }
            original.set_player_paused(true).unwrap();
            let wire = serde_json::to_string(&original.checkpoint().unwrap()).unwrap();
            let mut resumed = engine();
            resumed
                .restore(serde_json::from_str(&wire).unwrap())
                .unwrap();
            let frozen = original.snapshot().unwrap().state_hash;
            for _ in 0..60 {
                original.step(focus_input(true)).unwrap();
                resumed.step(focus_input(true)).unwrap();
            }
            assert_eq!(original.tick(), checkpoint_tick);
            assert_eq!(original.snapshot().unwrap().state_hash, frozen);
            assert_eq!(
                original.snapshot().unwrap().state_hash,
                resumed.snapshot().unwrap().state_hash
            );
            original.set_player_paused(false).unwrap();
            resumed.set_player_paused(false).unwrap();
            for _ in 0..560 {
                original.step(focus_input(true)).unwrap();
                resumed.step(focus_input(true)).unwrap();
                assert_eq!(
                    original.snapshot().unwrap().state_hash,
                    resumed.snapshot().unwrap().state_hash
                );
            }
            assert_eq!(
                original
                    .world()
                    .resource::<WorkshopState>()
                    .unwrap()
                    .focus_activations,
                1
            );
        }
    }

    #[test]
    fn guide_reopens_and_reverses_a_saved_exit_without_snapping() {
        fn guide(action: &str) -> InputState {
            InputState {
                actions: BTreeMap::from([(action.into(), 1.)]),
                messages: Vec::new(),
            }
        }
        fn offset(engine: &engine_core::Engine) -> f32 {
            engine
                .world()
                .get::<engine_features::UiMotion>(panel::PANEL)
                .unwrap()
                .offset[1]
        }
        let mut original = engine();
        original.step(guide("guide_open")).unwrap();
        for _ in 0..18 {
            original.step(InputState::default()).unwrap();
        }
        assert_eq!(offset(&original), 0.);
        original.step(guide("guide_close")).unwrap();
        for _ in 0..18 {
            original.step(InputState::default()).unwrap();
        }
        assert!(!panel::is_open(original.world()));
        assert_eq!(offset(&original), -32.);
        original.step(guide("guide_open")).unwrap();
        assert!(panel::is_open(original.world()));
        assert!(offset(&original) > -32. && offset(&original) < 0.);
        for _ in 0..8 {
            original.step(InputState::default()).unwrap();
        }
        original.step(guide("guide_close")).unwrap();
        for _ in 0..5 {
            original.step(InputState::default()).unwrap();
        }
        let wire = serde_json::to_string(&original.checkpoint().unwrap()).unwrap();
        let mut restored = engine();
        restored
            .restore(serde_json::from_str(&wire).unwrap())
            .unwrap();
        let before_reverse = offset(&original);
        original.step(guide("guide_open")).unwrap();
        restored.step(guide("guide_open")).unwrap();
        assert!(offset(&original) > before_reverse && offset(&original) < 0.);
        for _ in 0..30 {
            original.step(InputState::default()).unwrap();
            restored.step(InputState::default()).unwrap();
            assert_eq!(
                original.snapshot().unwrap().state_hash,
                restored.snapshot().unwrap().state_hash
            );
        }
        assert!(panel::is_open(original.world()));
        assert_eq!(offset(&original), 0.);
    }

    #[test]
    fn prefab_metadata_matches_the_real_expansion() {
        let builder = build().unwrap();
        let scene = Scene::from_json_with_registry(
            &authored("scenes/main.scene.json"),
            builder.model_registry(),
        )
        .unwrap();
        let template: engine_features::PrefabTemplate =
            serde_json::from_str(&authored("prefabs/marble.prefab.json")).unwrap();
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
