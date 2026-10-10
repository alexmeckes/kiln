//! Authored sequence/trail links are live; completed cue receipts are history.
#[allow(dead_code)]
#[path = "../examples/support/layers.rs"]
mod layers;

use engine_core::{InputState, Transform};
use engine_features::{
    PERSISTENT_ENTITY, SEQUENCE, Sequence, SequenceCueFrame, SequenceCueKind, SequenceState,
    TRAIL_EMITTER, TrailEmitter, TrailState, last_sequence_cues, layer_entity_id,
};
use engine_model::EntityDef;
use engine_runtime::session::{WorldBundle, WorldSession};
use serde_json::json;
use std::collections::BTreeMap;

const ANCHOR: &str = "99300000-0000-4000-8000-000000000001";
const OWNER: &str = "99300000-0000-4000-8000-000000000002";
const EMITTER: &str = "99300000-0000-4000-8000-000000000003";
const TIP: &str = "99300000-0000-4000-8000-000000000004";

fn actors(persistent: bool) -> BTreeMap<String, EntityDef> {
    let mut actors = BTreeMap::from([
        (
            ANCHOR.into(),
            layers::entity(
                "Sequence/trail group",
                json!({"engine.transform3d@1":Transform{translation:[4.,2.,0.],..Default::default()}}),
            ),
        ),
        (
            OWNER.into(),
            layers::entity(
                "Cue owner",
                json!({SEQUENCE:{"duration_ticks":4,"looped":true,
            "tracks":[{"target":{"entity_id":TIP,"property":"transform.translation"},
                "keys":[{"tick":0,"value":{"type":"vec3","value":[0,0,0]}},{"tick":4,"value":{"type":"vec3","value":[1,0,0]}}]}],
            "cues":[{"tick":0,"action":{"kind":"trail","entity_id":EMITTER,"control":"play"}},
                {"tick":2,"action":{"kind":"trail","entity_id":EMITTER,"control":"pause"}},
                {"tick":3,"action":{"kind":"trail","entity_id":EMITTER,"control":"play"}},
                {"tick":4,"action":{"kind":"trail","entity_id":EMITTER,"control":"break"}}]}}),
            ),
        ),
        (
            EMITTER.into(),
            layers::entity(
                "Trail recipient",
                json!({"engine.transform3d@1":Transform::default(),TRAIL_EMITTER:{"sample_target":TIP,"lifetime_ticks":20}}),
            ),
        ),
        (
            TIP.into(),
            layers::entity(
                "Sample target",
                json!({"engine.transform3d@1":Transform::default()}),
            ),
        ),
    ]);
    for id in [OWNER, EMITTER, TIP] {
        actors.get_mut(id).unwrap().parent = Some(ANCHOR.into());
    }
    if persistent {
        actors
            .get_mut(ANCHOR)
            .unwrap()
            .components
            .insert(PERSISTENT_ENTITY.into(), json!({}));
    }
    actors
}
fn bundle(scene: &str, persistent: bool) -> WorldBundle {
    let mut source = layers::bundle();
    source
        .scenes
        .get_mut(scene)
        .unwrap()
        .entities
        .extend(actors(persistent));
    source
}
fn step(session: &mut WorldSession, count: usize) {
    for _ in 0..count {
        session.step(InputState::default()).unwrap();
    }
}

#[test]
fn layer_remaps_both_live_links_and_unload_retains_only_historical_receipts() {
    let source = bundle(layers::LAYER, false);
    let mut session =
        WorldSession::from_builder(source.clone(), 13, layers::builder().unwrap()).unwrap();
    session
        .prepare_layers(layers::request(true), session.status().epoch)
        .unwrap();
    session.activate_pending().unwrap();
    let owner = layer_entity_id(layers::LAYER, OWNER);
    let emitter = layer_entity_id(layers::LAYER, EMITTER);
    let target = layer_entity_id(layers::LAYER, TIP);
    let world = session.active().engine().world();
    let SequenceCueKind::Trail { entity_id, .. } =
        &world.get::<Sequence>(&owner).unwrap().cues[0].action
    else {
        panic!("Expected typed trail cue");
    };
    assert_eq!(entity_id, &emitter);
    assert_eq!(
        world
            .get::<TrailEmitter>(&emitter)
            .unwrap()
            .sample_target
            .as_deref(),
        Some(target.as_str())
    );
    step(&mut session, 1);
    assert_eq!(
        session
            .active()
            .engine()
            .world()
            .get::<TrailState>(&emitter)
            .unwrap()
            .points[0]
            .position,
        [4.25, 2., 0.]
    );
    let receipts = last_sequence_cues(session.active().engine().world())
        .unwrap()
        .clone();
    assert_eq!(receipts.deliveries[0].owner, owner);
    session
        .prepare_layers(layers::request(false), session.status().epoch)
        .unwrap();
    session.activate_pending().unwrap();
    assert!(!session.active().engine().world().contains(&owner));
    assert!(!session.active().engine().world().contains(&emitter));
    assert!(!session.active().engine().world().contains(&target));
    assert_eq!(
        last_sequence_cues(session.active().engine().world()).unwrap(),
        &receipts
    );
    let save = session.save_game("historical-trail-cues").unwrap();
    let mut restored =
        WorldSession::from_builder_save(source, save, layers::builder().unwrap()).unwrap();
    for _ in 0..3 {
        step(&mut session, 1);
        step(&mut restored, 1);
        assert_eq!(session.snapshot().unwrap(), restored.snapshot().unwrap());
    }
}

#[test]
fn persistent_sequence_trail_and_target_travel_with_exact_pending_continuation() {
    let source = bundle(layers::BASE, true);
    let mut session =
        WorldSession::from_builder(source.clone(), 13, layers::builder().unwrap()).unwrap();
    step(&mut session, 2); // Trail paused; the next sequence tick resumes it.
    let trail = session
        .active()
        .engine()
        .world()
        .get::<TrailState>(EMITTER)
        .unwrap()
        .clone();
    let sequence = session
        .active()
        .engine()
        .world()
        .get::<SequenceState>(OWNER)
        .unwrap()
        .clone();
    let cues = last_sequence_cues(session.active().engine().world())
        .unwrap()
        .clone();
    assert!(!trail.playing && !trail.points.is_empty());
    session
        .prepare_transition(layers::OUT, session.status().epoch)
        .unwrap();
    assert_eq!(
        session
            .active()
            .engine()
            .world()
            .get::<SequenceState>(OWNER)
            .unwrap(),
        &sequence,
        "Read-only preparation cannot change the retained sequence clock"
    );
    assert_eq!(
        last_sequence_cues(session.active().engine().world()).unwrap(),
        &cues
    );
    session.activate_pending().unwrap();
    assert_eq!(
        session
            .active()
            .engine()
            .world()
            .get::<TrailState>(EMITTER)
            .unwrap(),
        &trail
    );
    assert_eq!(
        session
            .active()
            .engine()
            .world()
            .get::<SequenceState>(OWNER)
            .unwrap(),
        &sequence,
        "Zero-time travel must preserve the sequence clock, entry and cue counters"
    );
    // Persistent components carry their clocks. Base travel recreates scene-local
    // resources, so old cue receipts expire without replaying pending entry.
    assert_eq!(
        last_sequence_cues(session.active().engine().world()).unwrap(),
        &SequenceCueFrame::default()
    );
    for id in [ANCHOR, OWNER, EMITTER, TIP] {
        assert!(session.active().engine().world().contains(id));
    }
    let save = session.save_game("sequence-trail-travel").unwrap();
    let mut restored =
        WorldSession::from_builder_save(source, save, layers::builder().unwrap()).unwrap();
    for _ in 0..12 {
        step(&mut session, 1);
        step(&mut restored, 1);
        assert_eq!(
            session.active().engine().checkpoint().unwrap(),
            restored.active().engine().checkpoint().unwrap()
        );
    }
}

#[test]
fn dormant_persistent_cues_require_both_the_emitter_and_its_sample_target() {
    for outgoing in [EMITTER, TIP] {
        let mut source = bundle(layers::BASE, true);
        let actors = &mut source.scenes.get_mut(layers::BASE).unwrap().entities;
        actors.get_mut(outgoing).unwrap().parent = None;
        actors
            .get_mut(OWNER)
            .unwrap()
            .components
            .get_mut(SEQUENCE)
            .unwrap()["autoplay"] = json!(false);
        let error = WorldSession::from_builder(source, 13, layers::builder().unwrap())
            .err()
            .unwrap()
            .to_string();
        assert!(
            error.contains("Persistent group has outgoing references"),
            "{error}"
        );
    }
}
