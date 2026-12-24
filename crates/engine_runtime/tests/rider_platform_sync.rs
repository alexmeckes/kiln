//! Deterministic end-to-end verification for issue #300:
//! Draw riders and their platform at the same moment.
//!
//! Covers:
//! 1. Standing local player on a translating AND rotating platform owned/steered by
//!    a remote peer has zero visible slip across fractional presentation times `alpha`.
//! 2. Remote riders standing on moving/rotating platforms (locally owned, remotely
//!    owned, or unowned) are interpolated in platform-local space and composed with
//!    the platform's drawn pose with zero visible slip across fractional times.
//! 3. Clean mount/dismount transition when a rider boards or leaves a moving platform
//!    (no NaN, no unexpected pop, strict presentation-only read-only invariant).

#![cfg(feature = "physics3d")]

use engine_core::kinematic_commands::{KinematicCommands, acknowledge_kinematic_command};
use engine_core::rotation_move::RotationMove;
use engine_core::{EngineBuilder, InputState, RenderEntity, SystemDescriptor, Transform};
use engine_physics::{
    CHARACTER_CONTROLLER, CHARACTER_MOTOR, CHARACTER_PLATFORM, CHARACTER_RIDE, COLLIDER,
    CharacterController, CharacterMotor, CharacterRide, PhysicsPlugin, RIGID_BODY, RigidBody,
    character_foot_offset, queue_platform_move,
};
use engine_runtime::Simulation;
use engine_runtime::network::{
    Actions, NETWORK_INPUTS, NETWORK_OWNER, NetworkIdentity, NetworkOwner, NetworkPlugin,
    NetworkServer, PredictedClient, owned_action,
};
use engine_runtime::presentation::PresentationHistory;
use glam::{Quat, Vec2, Vec3};
use serde_json::json;
use std::collections::BTreeMap;

const DECK_ID: &str = "30000000-0000-4000-8000-000000000001";
const ALICE_ID: &str = "30000000-0000-4000-8000-000000000002";
const CHARLIE_ID: &str = "30000000-0000-4000-8000-000000000003";
const GROUND_ID: &str = "30000000-0000-4000-8000-000000000004";

fn find_entity<'a>(entities: &'a [RenderEntity], id: &str) -> &'a RenderEntity {
    entities
        .iter()
        .find(|e| e.id == id)
        .unwrap_or_else(|| panic!("missing render entity {id}"))
}

fn platform_local_foot(deck: &RenderEntity, rider: &RenderEntity) -> Vec3 {
    let p_pos = Vec3::from_array(deck.translation);
    let p_rot = Quat::from_array(deck.rotation).normalize();
    let r_pos = Vec3::from_array(rider.translation);
    let foot_off = Vec3::from_array(character_foot_offset(rider.scale));
    p_rot.conjugate() * (r_pos + foot_off - p_pos)
}

fn build_deck_scene(deck_owner: Option<&str>) -> engine_model::Scene {
    let mut deck_components = serde_json::Map::from_iter([
        (
            "engine.transform3d@1".into(),
            json!(Transform {
                translation: [0.0, -0.5, 0.0],
                scale: [14.0, 1.0, 14.0],
                ..Default::default()
            }),
        ),
        (
            RIGID_BODY.into(),
            json!(RigidBody {
                kind: "kinematic".into(),
                ..Default::default()
            }),
        ),
        (COLLIDER.into(), json!({ "shape": "box", "sensor": false })),
        (
            CHARACTER_PLATFORM.into(),
            json!({ "rotating": true, "tilting": true }),
        ),
    ]);
    if let Some(peer) = deck_owner {
        deck_components.insert(NETWORK_OWNER.into(), json!({ "peer": peer }));
    }

    serde_json::from_value(json!({
        "schema_version": 1,
        "id": "30000000-0000-4000-8000-000000000000",
        "label": "Issue 300 Rider Platform Sync Fixture",
        "entities": {
            DECK_ID: {
                "label": "Deck",
                "components": deck_components
            },
            ALICE_ID: {
                "label": "AliceRider",
                "components": {
                    "engine.transform3d@1": Transform {
                        translation: [2.5, 0.92, -1.5],
                        scale: [0.8, 1.8, 0.8],
                        ..Default::default()
                    },
                    RIGID_BODY: RigidBody {
                        kind: "kinematic".into(),
                        ..Default::default()
                    },
                    COLLIDER: { "shape": "capsule", "sensor": false },
                    CHARACTER_CONTROLLER: CharacterController::default(),
                    CHARACTER_MOTOR: CharacterMotor::default(),
                    CHARACTER_RIDE: CharacterRide::default(),
                    NETWORK_OWNER: { "peer": "alice" }
                }
            },
            CHARLIE_ID: {
                "label": "CharlieRider",
                "components": {
                    "engine.transform3d@1": Transform {
                        translation: [-2.25, 0.92, 1.75],
                        scale: [0.8, 1.8, 0.8],
                        ..Default::default()
                    },
                    RIGID_BODY: RigidBody {
                        kind: "kinematic".into(),
                        ..Default::default()
                    },
                    COLLIDER: { "shape": "capsule", "sensor": false },
                    CHARACTER_CONTROLLER: CharacterController::default(),
                    CHARACTER_MOTOR: CharacterMotor::default(),
                    CHARACTER_RIDE: CharacterRide::default(),
                    NETWORK_OWNER: { "peer": "charlie" }
                }
            }
        }
    }))
    .unwrap()
}

fn make_deck_simulation(deck_owner: Option<&str>) -> Simulation {
    let scene = build_deck_scene(deck_owner);
    let mut b = EngineBuilder::new();
    b.set_application_identity(&engine_core::canonical_hash(&"rider-platform-sync-v1").unwrap())
        .unwrap();
    b.add_plugin(PhysicsPlugin).unwrap();
    b.add_plugin(NetworkPlugin).unwrap();
    b.register_action("deck_move", "Deck translate+turn", -1.0, 1.0)
        .unwrap();
    b.add_system(
        SystemDescriptor::new("fixture.deck_driver")
            .before("physics.step")
            .reads(NETWORK_INPUTS)
            .reads(NETWORK_OWNER)
            .reads("engine.transform3d@1")
            .writes("engine.physics.kinematic_commands@1"),
        |w, c| {
            let done: Vec<_> = w
                .resource::<KinematicCommands<3>>()
                .unwrap()
                .records
                .iter()
                .filter(|r| r.outcome.is_some() && r.target.entity_id == DECK_ID)
                .map(|r| r.id)
                .collect();
            for record in done {
                acknowledge_kinematic_command::<3>(w, record)?;
            }
            let drive = if w.get::<NetworkOwner>(DECK_ID).is_none() {
                if w.tick() >= 15 { 1.0 } else { 0.0 }
            } else {
                owned_action(w, DECK_ID, "deck_move")
            };
            if drive.abs() > 0.0 {
                let target = w.entity_lifetime(DECK_ID).unwrap();
                queue_platform_move(
                    w,
                    &target,
                    RotationMove {
                        displacement: [drive * 3.0 * c.dt, 0.0, -drive * 1.5 * c.dt],
                        pivot: [0.0; 3],
                        axis: [0.0, 1.0, 0.0],
                        angle: drive * 0.55 * c.dt,
                        max_pair_tests: 65536,
                        max_samples: 65536,
                    },
                )?;
            }
            Ok(())
        },
    )
    .unwrap();
    Simulation::from_builder(b, scene, 300).unwrap()
}

fn verify_sync_for_deck_owner(deck_owner: Option<&str>) {
    let helm_ticket = "helm-sync-ticket-0123456789abcdef0123456789abc";
    let alice_ticket = "alice-sync-ticket-0123456789abcdef0123456789ab";
    let charlie_ticket = "charlie-sync-ticket-0123456789abcdef0123456789";

    let mut tickets = BTreeMap::from([
        ("alice".into(), alice_ticket.into()),
        ("charlie".into(), charlie_ticket.into()),
    ]);
    if deck_owner == Some("helm") {
        tickets.insert("helm".into(), helm_ticket.into());
    }

    let mut server = NetworkServer::new(
        make_deck_simulation(deck_owner),
        "rider-sync".into(),
        tickets,
    )
    .unwrap()
    .with_max_future_ticks(16)
    .unwrap();

    let mut alice_sim = make_deck_simulation(deck_owner);
    let mut charlie_sim = make_deck_simulation(deck_owner);
    let mut helm_sim = (deck_owner == Some("helm")).then(|| make_deck_simulation(deck_owner));

    let id = NetworkIdentity::of(&alice_sim);
    let aw = server.connect("alice", alice_ticket, &id).unwrap();
    let cw = server.connect("charlie", charlie_ticket, &id).unwrap();
    let mut alice = PredictedClient::connect(&mut alice_sim, aw, 6).unwrap();
    let mut charlie = PredictedClient::connect(&mut charlie_sim, cw, 6).unwrap();
    let mut helm = helm_sim.as_mut().map(|sim| {
        let hw = server.connect("helm", helm_ticket, &id).unwrap();
        PredictedClient::connect(sim, hw, 6).unwrap()
    });

    let mut history = PresentationHistory::default();
    history.set_enabled(true, alice_sim.engine());
    history.network_connect(alice_sim.engine(), "alice".into(), 0);

    // Phase 1: Settle both riders onto the deck so CharacterRide.attachment is populated.
    for _ in 0..16 {
        let ap = alice.predict(&mut alice_sim, Actions::new()).unwrap();
        let cp = charlie.predict(&mut charlie_sim, Actions::new()).unwrap();
        server.submit(alice_ticket, ap).unwrap();
        server.submit(charlie_ticket, cp).unwrap();
        if let (Some(h), Some(hsim)) = (&mut helm, &mut helm_sim) {
            let hp = h.predict(hsim, Actions::new()).unwrap();
            server.submit(helm_ticket, hp).unwrap();
        }
        server.tick().unwrap();

        let af = server
            .poll("alice", alice_ticket, alice.generation())
            .unwrap();
        let epoch = af.presentation_epoch;
        let rep = alice
            .receive_with_authoritative(&mut alice_sim, af, |auth| {
                history.network_observe(auth, epoch);
            })
            .unwrap();
        if !rep.ignored {
            history.network_reconciled(alice_sim.engine());
        } else {
            history.observe(alice_sim.engine());
        }
        history.network_elapsed(0.05).unwrap();

        let cf = server
            .poll("charlie", charlie_ticket, charlie.generation())
            .unwrap();
        charlie.receive(&mut charlie_sim, cf).unwrap();
        if let (Some(h), Some(hsim)) = (&mut helm, &mut helm_sim) {
            let hf = server.poll("helm", helm_ticket, h.generation()).unwrap();
            h.receive(hsim, hf).unwrap();
        }
    }

    for rider_id in [ALICE_ID, CHARLIE_ID] {
        let att = alice_sim
            .engine()
            .world()
            .get::<CharacterRide>(rider_id)
            .and_then(|r| r.attachment.as_ref())
            .unwrap_or_else(|| panic!("{rider_id} should be attached to deck"));
        assert_eq!(att.platform.entity_id, DECK_ID);
    }

    let baseline = history.sample(alice_sim.engine(), 1.0, false).unwrap();
    let baseline_deck = find_entity(&baseline.entities, DECK_ID);
    let baseline_alice_foot =
        platform_local_foot(baseline_deck, find_entity(&baseline.entities, ALICE_ID));
    let baseline_charlie_foot =
        platform_local_foot(baseline_deck, find_entity(&baseline.entities, CHARLIE_ID));
    let start_deck_pos = Vec3::from_array(baseline_deck.translation);
    let start_deck_rot = Quat::from_array(baseline_deck.rotation).normalize();

    // Phase 2: Translate + rotate the deck continuously while checking every fractional
    // presentation alpha with a realistic delayed network interpolation cursor.
    // Poll authoritative snapshots every other tick so we exercise BOTH continuous
    // `(previous, current)` fractional interpolation brackets AND reconciled ticks.
    let mut max_alice_slip_xz = 0.0f32;
    let mut max_alice_alpha_spread = 0.0f32;
    let mut max_charlie_slip_xz = 0.0f32;
    let mut max_charlie_alpha_spread = 0.0f32;
    let mut saw_active_bracket = false;
    for step_idx in 0..36usize {
        let alice_actions = if deck_owner == Some("alice") {
            Actions::from([("deck_move".into(), 1.0)])
        } else {
            Actions::new()
        };
        let ap = alice.predict(&mut alice_sim, alice_actions).unwrap();
        history.observe(alice_sim.engine());
        let cp = charlie.predict(&mut charlie_sim, Actions::new()).unwrap();
        server.submit(alice_ticket, ap).unwrap();
        server.submit(charlie_ticket, cp).unwrap();
        if let (Some(h), Some(hsim)) = (&mut helm, &mut helm_sim) {
            let hp = h
                .predict(hsim, Actions::from([("deck_move".into(), 1.0)]))
                .unwrap();
            server.submit(helm_ticket, hp).unwrap();
        }
        server.tick().unwrap();

        if step_idx % 2 == 1 {
            let af = server
                .poll("alice", alice_ticket, alice.generation())
                .unwrap();
            let epoch = af.presentation_epoch;
            let rep = alice
                .receive_with_authoritative(&mut alice_sim, af, |auth| {
                    history.network_observe(auth, epoch);
                })
                .unwrap();
            if !rep.ignored {
                history.network_reconciled(alice_sim.engine());
            }
        }
        // Keep network cursor ~3 ticks behind authoritative head with sub-tick fraction.
        history.network_elapsed(0.008).unwrap();
        if history.status().previous_tick.is_some() {
            saw_active_bracket = true;
        }

        let cf = server
            .poll("charlie", charlie_ticket, charlie.generation())
            .unwrap();
        charlie.receive(&mut charlie_sim, cf).unwrap();
        if let (Some(h), Some(hsim)) = (&mut helm, &mut helm_sim) {
            let hf = server.poll("helm", helm_ticket, h.generation()).unwrap();
            h.receive(hsim, hf).unwrap();
        }

        let before = alice_sim.engine().checkpoint().unwrap();
        let mut tick_alice_ref: Option<Vec3> = None;
        let mut tick_charlie_ref: Option<Vec3> = None;
        for alpha in [0.0f32, 0.25, 0.5, 0.75, 1.0] {
            let sample = history.sample(alice_sim.engine(), alpha, true).unwrap();
            let matrices = history.world_matrices(alice_sim.engine(), alpha).unwrap();
            assert_eq!(sample.matrices.as_ref().unwrap(), &matrices);

            let deck = find_entity(&sample.entities, DECK_ID);
            let alice_ent = find_entity(&sample.entities, ALICE_ID);
            let charlie_ent = find_entity(&sample.entities, CHARLIE_ID);

            let alice_foot = platform_local_foot(deck, alice_ent);
            let charlie_foot = platform_local_foot(deck, charlie_ent);

            let alice_delta = alice_foot - baseline_alice_foot;
            let charlie_delta = charlie_foot - baseline_charlie_foot;
            max_alice_slip_xz =
                max_alice_slip_xz.max(Vec2::new(alice_delta.x, alice_delta.z).length());
            max_charlie_slip_xz =
                max_charlie_slip_xz.max(Vec2::new(charlie_delta.x, charlie_delta.z).length());

            if let Some(a0) = tick_alice_ref {
                max_alice_alpha_spread = max_alice_alpha_spread.max((alice_foot - a0).length());
            } else {
                tick_alice_ref = Some(alice_foot);
            }
            if let Some(c0) = tick_charlie_ref {
                max_charlie_alpha_spread =
                    max_charlie_alpha_spread.max((charlie_foot - c0).length());
            } else {
                tick_charlie_ref = Some(charlie_foot);
            }
        }
        assert_eq!(
            alice_sim.engine().checkpoint().unwrap(),
            before,
            "Presentation sampling must never mutate deterministic simulation state"
        );
    }

    let final_sample = history.sample(alice_sim.engine(), 1.0, false).unwrap();
    let final_deck = find_entity(&final_sample.entities, DECK_ID);
    let moved_dist = (Vec3::from_array(final_deck.translation) - start_deck_pos).length();
    let turned_angle =
        start_deck_rot.angle_between(Quat::from_array(final_deck.rotation).normalize());
    assert!(
        saw_active_bracket,
        "test must exercise fractional local interpolation brackets"
    );
    assert!(
        moved_dist > 1.5 && turned_angle > 0.25,
        "deck_owner={deck_owner:?}: deck must move and rotate meaningfully (dist={moved_dist}, angle={turned_angle})"
    );
    assert!(
        max_alice_slip_xz < 1e-4 && max_alice_alpha_spread < 1e-4,
        "deck_owner={deck_owner:?}: local rider slipped (xz={max_alice_slip_xz}, alpha_spread={max_alice_alpha_spread})"
    );
    assert!(
        max_charlie_slip_xz < 1e-4 && max_charlie_alpha_spread < 1e-4,
        "deck_owner={deck_owner:?}: remote rider slipped (xz={max_charlie_slip_xz}, alpha_spread={max_charlie_alpha_spread})"
    );
}

#[test]
fn standing_local_and_remote_players_on_remotely_steered_platform_have_zero_slip() {
    verify_sync_for_deck_owner(Some("helm"));
}

#[test]
fn remote_rider_on_locally_owned_and_unowned_rotating_platforms_has_zero_slip() {
    verify_sync_for_deck_owner(Some("alice"));
    verify_sync_for_deck_owner(None);
}

#[test]
fn mount_and_dismount_moving_rotating_platform_is_smooth_and_nan_free() {
    // Player starts standing on static ground right next to a rotating/translating deck,
    // walks onto the deck (mount), stands on it (zero slip), then walks back onto static
    // ground (dismount).
    let scene: engine_model::Scene = serde_json::from_value(json!({
        "schema_version": 1,
        "id": "30000000-0000-4000-8000-000000000099",
        "label": "Mount Dismount Platform Fixture",
        "entities": {
            GROUND_ID: {
                "label": "StaticGround",
                "components": {
                    "engine.transform3d@1": Transform {
                        translation: [0.0, -0.5, 0.0],
                        scale: [40.0, 1.0, 40.0],
                        ..Default::default()
                    },
                    RIGID_BODY: RigidBody {
                        kind: "fixed".into(),
                        ..Default::default()
                    },
                    COLLIDER: { "shape": "box", "sensor": false }
                }
            },
            DECK_ID: {
                "label": "MovingDeck",
                "components": {
                    "engine.transform3d@1": Transform {
                        translation: [0.0, -0.45, 0.0],
                        scale: [6.0, 1.0, 6.0],
                        ..Default::default()
                    },
                    RIGID_BODY: RigidBody {
                        kind: "kinematic".into(),
                        ..Default::default()
                    },
                    COLLIDER: { "shape": "box", "sensor": false },
                    CHARACTER_PLATFORM: { "rotating": true, "tilting": true }
                }
            },
            ALICE_ID: {
                "label": "Rider",
                "components": {
                    "engine.transform3d@1": Transform {
                        translation: [-4.0, 0.92, 0.0],
                        scale: [0.8, 1.8, 0.8],
                        ..Default::default()
                    },
                    RIGID_BODY: RigidBody {
                        kind: "kinematic".into(),
                        ..Default::default()
                    },
                    COLLIDER: { "shape": "capsule", "sensor": false },
                    CHARACTER_CONTROLLER: CharacterController::default(),
                    CHARACTER_MOTOR: CharacterMotor::default(),
                    CHARACTER_RIDE: CharacterRide::default()
                }
            }
        }
    }))
    .unwrap();

    let mut b = EngineBuilder::new();
    b.add_plugin(PhysicsPlugin).unwrap();
    b.add_system(
        SystemDescriptor::new("fixture.mount_dismount_driver")
            .before("physics.step")
            .reads("engine.transform3d@1")
            .writes(CHARACTER_MOTOR)
            .writes("engine.physics.kinematic_commands@1"),
        |w, c| {
            let done: Vec<_> = w
                .resource::<KinematicCommands<3>>()
                .unwrap()
                .records
                .iter()
                .filter(|r| r.outcome.is_some() && r.target.entity_id == DECK_ID)
                .map(|r| r.id)
                .collect();
            for record in done {
                acknowledge_kinematic_command::<3>(w, record)?;
            }
            let tick = w.tick();
            // Walk onto deck (ticks 5..45), stand on rotating/moving deck (ticks 45..70),
            // then walk back off onto static ground (ticks 70..135).
            let vx = if (5..45).contains(&tick) {
                4.0
            } else if (70..135).contains(&tick) {
                -5.0
            } else {
                0.0
            };
            w.get_mut::<CharacterMotor>(ALICE_ID)
                .unwrap()
                .desired_velocity = [vx, 0.0];

            if (45..70).contains(&tick) {
                let target = w.entity_lifetime(DECK_ID).unwrap();
                queue_platform_move(
                    w,
                    &target,
                    RotationMove {
                        displacement: [1.5 * c.dt, 0.0, 0.75 * c.dt],
                        pivot: [0.0; 3],
                        axis: [0.0, 1.0, 0.0],
                        angle: 0.6 * c.dt,
                        max_pair_tests: 65536,
                        max_samples: 65536,
                    },
                )?;
            }
            Ok(())
        },
    )
    .unwrap();

    let mut engine = b.build(scene, 7).unwrap();
    let mut history = PresentationHistory::default();
    history.set_enabled(true, &engine);

    let mut saw_unmounted_before = false;
    let mut saw_mounted = false;
    let mut saw_dismounted_after = false;
    let mut standing_baseline: Option<Vec3> = None;
    let mut max_standing_slip = 0.0f32;
    let mut prev_pos: Option<Vec3> = None;

    for tick in 0..140u64 {
        engine.step(InputState::default()).unwrap();
        history.observe(&engine);

        let attached_to_deck = engine
            .world()
            .get::<CharacterRide>(ALICE_ID)
            .and_then(|r| r.attachment.as_ref())
            .is_some_and(|a| a.platform.entity_id == DECK_ID);

        if tick < 10 && !attached_to_deck {
            saw_unmounted_before = true;
        }
        if attached_to_deck {
            saw_mounted = true;
        }
        if saw_mounted && !attached_to_deck {
            saw_dismounted_after = true;
        }

        for alpha in [0.0f32, 0.25, 0.5, 0.75, 1.0] {
            let sample = history.sample(&engine, alpha, false).unwrap();
            let deck = find_entity(&sample.entities, DECK_ID);
            let rider = find_entity(&sample.entities, ALICE_ID);
            assert!(
                rider.translation.iter().all(|v| v.is_finite())
                    && rider.rotation.iter().all(|v| v.is_finite())
                    && rider.scale.iter().all(|v| v.is_finite()),
                "tick={tick} alpha={alpha}: rider pose must be finite"
            );

            let pos = Vec3::from_array(rider.translation);
            if alpha == 1.0 {
                if let Some(prev) = prev_pos {
                    let step_jump = (pos - prev).length();
                    assert!(
                        step_jump < 0.25,
                        "tick={tick}: unexpected position pop of {step_jump} m across mount/dismount"
                    );
                }
                prev_pos = Some(pos);
            }

            if (48..70).contains(&tick) && attached_to_deck {
                let foot = platform_local_foot(deck, rider);
                if let Some(base) = standing_baseline {
                    max_standing_slip = max_standing_slip.max((foot - base).length());
                } else if alpha == 0.0 {
                    standing_baseline = Some(foot);
                }
            }
        }
    }

    assert!(saw_unmounted_before, "rider must start off the deck");
    assert!(saw_mounted, "rider must mount the moving deck");
    assert!(
        saw_dismounted_after,
        "rider must dismount onto static ground"
    );
    assert!(
        standing_baseline.is_some() && max_standing_slip < 1e-4,
        "standing rider slipped by {max_standing_slip} m while deck rotated and translated"
    );
}
