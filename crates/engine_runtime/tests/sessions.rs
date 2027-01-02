use engine_core::{Component, EngineBuilder, InputState, Plugin, SystemDescriptor};
use engine_features::{
    FeaturesPlugin, SessionContext, WORLD, WORLD_ARCHIVE, request_scene_transition,
};
use engine_model::{EntityDef, Scene};
use engine_runtime::session::{SessionPhase, WorldBundle, WorldSession};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

const HUB: &str = "70000000-0000-4000-8000-000000000001";
const LEVEL: &str = "70000000-0000-4000-8000-000000000002";
const OUT: &str = "70000000-0000-4000-8000-000000000003";
const BACK: &str = "70000000-0000-4000-8000-000000000004";
const META: &str = "70000000-0000-4000-8000-000000000005";
const ALTERNATE: &str = "70000000-0000-4000-8000-000000000006";

#[derive(Clone, Default, Serialize, Deserialize)]
struct Progress {
    score: u32,
}
#[derive(Clone, Default, Serialize, Deserialize)]
struct Local {
    steps: u32,
    score_at_startup: u32,
}
#[derive(Component, Clone, Serialize, Deserialize)]
struct Refuse {
    enabled: bool,
}

fn builder() -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    FeaturesPlugin.build(&mut builder).unwrap();
    builder
        .register_session_resource("test.progress@1", Progress::default(), |progress| {
            if progress.score <= 100 {
                Ok(())
            } else {
                Err("score limit".into())
            }
        })
        .unwrap();
    builder
        .register_resource("test.local@1", Local::default(), |_| Ok(()))
        .unwrap();
    builder
        .register_component::<Refuse>(
            "test.refuse@1",
            json!({"fields":{"enabled":{"type":"boolean"}}}),
            |_| Ok(()),
        )
        .unwrap();
    builder
        .register_action("travel", "Travel through the scene's exit", 0., 1.)
        .unwrap();
    builder
        .add_startup_system(SystemDescriptor::new("test.start"), |world, _| {
            if world
                .query::<Refuse>()
                .iter()
                .any(|id| world.get::<Refuse>(id).unwrap().enabled)
            {
                return Err("destination deliberately refuses startup".into());
            }
            let score = world.resource::<Progress>().unwrap().score;
            world.resource_mut::<Local>().unwrap().score_at_startup = score;
            Ok(())
        })
        .unwrap();
    builder
        .add_system(SystemDescriptor::new("test.play"), |world, tick| {
            world.resource_mut::<Progress>().unwrap().score += 1;
            world.resource_mut::<Local>().unwrap().steps += 1;
            if tick.input.action("travel") > 0. {
                let target = if world.resource::<SessionContext>().unwrap().scene_id == HUB {
                    OUT
                } else {
                    BACK
                };
                request_scene_transition(world, target)?;
            }
            Ok(())
        })
        .unwrap();
    builder
}

fn bundle() -> WorldBundle {
    let definition = json!({
        "entry_scene":HUB,
        "scenes":{HUB:{"path":"scenes/hub.scene.json"},LEVEL:{"path":"scenes/level.scene.json"}},
        "transitions":{
            OUT:{"label":"Enter mission","from":HUB,"to":LEVEL},
            BACK:{"label":"Return to hub","from":LEVEL,"to":HUB}
        }
    });
    let hub = Scene {
        schema_version: 1,
        id: HUB.into(),
        label: "Hub".into(),
        entities: BTreeMap::from([(
            META.into(),
            EntityDef {
                label: "World".into(),
                parent: None,
                components: BTreeMap::from([(WORLD.into(), definition)]),
            },
        )]),
    };
    let level = Scene {
        schema_version: 1,
        id: LEVEL.into(),
        label: "Mission".into(),
        entities: BTreeMap::new(),
    };
    WorldBundle {
        format: "engine-world".into(),
        version: 1,
        root_scene: HUB.into(),
        scenes: BTreeMap::from([(HUB.into(), hub), (LEVEL.into(), level)]),
    }
}
fn session() -> WorldSession {
    WorldSession::from_builder(bundle(), 17, builder()).unwrap()
}

#[cfg(feature = "bundled-arena")]
#[test]
fn bundled_factory_keeps_generic_and_arena_worlds_stable_across_save_restore() {
    for arena in [false, true] {
        let mut source = bundle();
        if arena {
            for scene in source.scenes.values_mut() {
                scene
                    .entities
                    .extend(engine_legacy::sample_scene().entities);
            }
        }
        let mut game = WorldSession::new(source.clone(), 17).unwrap();
        assert_eq!(
            game.active().catalog()["systems"]
                .as_array()
                .unwrap()
                .iter()
                .any(|system| system["name"] == "arena.gameplay"),
            arena
        );
        game.step(InputState::default()).unwrap();
        let mut restored =
            WorldSession::from_save(source, game.save_game("Compatibility").unwrap()).unwrap();
        assert_eq!(game.snapshot().unwrap(), restored.snapshot().unwrap());
        game.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(game.snapshot().unwrap(), restored.snapshot().unwrap());
    }
}

#[cfg(feature = "bundled-arena")]
#[test]
fn bundled_factory_rejects_mixed_arena_and_generic_worlds_before_startup() {
    let mut source = bundle();
    source
        .scenes
        .get_mut(HUB)
        .unwrap()
        .entities
        .extend(engine_legacy::sample_scene().entities);
    let error = match WorldSession::new(source, 17) {
        Ok(_) => panic!("A mixed world requires an explicit application factory"),
        Err(error) => error,
    };
    assert_eq!(error.code, "session_factory");
    assert_eq!(
        error.message,
        "Mixed legacy-arena and generic scenes require a custom application \
         factory; the bundled arena needs exactly one player in every scene"
    );
    assert_eq!(error.details, json!({}));
}

fn travel(session: &mut WorldSession) {
    session
        .step(InputState {
            actions: BTreeMap::from([("travel".into(), 1.)]),
            messages: Vec::new(),
        })
        .unwrap();
    assert_eq!(session.status().phase, SessionPhase::Prepared);
    session.activate_pending().unwrap();
}

/// Registers the session-test progress contract (the score) on `builder`.
fn register_test_progress(builder: &mut EngineBuilder) {
    use engine_core::progress::{ProgressContract, ProgressResources};
    builder
        .register_progress(
            ProgressContract::new(
                "games.session-test",
                1,
                json!({"score":"integer 0..100"}),
                |value: &Progress| {
                    if value.score <= 100 {
                        Ok(())
                    } else {
                        Err("score limit".into())
                    }
                },
                |world| {
                    world
                        .resource::<Progress>()
                        .cloned()
                        .ok_or("Missing progress".into())
                },
                |value| {
                    let mut resources = ProgressResources::new();
                    resources.insert("test.progress@1", value.clone())?;
                    Ok(resources)
                },
            )
            .unwrap(),
        )
        .unwrap();
}

fn progress_builder(identity: char) -> EngineBuilder {
    let mut builder = builder();
    builder
        .set_application_identity(&identity.to_string().repeat(64))
        .unwrap();
    register_test_progress(&mut builder);
    builder
}

#[test]
fn durable_progress_crosses_builds_into_fresh_entry_with_authoritative_session_context() {
    let mut previous = WorldSession::from_builder(bundle(), 17, progress_builder('a')).unwrap();
    travel(&mut previous);
    previous.step(InputState::default()).unwrap();
    let save = previous.capture_progress("Portable campaign").unwrap();
    assert_eq!(save.data["score"], 2);
    let checkpoint = previous.save_game("Exact mission").unwrap();
    let before = previous.snapshot().unwrap();
    let current = progress_builder('b');
    let prepared = current.prepare_progress(&save).unwrap();
    let mut resumed =
        WorldSession::from_builder_progress(bundle(), save, current, &prepared.preparation_hash)
            .unwrap();
    assert_eq!(previous.snapshot().unwrap(), before);
    assert_eq!(resumed.active_scene(), HUB);
    assert_eq!(resumed.session_tick(), 0);
    assert_eq!(resumed.active().engine().tick(), 0);
    let snapshot = resumed.snapshot().unwrap();
    assert_eq!(snapshot.active.resources["test.progress@1"]["score"], 2);
    assert_eq!(
        snapshot.active.resources["test.local@1"]["score_at_startup"],
        2
    );
    assert_eq!(snapshot.active.resources["test.local@1"]["steps"], 0);
    let context = resumed
        .active()
        .engine()
        .world()
        .resource::<SessionContext>()
        .unwrap();
    assert_eq!(context.scene_id, HUB);
    assert_eq!(context.transition_sequence, 0);
    assert!(context.entry_transition.is_none());
    assert!(resumed.load_game(checkpoint).is_err());
    assert_eq!(resumed.snapshot().unwrap(), snapshot);
}

#[test]
fn durable_candidate_startup_failure_and_stale_receipt_preserve_active_session() {
    let previous = WorldSession::from_builder(bundle(), 17, progress_builder('a')).unwrap();
    let before = previous.snapshot().unwrap();
    let save = previous.capture_progress("Portable campaign").unwrap();
    let current = progress_builder('b');
    let prepared = current.prepare_progress(&save).unwrap();
    let stale = WorldSession::from_builder_progress(
        bundle(),
        save.clone(),
        progress_builder('c'),
        &prepared.preparation_hash,
    );
    assert_eq!(stale.err().unwrap().code, "progress_preparation_conflict");
    let mut changed = bundle();
    changed.scenes.get_mut(HUB).unwrap().entities.insert(
        ALTERNATE.into(),
        EntityDef {
            label: "Unavailable current checkpoint".into(),
            parent: None,
            components: BTreeMap::from([("test.refuse@1".into(), json!({"enabled":true}))]),
        },
    );
    let failed =
        WorldSession::from_builder_progress(changed, save, current, &prepared.preparation_hash);
    assert_eq!(failed.err().unwrap().code, "progress_startup");
    assert_eq!(previous.snapshot().unwrap(), before);
}

#[test]
fn progress_capture_does_not_choose_a_policy_for_pending_world_transition() {
    let mut session = WorldSession::from_builder(bundle(), 17, progress_builder('a')).unwrap();
    session
        .step(InputState {
            actions: BTreeMap::from([("travel".into(), 1.)]),
            messages: Vec::new(),
        })
        .unwrap();
    assert_eq!(
        session.capture_progress("Ambiguous").unwrap_err().code,
        "progress_session_busy"
    );
}

#[test]
fn session_profiling_preserves_transition_and_save_history() {
    let mut ordinary = session();
    let mut measured = session();
    let mut time = 0.;
    let mut clock = || {
        time += 0.125;
        time
    };
    for transition in 0..4 {
        let input = InputState {
            actions: BTreeMap::from([("travel".into(), 1.)]),
            messages: Vec::new(),
        };
        ordinary.step(input.clone()).unwrap();
        let (result, profile) = measured.step_profiled(input, &mut clock);
        result.unwrap();
        assert!(profile.clock_valid);
        assert_eq!(profile.session_before, transition);
        assert_eq!(profile.session_after, transition + 1);
        assert!(profile.transition_prepare_ms > 0.);
        assert_eq!(profile.tick.as_ref().unwrap().tick_after, 1);
        assert_eq!(ordinary.snapshot().unwrap(), measured.snapshot().unwrap());
        // A paused attempt has no tick sample and never consumes gameplay input.
        let (result, paused) = measured.step_profiled(InputState::default(), &mut clock);
        assert_eq!(result.unwrap_err().code, "session_paused");
        assert!(paused.tick.is_none());
        assert_eq!(paused.session_before, paused.session_after);
        ordinary.activate_pending().unwrap();
        measured.activate_pending().unwrap();
        assert_eq!(ordinary.snapshot().unwrap(), measured.snapshot().unwrap());
    }
}

#[test]
fn saved_candidates_share_only_authored_data_and_skip_startup_on_both_restore_paths() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static STARTUPS: AtomicUsize = AtomicUsize::new(0);
    let mut composition = builder();
    composition
        .add_startup_system(SystemDescriptor::new("count.startup"), |_, _| {
            STARTUPS.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .unwrap();
    let mut original = WorldSession::from_builder(bundle(), 17, composition).unwrap();
    travel(&mut original);
    let save = original.save_game("Level checkpoint").unwrap();
    let expected = original.snapshot().unwrap();
    let mut same_scene = original.saved_candidate(save.clone()).unwrap();
    assert_eq!(same_scene.snapshot().unwrap(), expected);
    assert_eq!(STARTUPS.load(Ordering::SeqCst), 2);
    same_scene.step(InputState::default()).unwrap();
    assert_eq!(original.snapshot().unwrap(), expected);
    travel(&mut original);
    let before = original.snapshot().unwrap();
    let mut other_scene = original.saved_candidate(save.clone()).unwrap();
    assert_eq!(other_scene.snapshot().unwrap(), expected);
    assert_eq!(STARTUPS.load(Ordering::SeqCst), 3);
    assert_eq!(original.snapshot().unwrap(), before);
    // A same-source session is still a distinct candidate owner.
    original
        .prepare_transition(OUT, original.status().epoch)
        .unwrap();
    let foreign = original.take_prepared(original.status().epoch).unwrap();
    assert!(other_scene.activate(foreign).is_err());
    assert_eq!(other_scene.snapshot().unwrap(), expected);
    let mut corrupt = save;
    corrupt.session_tick += 1;
    assert!(original.saved_candidate(corrupt).is_err());
    assert_eq!(original.snapshot().unwrap(), before);
}

#[test]
fn gameplay_requests_freeze_and_transfer_only_session_resources_before_startup() {
    let mut game = session();
    game.step(InputState::default()).unwrap();
    game.step(InputState {
        actions: BTreeMap::from([("travel".into(), 1.)]),
        messages: Vec::new(),
    })
    .unwrap();
    let source = game.snapshot().unwrap();
    assert_eq!(source.active_scene, HUB);
    assert_eq!(source.session_tick, 2);
    assert_eq!(game.state_hash().unwrap(), source.state_hash);
    assert_eq!(
        game.step(InputState::default()).unwrap_err().code,
        "session_paused"
    );
    assert_eq!(source, game.snapshot().unwrap());
    let prepared = game.take_prepared(game.status().epoch).unwrap();
    assert_eq!(
        prepared.ticket().source_state_hash,
        source.active.state_hash
    );
    let candidate = prepared.simulation().engine().snapshot().unwrap();
    assert_eq!(candidate.resources["test.progress@1"]["score"], 2);
    assert_eq!(candidate.resources["test.local@1"]["steps"], 0);
    assert_eq!(candidate.resources["test.local@1"]["score_at_startup"], 2);
    game.activate(prepared).unwrap();
    let arrived = game.snapshot().unwrap();
    assert_eq!(game.state_hash().unwrap(), arrived.state_hash);
    assert_ne!(arrived.state_hash, source.state_hash);
    assert_eq!(arrived.active_scene, LEVEL);
    assert_eq!(arrived.active.tick, 0);
    assert_eq!(arrived.session_tick, 2);
    assert_eq!(arrived.transition_sequence, 1);
    travel(&mut game);
    let returned = game.snapshot().unwrap();
    assert_eq!(returned.active_scene, HUB);
    assert_eq!(returned.active.resources["test.progress@1"]["score"], 3);
    assert_eq!(returned.active.resources["test.local@1"]["steps"], 0);
}

#[test]
fn destination_failure_preserves_active_world_and_can_be_cancelled() {
    let mut source = bundle();
    source.scenes.get_mut(LEVEL).unwrap().entities.insert(
        META.into(),
        EntityDef {
            label: "Refusal".into(),
            parent: None,
            components: BTreeMap::from([("test.refuse@1".into(), json!({"enabled":true}))]),
        },
    );
    let mut game = WorldSession::from_builder(source, 17, builder()).unwrap();
    let before = game.snapshot().unwrap();
    assert_eq!(
        game.prepare_transition(OUT, 0).unwrap_err().code,
        "scene_startup"
    );
    assert_eq!(game.status().phase, SessionPhase::Failed);
    assert_eq!(before, game.snapshot().unwrap());
    game.cancel(game.status().epoch).unwrap();
    assert_eq!(game.status().phase, SessionPhase::Active);
    game.step(InputState::default()).unwrap();
}

#[test]
fn stale_candidates_cannot_activate_after_cancel_load_or_against_another_owner() {
    let mut game = session();
    let save = game.save_game("Before travel").unwrap();
    let ticket = game.prepare_transition(OUT, 0).unwrap();
    let stale = game.take_prepared(ticket.epoch).unwrap();
    game.cancel(ticket.epoch).unwrap();
    assert_eq!(game.activate(stale).unwrap_err().code, "stale_transition");
    let ticket = game.prepare_transition(OUT, game.status().epoch).unwrap();
    let stale = game.take_prepared(ticket.epoch).unwrap();
    game.load_game(save).unwrap();
    assert_eq!(game.activate(stale).unwrap_err().code, "stale_transition");
    let mut other = session();
    let own = game.prepare_transition(OUT, game.status().epoch).unwrap();
    other.prepare_transition(OUT, 0).unwrap();
    let wrong_owner = game.take_prepared(own.epoch).unwrap();
    assert_eq!(
        other.activate(wrong_owner).unwrap_err().code,
        "candidate_owner"
    );
    assert_eq!(other.snapshot().unwrap().active_scene, HUB);
}

#[test]
fn campaign_save_restores_another_scene_and_continues_exactly() {
    let mut original = session();
    travel(&mut original);
    original.step(InputState::default()).unwrap();
    let save = original.save_game("In mission").unwrap();
    let encoded = serde_json::to_string(&save).unwrap();
    let mut restored = session();
    restored
        .load_game(serde_json::from_str(&encoded).unwrap())
        .unwrap();
    assert_eq!(original.snapshot().unwrap(), restored.snapshot().unwrap());
    for _ in 0..10 {
        travel(&mut original);
        travel(&mut restored);
        assert_eq!(original.snapshot().unwrap(), restored.snapshot().unwrap());
    }
    // Scene-local entities/resources have not accumulated over repeated visits.
    assert!(original.snapshot().unwrap().active.scene.entities.len() <= 1);
    assert_eq!(
        original.snapshot().unwrap().active.resources["test.local@1"]["steps"],
        0
    );
}

#[test]
fn malformed_saves_and_content_changes_reject_without_replacing_active_world() {
    let mut game = session();
    let save = game.save_game("Hub").unwrap();
    travel(&mut game);
    let before = game.snapshot().unwrap();
    let mut corrupt = save.clone();
    corrupt
        .checkpoint
        .resources
        .insert("test.progress@1".into(), json!({"score":99}));
    assert!(game.load_game(corrupt).is_err());
    assert_eq!(before, game.snapshot().unwrap());
    let mut changed = bundle();
    changed.scenes.get_mut(LEVEL).unwrap().label = "Edited mission".into();
    let mut updated = WorldSession::from_builder(changed, 17, builder()).unwrap();
    assert_eq!(
        updated.load_game(save).unwrap_err().code,
        "session_save_mismatch"
    );
}

#[test]
fn graph_admission_rejects_unreachable_nested_duplicate_and_dangling_content() {
    let graph = bundle();
    let registry = builder().model_registry().clone();
    graph.validate_with_registry(&registry).unwrap();
    let mut wrong = graph.clone();
    wrong.scenes.get_mut(LEVEL).unwrap().id = HUB.into();
    assert!(wrong.validate_with_registry(&registry).is_err());
    let mut nested = graph.clone();
    nested.scenes.get_mut(LEVEL).unwrap().entities = graph.scenes[HUB].entities.clone();
    assert!(nested.validate_with_registry(&registry).is_err());
    let mut unreachable = graph.clone();
    unreachable
        .scenes
        .get_mut(HUB)
        .unwrap()
        .entities
        .get_mut(META)
        .unwrap()
        .components
        .get_mut(WORLD)
        .unwrap()["transitions"] = json!({});
    assert!(unreachable.validate_with_registry(&registry).is_err());
    let mut dangling = graph;
    dangling
        .scenes
        .get_mut(HUB)
        .unwrap()
        .entities
        .get_mut(META)
        .unwrap()
        .components
        .get_mut(WORLD)
        .unwrap()["transitions"][OUT]["entry_anchor"] = json!(META);
    assert!(dangling.validate_with_registry(&registry).is_err());
    assert!(WorldBundle::from_json(r#"{"format":"engine-world","format":"engine-world","version":1,"root_scene":"x","scenes":{}}"#).is_err());
}

#[test]
fn candidates_from_fresh_native_threads_still_have_distinct_owners() {
    let make = || {
        std::thread::spawn(|| {
            let mut game = session();
            let ticket = game.prepare_transition(OUT, 0).unwrap();
            let candidate = game.take_prepared(ticket.epoch).unwrap();
            (game, candidate)
        })
        .join()
        .unwrap()
    };
    let (mut first, first_candidate) = make();
    let (mut second, second_candidate) = make();
    assert_eq!(first_candidate.ticket(), second_candidate.ticket());
    assert_eq!(
        first.activate(second_candidate).unwrap_err().code,
        "candidate_owner"
    );
    assert_eq!(
        second.activate(first_candidate).unwrap_err().code,
        "candidate_owner"
    );
    assert_eq!(first.snapshot().unwrap().active_scene, HUB);
    assert_eq!(second.snapshot().unwrap().active_scene, HUB);
}

fn parallel_edges() -> WorldBundle {
    let mut source = bundle();
    source
        .scenes
        .get_mut(HUB)
        .unwrap()
        .entities
        .get_mut(META)
        .unwrap()
        .components
        .get_mut(WORLD)
        .unwrap()["transitions"][ALTERNATE] = json!({"label":"Other entry","from":HUB,"to":LEVEL});
    source
}

#[test]
fn startup_cannot_substitute_another_valid_incoming_edge() {
    let mut factory = builder();
    factory
        .add_startup_system(
            SystemDescriptor::new("test.change_context").after("test.start"),
            |world, _| {
                let context = world.resource_mut::<SessionContext>().unwrap();
                if context.scene_id == LEVEL {
                    context.entry_transition = Some(ALTERNATE.into());
                }
                Ok(())
            },
        )
        .unwrap();
    let mut game = WorldSession::from_builder(parallel_edges(), 17, factory).unwrap();
    let before = game.snapshot().unwrap();
    assert_eq!(
        game.prepare_transition(OUT, 0).unwrap_err().code,
        "session_context"
    );
    assert_eq!(before, game.snapshot().unwrap());
}

#[test]
fn gameplay_cannot_substitute_another_valid_incoming_edge() {
    let mut factory = builder();
    factory
        .add_system(
            SystemDescriptor::new("test.change_context").after("test.play"),
            |world, _| {
                let context = world.resource_mut::<SessionContext>().unwrap();
                if context.scene_id == LEVEL {
                    context.entry_transition = Some(ALTERNATE.into());
                }
                Ok(())
            },
        )
        .unwrap();
    let mut game = WorldSession::from_builder(parallel_edges(), 17, factory).unwrap();
    travel(&mut game);
    assert_eq!(
        game.step(InputState::default()).unwrap_err().code,
        "session_context"
    );
    assert_eq!(game.status().phase, SessionPhase::Failed);
    assert!(game.save_game("Invalid context").is_err());
}

#[test]
fn traced_steps_and_startup_free_rehydration_preserve_complete_session_history() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static STARTUPS: AtomicUsize = AtomicUsize::new(0);
    let mut composition = builder();
    composition
        .add_startup_system(SystemDescriptor::new("rehydration.counter"), |_, _| {
            STARTUPS.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .unwrap();
    let mut original = WorldSession::from_builder(bundle(), 17, composition.clone()).unwrap();
    let mut observed = WorldSession::from_builder(bundle(), 17, composition.clone()).unwrap();
    for _ in 0..3 {
        let input = InputState {
            actions: BTreeMap::from([("travel".into(), 1.)]),
            messages: Vec::new(),
        };
        original.step(input.clone()).unwrap();
        let (result, trace) = observed.step_traced(input);
        result.unwrap();
        assert!(trace.iter().any(|system| system.system == "test.play"));
        assert_eq!(original.snapshot().unwrap(), observed.snapshot().unwrap());
        original.activate_pending().unwrap();
        observed.activate_pending().unwrap();
        assert_eq!(original.snapshot().unwrap(), observed.snapshot().unwrap());
        let save = observed.save_game("isolated worker").unwrap();
        let count = STARTUPS.load(Ordering::SeqCst);
        observed = WorldSession::from_builder_save(bundle(), save, composition.clone()).unwrap();
        assert_eq!(
            STARTUPS.load(Ordering::SeqCst),
            count,
            "Restore must never rerun entry or active startup"
        );
        assert_eq!(original.snapshot().unwrap(), observed.snapshot().unwrap());
    }
    let expected = observed.snapshot().unwrap();
    let mut bad = observed.save_game("invalid").unwrap();
    bad.active_scene = HUB.into();
    assert!(WorldSession::from_builder_save(bundle(), bad, composition).is_err());
    assert_eq!(observed.snapshot().unwrap(), expected);
}

#[test]
fn watched_steps_preserve_sessions_and_invalid_selectors_are_not_admitted() {
    use engine_core::{SystemWatchConfig, SystemWatchSelector};
    let mut plain = session();
    let mut observed = session();
    let config = SystemWatchConfig {
        selectors: vec![SystemWatchSelector::Resource {
            resource: "test.local@1".into(),
            pointer: "/steps".into(),
        }],
        max_value_bytes: 1024,
        max_trace_bytes: 32768,
    };
    let before = observed.save_game("before").unwrap();
    let mut invalid = config.clone();
    invalid.selectors = vec![SystemWatchSelector::Resource {
        resource: "absent".into(),
        pointer: String::new(),
    }];
    let (result, trace) = observed.step_watched(InputState::default(), &invalid);
    assert_eq!(result.unwrap_err().code, "system_watch");
    assert!(trace.is_empty());
    assert_eq!(json!(observed.save_game("before").unwrap()), json!(before));
    for _ in 0..3 {
        plain.step(InputState::default()).unwrap();
        let (result, trace) = observed.step_watched(InputState::default(), &config);
        result.unwrap();
        assert!(trace.iter().any(|system| system.system == "test.play"
            && !system.watched.as_ref().unwrap().changes.is_empty()));
        assert_eq!(plain.snapshot().unwrap(), observed.snapshot().unwrap());
        assert_eq!(
            json!(plain.save_game("same").unwrap()),
            json!(observed.save_game("same").unwrap())
        );
    }
}

#[test]
fn registered_pause_freezes_session_travel_and_survives_save() {
    let mut factory = builder();
    factory.enable_player_controls("pause").unwrap();
    let mut game = WorldSession::from_builder(bundle(), 17, factory.clone()).unwrap();
    let pause = InputState {
        actions: BTreeMap::from([("pause".into(), 1.)]),
        ..Default::default()
    };
    game.step(pause.clone()).unwrap();
    for _ in 0..5 {
        game.step(InputState {
            actions: BTreeMap::from([("travel".into(), 1.)]),
            ..Default::default()
        })
        .unwrap();
    }
    assert_eq!(game.session_tick(), 0);
    assert_eq!(game.active().engine().tick(), 0);
    assert_eq!(game.status().phase, SessionPhase::Active);
    let save = game.save_game("Paused").unwrap();
    let mut restored = WorldSession::from_builder_save(bundle(), save, factory).unwrap();
    restored.set_player_paused(false).unwrap();
    game.set_player_paused(false).unwrap();
    travel(&mut game);
    travel(&mut restored);
    assert_eq!(game.session_tick(), 1);
    assert_eq!(
        game.snapshot().unwrap().active.state_hash,
        restored.snapshot().unwrap().active.state_hash
    );
}

#[test]
fn preload_hints_use_registered_assets_without_startup_or_state_changes() {
    use engine_model::{AssetKind, AssetPathSegment, AssetReferenceDeclaration};
    #[derive(Component, Clone, Serialize, Deserialize)]
    struct PreloadRefs {
        texture: String,
        arbitrary: String,
        terrain_page: String,
        tile_chunk: String,
        audio: String,
    }
    let mut factory = builder();
    factory
        .register_component::<PreloadRefs>("test.preload@1", json!({}), |_| Ok(()))
        .unwrap();
    factory
        .register_component_asset_references(
            "test.preload@1",
            vec![
                AssetReferenceDeclaration::new(
                    AssetKind::Texture,
                    [AssetPathSegment::field("texture")],
                ),
                AssetReferenceDeclaration::new(
                    AssetKind::TerrainPage,
                    [AssetPathSegment::field("terrain_page")],
                ),
                AssetReferenceDeclaration::new(
                    AssetKind::TileChunk,
                    [AssetPathSegment::field("tile_chunk")],
                ),
                AssetReferenceDeclaration::new(
                    AssetKind::Audio,
                    [AssetPathSegment::field("audio")],
                ),
            ],
        )
        .unwrap();
    let mut source = bundle();
    source.scenes.get_mut(LEVEL).unwrap().entities.insert(
        ALTERNATE.into(),
        EntityDef {
            label: "Preload only".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    "test.preload@1".into(),
                    json!({"texture":"a".repeat(64), "arbitrary":"b".repeat(64), "terrain_page":"c".repeat(64), "tile_chunk":"d".repeat(64), "audio":"e".repeat(64)}),
                ),
                ("test.refuse@1".into(), json!({"enabled":true})),
                ("engine.render_pipeline@1".into(), json!({"hdr":"off"})),
            ]),
        },
    );
    let mut session = WorldSession::from_builder(source.clone(), 17, factory.clone()).unwrap();
    let before = session.snapshot().unwrap();
    let save = session.save_game("preload").unwrap();
    let epoch = session.status().epoch;
    let plan = session.preload_plan().unwrap();
    assert_eq!(plan.scenes, [LEVEL.to_string()].into());
    assert_eq!(plan.assets.len(), 1);
    assert_eq!(plan.render_pipelines.len(), 1);
    assert_eq!(plan.render_pipelines[0].hdr, engine_model::HdrMode::Off);
    assert_eq!(plan.assets.iter().next().unwrap().id, "a".repeat(64));
    assert_eq!(plan.assets.iter().next().unwrap().kind, AssetKind::Texture);
    assert_eq!(session.snapshot().unwrap(), before);
    assert_eq!(session.status().epoch, epoch);
    assert_eq!(
        session.save_game("preload").unwrap().checksum,
        save.checksum
    );
    session.step(InputState::default()).unwrap();
    let mut restored = WorldSession::from_builder_save(source, save, factory).unwrap();
    restored.preload_plan().unwrap();
    restored.step(InputState::default()).unwrap();
    assert_eq!(session.snapshot().unwrap(), restored.snapshot().unwrap());
    assert!(
        session
            .prepare_transition(OUT, session.status().epoch)
            .is_err(),
        "Actual travel still executes the refusing destination startup"
    );
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct PlatformSeen {
    recorded: bool,
    states: Vec<String>,
}

fn platform_builder() -> EngineBuilder {
    use engine_platform::api;
    use engine_platform::manifest::{Placement, PlatformManifest};
    use engine_platform::wire::{AdFormat, PlatformRequest};
    let mut builder = builder();
    builder
        .register_action(
            "ask",
            "Make one owned and one unowned platform request",
            0.,
            1.,
        )
        .unwrap();
    builder
        .register_action("take", "Take the first request's result", 0., 1.)
        .unwrap();
    builder
        .register_resource("test.platform_seen@1", PlatformSeen::default(), |_| Ok(()))
        .unwrap();
    // The manifest declares a rewarded placement, so the game must register a
    // ProgressContract (platform_progress_contract_required).
    register_test_progress(&mut builder);
    engine_platform::install(
        &mut builder,
        PlatformManifest {
            placements: vec![Placement {
                key: "feast".into(),
                format: AdFormat::Rewarded,
            }],
            ..PlatformManifest::default()
        },
    )
    .unwrap();
    builder
        .add_system(SystemDescriptor::new("test.platform"), |world, tick| {
            if tick.input.action("ask") > 0. {
                let owner = world.entity_lifetime(META).ok_or("Missing owner entity")?;
                let show = PlatformRequest::AdsShow {
                    format: AdFormat::Rewarded,
                    placement: "feast".into(),
                };
                api::request(world, show, Some(&owner)).map_err(|e| e.to_string())?;
                api::request(world, PlatformRequest::PurchasesRestore {}, None)
                    .map_err(|e| e.to_string())?;
            }
            if tick.input.action("take") > 0. {
                api::take_result(world, engine_platform::state::RequestId(1));
            }
            // What this world saw of the carried requests at its first system tick.
            if !world.resource::<PlatformSeen>().unwrap().recorded {
                let states: Vec<String> = (1..=2)
                    .map(|id| {
                        api::request_state(world, engine_platform::state::RequestId(id))
                            .map(|record| serde_json::to_string(&record.state).unwrap())
                            .unwrap_or_default()
                    })
                    .collect();
                let seen = world.resource_mut::<PlatformSeen>().unwrap();
                seen.recorded = true;
                seen.states = states;
            }
            Ok(())
        })
        .unwrap();
    builder
}

const HOST: engine_platform::Uuid = engine_platform::Uuid::from_u128(0x5e55);

fn platform_session_info() -> engine_platform::wire::SessionInfo {
    let mut capabilities = BTreeMap::new();
    for service in engine_platform::wire::Service::ALL {
        capabilities.insert(
            *service,
            engine_platform::wire::CapabilityInfo {
                available: true,
                reason: None,
            },
        );
    }
    engine_platform::wire::SessionInfo {
        instance: engine_platform::Uuid::from_u128(0x1457),
        platform: engine_platform::wire::Platform::Mock,
        app_version: "1.0.0".into(),
        build: 1,
        os: "test".into(),
        device_class: engine_platform::wire::DeviceClass::Desktop,
        locale: "en-US".into(),
        test_mode: true,
        capabilities,
        launch: engine_platform::wire::Launch {
            cold: true,
            from_notification: None,
            previous_exit: engine_platform::wire::PreviousExit::Clean,
            adopted_cloud: None,
        },
    }
}

#[test]
fn platform_owned_requests_abandoned_on_travel() {
    use engine_platform::state::{PlatformOwners, PlatformState};
    use engine_platform::wire::{HostMessage, ReceiptCode};
    let mut session = WorldSession::from_builder(bundle(), 17, platform_builder()).unwrap();
    let host = HOST;
    let info = platform_session_info();
    session
        .step(InputState {
            actions: BTreeMap::new(),
            messages: vec![HostMessage::Session(info).to_input_message(host, None)],
        })
        .unwrap();
    session
        .step(InputState {
            actions: BTreeMap::from([("ask".into(), 1.)]),
            messages: Vec::new(),
        })
        .unwrap();
    let platform = |session: &WorldSession| {
        session
            .active()
            .engine()
            .world()
            .resource::<PlatformState>()
            .unwrap()
            .clone()
    };
    let before = platform(&session);
    assert_eq!(before.requests.records.len(), 2);
    assert!(
        before
            .requests
            .records
            .values()
            .all(|record| record.pending())
    );
    assert!(before.requests.records[&1].owned && !before.requests.records[&2].owned);

    // Travel: the session resource crosses, the scene-scoped owners do not.
    travel(&mut session);
    assert_eq!(session.active_scene(), LEVEL);
    let world = session.active().engine().world();
    assert!(
        !world
            .resource::<PlatformOwners>()
            .unwrap()
            .synced_with(platform(&session).boundary),
        "the destination has not run its first boundary yet"
    );
    assert_eq!(
        platform(&session).requests.records.len(),
        2,
        "carried by the session resource"
    );
    session.step(InputState::default()).unwrap();

    let after = platform(&session);
    let world = session.active().engine().world();
    assert!(
        world
            .resource::<PlatformOwners>()
            .unwrap()
            .synced_with(after.boundary)
    );
    let seen = world.resource::<PlatformSeen>().unwrap();
    assert!(seen.recorded);
    assert_eq!(
        seen.states,
        [
            r#"{"state":"done","outcome":{"status":"abandoned"}}"#,
            r#"{"state":"pending"}"#
        ],
        "owned request abandoned and unowned one carried, both before the first system tick"
    );
    assert!(
        after
            .receipts
            .ring
            .iter()
            .any(|receipt| receipt.code == ReceiptCode::OwnerLeftScene)
    );
    // The abandoned record can still be taken by the game; the carried one stays pending.
    assert!(!after.requests.records[&1].owned);
    assert!(after.requests.records[&2].pending());
}

fn archive_bundle() -> WorldBundle {
    let mut source = bundle();
    source
        .scenes
        .get_mut(HUB)
        .unwrap()
        .entities
        .get_mut(META)
        .unwrap()
        .components
        .insert(WORLD_ARCHIVE.into(), json!({"scenes":[HUB]}));
    source
}

fn start_platform_session(session: &mut WorldSession, extra: Vec<engine_core::InputMessage>) {
    use engine_platform::wire::HostMessage;
    let mut messages =
        vec![HostMessage::Session(platform_session_info()).to_input_message(HOST, None)];
    messages.extend(extra);
    session
        .step(InputState {
            actions: BTreeMap::new(),
            messages,
        })
        .unwrap();
}

fn act(session: &mut WorldSession, action: &str) {
    session
        .step(InputState {
            actions: BTreeMap::from([(action.into(), 1.)]),
            messages: Vec::new(),
        })
        .unwrap();
}

/// A world archive restores the scene-scoped owners companion with stale entries
/// while the session resource moved on (the record was abandoned at the other scene's
/// first boundary, and perhaps taken). Return travel must not be refused.
fn archived_return_after_owned_request(take: bool) {
    use engine_platform::state::{PlatformOwners, PlatformState};
    let mut session = WorldSession::from_builder(archive_bundle(), 17, platform_builder()).unwrap();
    start_platform_session(&mut session, Vec::new());
    act(&mut session, "ask");
    travel(&mut session);
    assert_eq!(session.active_scene(), LEVEL);
    session.step(InputState::default()).unwrap();
    if take {
        act(&mut session, "take");
    }
    travel(&mut session);
    assert_eq!(session.active_scene(), HUB, "return travel is not refused");
    let world = session.active().engine().world();
    let (state, owners) = (
        world.resource::<PlatformState>().unwrap(),
        world.resource::<PlatformOwners>().unwrap(),
    );
    assert!(
        owners.owners.contains_key(&1) && !owners.synced_with(state.boundary),
        "the archive restored a stale entry into an unsynced companion"
    );
    session.step(InputState::default()).unwrap();
    let world = session.active().engine().world();
    let (state, owners) = (
        world.resource::<PlatformState>().unwrap(),
        world.resource::<PlatformOwners>().unwrap(),
    );
    assert!(owners.owners.is_empty(), "step 1 dropped the stale entry");
    assert!(owners.synced_with(state.boundary));
    assert_eq!(state.requests.records.contains_key(&1), !take);
    assert!(
        state.requests.records[&2].pending(),
        "the unowned request carries over"
    );
    // The world keeps running and validating.
    session.step(InputState::default()).unwrap();
}

#[test]
fn archived_return_travel_after_owned_request_untaken() {
    archived_return_after_owned_request(false);
}

#[test]
fn archived_return_travel_after_owned_request_taken() {
    archived_return_after_owned_request(true);
}

/// Legacy (non-shared-clock) travel restarts the destination tick at 0, while
/// the clock sample is anchored to a world tick in a session resource. `now` must keep
/// running across the travel and `elapsed_since` a pre-travel stamp must not report
/// the clock going backwards.
#[test]
fn wall_clock_does_not_step_back_across_legacy_travel() {
    use engine_platform::api;
    use engine_platform::wire::{ClockSample, HostMessage, Trust};
    let sample = HostMessage::ClockSample(ClockSample {
        utc_ms: 1_700_000_000_000,
        utc_offset_min: 60,
        monotonic_ms: 5_000,
        boot: Some(engine_platform::Uuid::from_u128(0xb007)),
        trust: Trust::Device,
    })
    .to_input_message(HOST, None);
    let mut session = WorldSession::from_builder(bundle(), 17, platform_builder()).unwrap();
    start_platform_session(&mut session, vec![sample]);
    for _ in 0..50 {
        session.step(InputState::default()).unwrap();
    }
    let world = session.active().engine().world();
    let (before, source_tick) = (api::now(world).unwrap(), world.tick());
    assert!(before.utc_ms >= 1_700_000_000_800 && source_tick >= 50);
    let stamp = before.stamp();

    travel(&mut session);
    assert_eq!(session.active_scene(), LEVEL);
    // EI-348: before the destination's first platform boundary (where destination startup
    // systems and a host reading the view run) the tick restarted at 0 while the sample is
    // still anchored to the source tick. Reads must already continue from the source time.
    let world = session.active().engine().world();
    assert!(world.tick() < source_tick, "the destination tick restarted");
    let early = api::now(world).unwrap();
    assert!(
        early.utc_ms >= before.utc_ms && early.monotonic_ms >= before.monotonic_ms,
        "now never steps back before the destination's first boundary: {early:?} < {before:?}"
    );
    assert_eq!(api::stamp(world), Some(early.stamp()));
    let early_elapsed = api::elapsed_since(world, &stamp).unwrap();
    assert_eq!(early_elapsed.backwards_ms, 0);
    assert!(early_elapsed.ms < 1_000, "{early_elapsed:?}");

    session.step(InputState::default()).unwrap();
    let world = session.active().engine().world();
    assert!(world.tick() < source_tick, "the destination tick restarted");
    let after = api::now(world).unwrap();
    assert!(
        after.utc_ms >= before.utc_ms && after.monotonic_ms >= before.monotonic_ms,
        "now never steps back across travel"
    );
    let elapsed = api::elapsed_since(world, &stamp).unwrap();
    assert_eq!(elapsed.backwards_ms, 0);
    assert!(elapsed.ms < 1_000, "{elapsed:?}");

    for _ in 0..30 {
        session.step(InputState::default()).unwrap();
    }
    let world = session.active().engine().world();
    let later = api::now(world).unwrap();
    assert!(
        later.monotonic_ms >= after.monotonic_ms + 450,
        "now keeps running in the destination world"
    );
    assert_eq!(api::elapsed_since(world, &stamp).unwrap().backwards_ms, 0);
}

#[test]
fn scripted_destination_registers_one_catalog_before_travel_and_restore() {
    let mut world = bundle();
    world.scenes.get_mut(LEVEL).unwrap().entities.insert(ALTERNATE.into(),
        serde_json::from_value(json!({
            "label":"Charge","parent":null,
            "components":{
                "engine.transform3d@1":engine_core::Transform::default(),
                "engine.input_map@1":{"bindings":[{"action":"charge","kind":"keyboard","code":"KeyW","value":1.0}]},
                "engine.script@1":{"enabled":true,"params":{},"fuel_limit":2000,
                    "source":r#"if input_down("charge") { game_set("charged", true); }"#}
            }
        })).unwrap());
    let mut game = WorldSession::new(world.clone(), 17).unwrap();
    let catalog = game.active().catalog();
    let input = InputState {
        actions: BTreeMap::from([("charge".to_string(), 1.0)]),
        ..InputState::default()
    };
    game.step(input.clone()).unwrap();
    let save = game.save_game("before travel").unwrap();
    let mut restored = WorldSession::from_save(world.clone(), save).unwrap();
    for session in [&mut game, &mut restored] {
        session
            .prepare_transition(OUT, session.status().epoch)
            .unwrap();
        session.activate_pending().unwrap();
        assert_eq!(session.active().catalog(), catalog);
        session.step(input.clone()).unwrap();
        assert_eq!(
            session.snapshot().unwrap().active.resources["engine.script_state@1"]["globals"]["charged"],
            true
        );
    }
    assert_eq!(game.snapshot().unwrap(), restored.snapshot().unwrap());
    let loaded = WorldSession::from_save(world, game.save_game("after travel").unwrap()).unwrap();
    assert_eq!(loaded.snapshot().unwrap(), game.snapshot().unwrap());
}

const PERIODIC: engine_core::ValidationPolicy =
    engine_core::ValidationPolicy::Periodic { every: 3 };

#[derive(Component, Clone, Serialize, Deserialize)]
struct Link {
    target: String,
}

fn broken_link_session() -> WorldSession {
    let mut source = bundle();
    source
        .scenes
        .get_mut(HUB)
        .unwrap()
        .entities
        .get_mut(META)
        .unwrap()
        .components
        .insert("test.link@1".into(), json!({"target":META}));
    let mut factory = progress_builder('a');
    factory
        .register_component::<Link>("test.link@1", json!({}), |link| {
            if link.target.is_empty() {
                Err("empty link".into())
            } else {
                Ok(())
            }
        })
        .unwrap();
    factory.add_restore_validator(|world| {
        for (_, link) in world.iter::<Link>() {
            if !world.contains(&link.target) {
                return Err("dangling link".into());
            }
        }
        Ok(())
    });
    factory
        .register_action("break", "Break link", 0., 2.)
        .unwrap();
    factory
        .add_system(SystemDescriptor::new("test.link"), |world, tick| {
            let action = tick.input.action("break");
            if action > 0. {
                world.get_mut::<Link>(META).unwrap().target = if action == 1. {
                    ALTERNATE.into()
                } else {
                    String::new()
                };
            }
            Ok(())
        })
        .unwrap();
    let mut game = WorldSession::from_builder(source, 17, factory).unwrap();
    game.set_validation_policy(PERIODIC).unwrap();
    game
}

fn assert_quarantined(game: &mut WorldSession) {
    let status = game.status();
    assert_eq!(status.phase, SessionPhase::Failed);
    assert!(status.pending.is_none());
    assert!(game.take_prepared(status.epoch).is_err());
    assert!(game.cancel(status.epoch).is_err());
    assert!(game.save_game("slot").is_err());
    assert!(game.capture_progress("slot").is_err());
    assert!(game.active().try_checkpoint().is_err());
    assert!(game.step(InputState::default()).is_err());
}

#[test]
fn periodic_faults_at_write_schedule_save_or_source_admission() {
    use engine_core::ForcedValidation;
    let broken = |value, travel| InputState {
        actions: [("break".into(), value), ("travel".into(), travel)].into(),
        ..Default::default()
    };
    let mut game = broken_link_session();
    assert!(
        game.step(broken(2., 0.))
            .unwrap_err()
            .message
            .contains("empty link")
    );
    assert_quarantined(&mut game);

    // The same refused travel leaves the same session clock and fault under either policy.
    let [full, periodic] = [engine_core::ValidationPolicy::Full, PERIODIC].map(|policy| {
        let mut game = broken_link_session();
        game.set_validation_policy(policy).unwrap();
        let mut now = 0.;
        let (step, profile) = game.step_profiled(broken(1., 1.), &mut || {
            now += 1.;
            now
        });
        let error = step.unwrap_err();
        assert_eq!(game.preparation_entries(), u64::from(policy == PERIODIC));
        assert_eq!((game.session_tick(), profile.session_after), (0, 0));
        assert_eq!(error.details["session_tick"], 0);
        (error.code, error.message, error.details)
    });
    assert_eq!(full, periodic);

    for gate in ["schedule", "save", "host", "game"] {
        let mut game = broken_link_session();
        let good = game.save_game("good").unwrap();
        let step = game.step(broken(1., if gate == "game" { 1. } else { 0. }));
        let fault = if gate == "game" {
            step.unwrap_err()
        } else {
            step.unwrap();
            assert!(game.save_game("bad").is_err());
            assert_eq!(
                game.capture_progress("bad").unwrap_err().code,
                "progress_world_invalid"
            );
            assert!(game.active().try_checkpoint().is_err());
            match gate {
                "schedule" => {
                    game.step(InputState::default()).unwrap();
                    game.step(InputState::default()).unwrap_err()
                }
                "save" => game.validate_full().unwrap_err(),
                _ => game
                    .prepare_transition(OUT, game.status().epoch)
                    .unwrap_err(),
            }
        };
        assert!(fault.message.contains("dangling link"), "{fault}");
        // Only the automatic step's own admission withdraws its tick.
        let completed = match gate {
            "game" => 0,
            "schedule" => 2,
            _ => 1,
        };
        if gate != "schedule" {
            assert_eq!(game.session_tick(), completed, "{gate}");
        }
        let receipt = game.active().engine().validation_receipt();
        match gate {
            "game" | "host" => {
                assert_eq!(receipt.last_reason, ForcedValidation::Admission);
                assert_eq!((receipt.full_steps, receipt.partial_steps), (1, 0));
            }
            "schedule" => assert_eq!(receipt.last_reason, ForcedValidation::Schedule),
            _ => {}
        }
        assert_quarantined(&mut game);
        game.load_game(good).unwrap();
        assert_eq!(game.active().engine().validation_policy(), PERIODIC);
        game.step(InputState::default()).unwrap();
    }
}

#[test]
fn policy_follows_the_owner_across_pages_pause_cancel_and_detached_activation() {
    use engine_core::{ForcedValidation, ValidationPolicy};
    let mut factory = builder();
    factory.enable_player_controls("pause").unwrap();
    let mut game = WorldSession::from_builder(bundle(), 17, factory).unwrap();
    assert_eq!(
        game.active().engine().validation_policy(),
        ValidationPolicy::Full
    );
    assert!(
        game.set_validation_policy(ValidationPolicy::Periodic { every: 0 })
            .is_err()
    );
    game.set_validation_policy(PERIODIC).unwrap();
    let pages = BTreeMap::new();
    let plan = engine_features::chunk_page_plan(game.active().engine()).unwrap();
    game = game.chunk_page_candidate(&plan, &pages).unwrap();
    assert_eq!(game.active().engine().validation_policy(), PERIODIC);
    game.set_player_paused(true).unwrap();
    game.step(InputState::default()).unwrap();
    assert_eq!(game.session_tick(), 0);
    let ticket = game.prepare_transition(OUT, game.status().epoch).unwrap();
    assert_eq!(
        game.active().engine().validation_receipt().last_reason,
        ForcedValidation::Admission
    );
    let stale = game.take_prepared(ticket.epoch).unwrap();
    game.cancel(ticket.epoch).unwrap();
    assert_eq!(game.active().engine().validation_policy(), PERIODIC);
    game.set_player_paused(false).unwrap();
    let save = game.save_game("hub").unwrap();
    game = game.saved_candidate(save.clone()).unwrap();
    assert_eq!(game.active().engine().validation_policy(), PERIODIC);
    let ticket = game.prepare_transition(OUT, game.status().epoch).unwrap();
    let candidate = game.take_prepared(ticket.epoch).unwrap();
    let plan = engine_features::chunk_page_plan(candidate.simulation().engine()).unwrap();
    let candidate = candidate.chunk_page_candidate(&plan, &pages).unwrap();
    assert_eq!(
        candidate.simulation().engine().validation_policy(),
        PERIODIC
    );
    let switched = ValidationPolicy::Periodic { every: 7 };
    game.set_validation_policy(switched).unwrap();
    assert!(game.activate(stale).is_err());
    game.activate(candidate).unwrap();
    assert_eq!(game.active().engine().validation_policy(), switched);
    assert_eq!(
        game.saved_candidate(save.clone())
            .unwrap()
            .active()
            .engine()
            .validation_policy(),
        switched
    );
    game.load_game(save).unwrap();
    assert_eq!(game.active().engine().validation_policy(), switched);
}

#[test]
fn admission_preserves_full_step_reason_and_count() {
    use engine_core::{ForcedValidation, ValidationPolicy};
    thread_local! {
        static SOURCE_CHECKS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    }
    for (policy, reason) in [
        (ValidationPolicy::Full, ForcedValidation::Policy),
        (
            ValidationPolicy::Periodic { every: 1 },
            ForcedValidation::Schedule,
        ),
        (PERIODIC, ForcedValidation::Admission),
    ] {
        SOURCE_CHECKS.set(0);
        let mut factory = builder();
        factory.add_restore_validator(|world| {
            if world.scene_id() == HUB && world.tick() == 1 {
                SOURCE_CHECKS.set(SOURCE_CHECKS.get() + 1);
            }
            Ok(())
        });
        let mut game = WorldSession::from_builder(bundle(), 17, factory).unwrap();
        game.set_validation_policy(policy).unwrap();
        game.step(InputState {
            actions: [("travel".into(), 1.)].into(),
            ..Default::default()
        })
        .unwrap();
        let r = game.active().engine().validation_receipt();
        assert_eq!(SOURCE_CHECKS.get(), 1, "{policy:?}");
        assert_eq!(
            (r.full_steps, r.partial_steps, r.last_reason),
            (1, 0, reason)
        );
        game.activate_pending().unwrap();
        assert_eq!(game.active().engine().validation_policy(), policy);
    }
}

#[test]
fn explicit_check_and_policy_change_while_prepared_keep_the_same_ticket() {
    use engine_core::{ForcedValidation, ValidationPolicy};
    let mut game = session();
    game.set_validation_policy(PERIODIC).unwrap();
    game.step(InputState::default()).unwrap();
    let explicit = game.validate_full().unwrap();
    assert_eq!(explicit.last_reason, ForcedValidation::Explicit);
    let ticket = game.prepare_transition(OUT, game.status().epoch).unwrap();
    assert_eq!(game.active().engine().validation_receipt(), explicit);
    assert!(
        game.set_validation_policy(ValidationPolicy::Periodic { every: 601 })
            .is_err()
    );
    assert_eq!(game.active().engine().validation_policy(), PERIODIC);
    game.set_validation_policy(ValidationPolicy::Full).unwrap();
    let candidate = game.take_prepared(ticket.epoch).unwrap();
    assert_eq!(candidate.ticket(), &ticket);
    assert_eq!(
        candidate.simulation().engine().validation_policy(),
        ValidationPolicy::Full
    );
    game.activate(candidate).unwrap();
    assert_eq!(
        game.active().engine().validation_policy(),
        ValidationPolicy::Full
    );
}

#[test]
fn periodic_platform_steps_keep_their_forced_reason_even_on_travel() {
    use engine_core::ForcedValidation;
    let mut game = WorldSession::from_builder(bundle(), 17, platform_builder()).unwrap();
    game.set_validation_policy(PERIODIC).unwrap();
    start_platform_session(&mut game, Vec::new());
    assert_eq!(
        game.active().engine().validation_receipt().last_reason,
        ForcedValidation::HostMessage
    );
    game.step(InputState {
        actions: [("ask".into(), 1.), ("travel".into(), 1.)].into(),
        ..Default::default()
    })
    .unwrap();
    let receipt = game.active().engine().validation_receipt();
    assert!(matches!(
        receipt.last_reason,
        ForcedValidation::Watermark(_)
    ));
    assert_eq!((receipt.full_steps, receipt.partial_steps), (2, 0));
    game.activate_pending().unwrap();
    assert_eq!(game.active().engine().validation_policy(), PERIODIC);
}

#[test]
fn network_authority_rejects_an_unchecked_fast_restore() {
    let mut factory = progress_builder('a');
    factory
        .add_plugin(engine_runtime::network::NetworkPlugin)
        .unwrap();
    factory
        .register_component::<Link>("test.link@1", json!({}), |_| Ok(()))
        .unwrap();
    factory.add_restore_validator(|world| {
        for (_, link) in world.iter::<Link>() {
            if !world.contains(&link.target) {
                return Err("dangling link".into());
            }
        }
        Ok(())
    });
    factory
        .add_system(SystemDescriptor::new("test.unlink"), |world, _| {
            world.get_mut::<Link>(META).unwrap().target = ALTERNATE.into();
            Ok(())
        })
        .unwrap();
    let mut scene = bundle().scenes.remove(HUB).unwrap();
    scene
        .entities
        .get_mut(META)
        .unwrap()
        .components
        .insert("test.link@1".into(), json!({"target":META}));
    let mut simulation = engine_runtime::Simulation::from_builder(factory, scene, 17).unwrap();
    let engine = simulation.engine_mut();
    engine.set_validation_policy(PERIODIC).unwrap();
    engine.step(InputState::default()).unwrap();
    let unchecked = engine.fast_snapshot().unwrap();
    engine.fast_restore(&unchecked).unwrap();
    let error = engine_runtime::network::NetworkServer::new(
        simulation,
        "test-session".into(),
        [("peer".into(), "a".repeat(40))].into(),
    )
    .err()
    .expect("an unchecked restore must not become authority");
    assert!(error.contains("dangling link"), "{error}");
}
