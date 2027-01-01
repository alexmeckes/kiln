#[path = "../examples/support/layers.rs"]
mod fixture;
use engine_core::{InputState, SystemDescriptor, Transform};
use engine_features::*;
use engine_runtime::session::{WorldBundle, WorldSession};
use fixture::*;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
static STARTS: AtomicUsize = AtomicUsize::new(0);
#[path = "../../engine_physics/examples/support/navigation_demo.rs"]
mod navigation;
#[path = "../../engine_physics2d/examples/support/navigation2d.rs"]
mod navigation2d;
#[path = "../../engine_physics/examples/support/root_motion_character.rs"]
mod root_motion;
#[path = "../../engine_physics2d/examples/support/top_down.rs"]
mod top_down;

#[test]
fn physical_receipts_rebase_with_their_backend_copies() {
    let cases = [
        (
            root_motion::builder().unwrap(),
            root_motion::scene(),
            root_motion::input(1., 0., 0.),
        ),
        (
            navigation::builder().unwrap(),
            navigation::scene(false, false, [2., 0., 2.]),
            navigation::input(1., 0.),
        ),
        (
            navigation2d::builder().unwrap(),
            navigation2d::scene([3., 2.]),
            InputState::default(),
        ),
        (
            top_down::builder().unwrap(),
            top_down::scene(),
            top_down::input([1., 0.]),
        ),
    ];
    for (builder, scene, input) in cases {
        for ticks in [0, 1, 7] {
            let mut engine = builder.clone().build(scene.clone(), 17).unwrap();
            for _ in 0..ticks {
                engine.step(input.clone()).unwrap();
            }
            let before = engine.snapshot().unwrap();
            let mut resumed = engine.dormant_candidate(ticks + 40).unwrap();
            let mut restored = resumed
                .restored_candidate(resumed.checkpoint().unwrap())
                .unwrap();
            assert_eq!(engine.snapshot().unwrap(), before);
            for _ in 0..3 {
                resumed.step(input.clone()).unwrap();
                restored.step(input.clone()).unwrap();
                assert_eq!(resumed.snapshot().unwrap(), restored.snapshot().unwrap());
            }
        }
    }
}
fn source() -> WorldBundle {
    let mut bundle = fixture::bundle();
    bundle
        .scenes
        .get_mut(BASE)
        .unwrap()
        .entities
        .get_mut(META)
        .unwrap()
        .components
        .insert(WORLD_ARCHIVE.into(), json!({"scenes":[BASE,OTHER]}));
    bundle
}
fn travel(session: &mut WorldSession, edge: &str) {
    session
        .prepare_transition(edge, session.status().epoch)
        .unwrap();
    session.activate_pending().unwrap();
}

#[test]
fn self_travel_retains_the_live_scene_even_before_the_first_tick() {
    const SELF: &str = "7f000000-0000-4000-8000-000000000030";
    let mut bundle = source();
    bundle
        .scenes
        .get_mut(BASE)
        .unwrap()
        .entities
        .get_mut(META)
        .unwrap()
        .components
        .get_mut(WORLD)
        .unwrap()["transitions"][SELF] = json!({"label":"Reenter", "from":BASE,"to":BASE});
    let mut session = WorldSession::from_builder(bundle, 3, fixture::builder().unwrap()).unwrap();
    travel(&mut session, SELF);
    assert!(session.snapshot().unwrap().archives.is_empty());
    for _ in 0..9 {
        session.step(InputState::default()).unwrap();
    }
    let pose = session
        .active()
        .engine()
        .world()
        .get::<Transform>(BODY)
        .unwrap()
        .clone();
    travel(&mut session, SELF);
    assert_eq!(
        session
            .active()
            .engine()
            .world()
            .get::<Transform>(BODY)
            .unwrap(),
        &pose
    );
    travel(&mut session, OUT);
    session.step(InputState::default()).unwrap();
    travel(&mut session, BACK);
    assert_eq!(
        session
            .active()
            .engine()
            .world()
            .get::<Transform>(BODY)
            .unwrap(),
        &pose
    );
}

fn rechecksum(save: &mut engine_runtime::session::SessionSave) {
    let legacy = engine_core::canonical_hash(&(
        &save.format,
        save.version,
        &save.label,
        &save.world_id,
        &save.world_revision,
        &save.active_scene,
        save.session_tick,
        save.transition_sequence,
        &save.checkpoint,
    ))
    .unwrap();
    save.checksum = if save.archives.is_empty() {
        legacy
    } else {
        engine_core::canonical_hash(&(legacy, &save.archives)).unwrap()
    };
}

#[test]
fn rehashed_archive_identity_forgeries_are_rejected_atomically() {
    let mut session = WorldSession::from_builder(source(), 1, fixture::builder().unwrap()).unwrap();
    session.step(InputState::default()).unwrap();
    travel(&mut session, OUT);
    let save = session.save_game("identity").unwrap();
    let before = session.snapshot().unwrap();
    for case in 0..5 {
        let mut corrupt = save.clone();
        match case {
            0 => corrupt.archives.get_mut(BASE).unwrap().session_tick += 1,
            1 => corrupt.archives.get_mut(BASE).unwrap().transition_sequence += 1,
            2 => {
                let value = corrupt.archives.remove(BASE).unwrap();
                corrupt.archives.insert(OTHER.into(), value);
            }
            3 => {
                let value = corrupt.archives.remove(BASE).unwrap();
                corrupt.archives.insert(LAYER.into(), value);
            }
            _ => {
                corrupt
                    .archives
                    .get_mut(BASE)
                    .unwrap()
                    .checkpoint
                    .scene_revision = "changed".into();
            }
        }
        rechecksum(&mut corrupt);
        assert!(
            session.load_game(corrupt).is_err(),
            "Accepted forged archive {case}"
        );
        assert_eq!(session.snapshot().unwrap(), before);
    }
    let mut changed = source();
    changed.scenes.get_mut(BASE).unwrap().label = "Changed source".into();
    assert!(WorldSession::from_builder_save(changed, save, fixture::builder().unwrap()).is_err());
}
#[test]
fn archived_scene_restores_physics_and_entities_without_startup_and_keeps_current_persistence() {
    STARTS.store(0, Ordering::SeqCst);
    let mut builder = fixture::builder().unwrap();
    builder
        .add_startup_system(SystemDescriptor::new("archive.startup.probe"), |_, _| {
            STARTS.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .unwrap();
    let mut session = WorldSession::from_builder(source(), 41, builder.clone()).unwrap();
    session
        .prepare_layers(request(true), session.status().epoch)
        .unwrap();
    session.activate_pending().unwrap();
    for _ in 0..30 {
        session.step(InputState::default()).unwrap();
    }
    let before = session.snapshot().unwrap();
    let position = before.active.scene.entities[BODY].components["engine.transform3d@1"].clone();
    travel(&mut session, OUT);
    assert_eq!(session.snapshot().unwrap().archives.len(), 1);
    for _ in 0..10 {
        session
            .step(InputState {
                actions: std::collections::BTreeMap::from([("focus".into(), 1.)]),
                messages: vec![],
            })
            .unwrap();
    }
    let save = session.save_game("dormant").unwrap();
    let mut restored = WorldSession::from_builder_save(source(), save, builder).unwrap();
    assert_eq!(
        STARTS.load(Ordering::SeqCst),
        2,
        "Loading archives ran startup"
    );
    for run in [&mut session, &mut restored] {
        travel(run, BACK);
        let after = run.snapshot().unwrap();
        assert_eq!(
            after.active.scene.entities[BODY].components["engine.transform3d@1"],
            position
        );
        assert_eq!(
            run.active()
                .engine()
                .world()
                .get::<Transform>(FOCUS)
                .unwrap()
                .translation[0],
            10.
        );
        assert!(run.status().loaded_layers.contains(LAYER));
        assert_eq!(after.active.tick, 40);
        run.step(InputState::default()).unwrap();
    }
    assert_eq!(session.snapshot().unwrap(), restored.snapshot().unwrap());
    assert_eq!(STARTS.load(Ordering::SeqCst), 2, "Reentry ran startup");
}
#[test]
fn preparation_cancellation_capacity_and_corrupt_saves_leave_authority_unchanged() {
    let mut session = WorldSession::from_builder(source(), 1, fixture::builder().unwrap()).unwrap();
    session.step(InputState::default()).unwrap();
    let before = session.snapshot().unwrap();
    let ticket = session
        .prepare_transition(OUT, session.status().epoch)
        .unwrap();
    assert_eq!(session.state_hash().unwrap(), before.state_hash);
    assert_eq!(
        session.snapshot().unwrap(),
        before,
        "Preparation published an archive"
    );
    let candidate = session.take_prepared(ticket.epoch).unwrap();
    session.cancel(ticket.epoch).unwrap();
    assert!(session.activate(candidate).is_err());
    assert_eq!(session.snapshot().unwrap(), before);
    travel(&mut session, OUT);
    let before = session.snapshot().unwrap();
    assert_eq!(session.state_hash().unwrap(), before.state_hash);
    let mut save = session.save_game("corrupt").unwrap();
    save.archives
        .get_mut(BASE)
        .unwrap()
        .checkpoint
        .scene
        .entities
        .remove(BODY);
    assert!(session.load_game(save).is_err());
    assert_eq!(session.snapshot().unwrap(), before);
    let mut small = source();
    small
        .scenes
        .get_mut(BASE)
        .unwrap()
        .entities
        .get_mut(META)
        .unwrap()
        .components
        .get_mut(WORLD_ARCHIVE)
        .unwrap()["max_bytes"] = json!(1);
    let mut limited = WorldSession::from_builder(small, 1, fixture::builder().unwrap()).unwrap();
    let before = limited.snapshot().unwrap();
    assert_eq!(
        limited
            .prepare_transition(OUT, limited.status().epoch)
            .unwrap_err()
            .code,
        "archive_size"
    );
    assert_eq!(limited.snapshot().unwrap(), before);
}

#[test]
fn removals_spawns_scene_resources_and_declared_deliveries_survive_dormancy() {
    const ADDED: &str = "7f000000-0000-4000-8000-000000000020";
    const SIGNAL: &str = "7f000000-0000-4000-8000-000000000022";
    let mut builder = fixture::builder().unwrap();
    builder
        .register_action("edit", "Remove and spawn scene-local entities", 0., 1.)
        .unwrap();
    builder.add_system(SystemDescriptor::new("archive.edit").before("physics.step"),|world,tick| {
        if tick.input.action("edit") > 0. && world.contains(BODY) {
            world.despawn(BODY)?;
            world.spawn(ADDED,fixture::entity("Live spawn",json!({"engine.transform3d@1":{"translation":[7,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}})))?;
            emit_behavior_signal(world, ADDED, Some(SIGNAL), "wake")?;
        }
        Ok(())
    }).unwrap();
    let mut source = source();
    source.scenes.get_mut(BASE).unwrap().entities.insert(ADDED.replace("020","021"),fixture::entity("Waiting behavior",json!({BEHAVIOR:{"initial":"waiting","states":[{"name":"waiting","transitions":[{"to":"done","trigger":{"kind":"after","ticks":{"kind":"literal","value":{"type":"integer","value":3}}}}]},{"name":"done"}]}})));
    source.scenes.get_mut(BASE).unwrap().entities.insert(SIGNAL.into(), fixture::entity("Signal receiver", json!({BEHAVIOR:{"initial":"waiting","states":[{"name":"waiting","transitions":[{"to":"done","trigger":{"kind":"signal","name":"wake"}}]},{"name":"done"}]}})));
    let mut session = WorldSession::from_builder(source.clone(), 2, builder.clone()).unwrap();
    session
        .step(InputState {
            actions: std::collections::BTreeMap::from([("edit".into(), 1.)]),
            messages: vec![],
        })
        .unwrap();
    let behavior_id = ADDED.replace("020", "021");
    let before = session
        .active()
        .engine()
        .world()
        .get::<BehaviorState>(&behavior_id)
        .unwrap()
        .clone();
    travel(&mut session, OUT);
    for _ in 0..40 {
        session.step(InputState::default()).unwrap();
    }
    let save = session.save_game("pending signal").unwrap();
    let mut restored = WorldSession::from_builder_save(source, save, builder).unwrap();
    travel(&mut restored, BACK);
    travel(&mut session, BACK);
    assert_eq!(session.snapshot().unwrap(), restored.snapshot().unwrap());
    assert!(!session.active().engine().world().contains(BODY));
    assert!(session.active().engine().world().contains(ADDED));
    let behavior = session
        .active()
        .engine()
        .world()
        .get::<BehaviorState>(&behavior_id)
        .unwrap();
    assert_eq!(behavior.elapsed_ticks, before.elapsed_ticks);
    assert_eq!(behavior.entered_tick, before.entered_tick + 40);
    assert_eq!(behavior.state, "waiting");
    let signals = session
        .active()
        .engine()
        .world()
        .resource::<BehaviorSignals>()
        .unwrap();
    assert_eq!(signals.pending.len(), 1);
    assert_eq!(
        signals.pending[0].delivery_tick,
        session.status().session_tick
    );
    session.step(InputState::default()).unwrap();
    assert_eq!(
        session
            .active()
            .engine()
            .world()
            .get::<BehaviorState>(&behavior_id)
            .unwrap()
            .state,
        "waiting"
    );
    assert_eq!(
        session
            .active()
            .engine()
            .world()
            .get::<BehaviorState>(SIGNAL)
            .unwrap()
            .state,
        "done"
    );
    restored.step(InputState::default()).unwrap();
    assert_eq!(session.snapshot().unwrap(), restored.snapshot().unwrap());
}

#[test]
fn periodic_archive_round_trip_matches_every_tick_and_save_byte() {
    let new = || WorldSession::from_builder(source(), 41, fixture::builder().unwrap()).unwrap();
    let mut full = new();
    let mut periodic = new();
    let policy = engine_core::ValidationPolicy::Periodic { every: 3 };
    periodic.set_validation_policy(policy).unwrap();
    for index in 0..9 {
        for game in [&mut full, &mut periodic] {
            game.step(InputState {
                actions: [("focus".into(), 0.25)].into(),
                ..Default::default()
            })
            .unwrap();
        }
        assert_eq!(full.state_hash().unwrap(), periodic.state_hash().unwrap());
        if index == 1 || index == 5 {
            for game in [&mut full, &mut periodic] {
                travel(game, if index == 1 { OUT } else { BACK });
                assert_eq!(game.snapshot().unwrap().archives.len(), 1);
            }
        }
        assert_eq!(periodic.active().engine().validation_policy(), policy);
        assert_eq!(full.state_hash().unwrap(), periodic.state_hash().unwrap());
        let bytes = |game: &WorldSession| {
            serde_json::to_vec(&game.save_game("round trip").unwrap()).unwrap()
        };
        assert_eq!(bytes(&full), bytes(&periodic));
    }
    assert_eq!(periodic.active_scene(), BASE);
    assert_eq!(periodic.transition_sequence(), 2);
    assert_eq!(full.snapshot().unwrap(), periodic.snapshot().unwrap());
}
