//! Persistent actors retain simulation clocks and sampled pose data across world
//! travel; composed worlds use one continuous clock rather than rebasing fields.
#[allow(dead_code)]
#[path = "../../engine_features/examples/support/ik_demo.rs"]
mod ik;
#[allow(dead_code)]
#[path = "../examples/support/layers.rs"]
mod layers;
use engine_core::{EngineBuilder, InputState, SystemDescriptor, Transform};
use engine_features::*;
use engine_runtime::session::WorldSession;
use serde_json::json;
const FACE: &str = "7d000000-0000-4000-8000-000000000041";
const LIMIT: &str = "7d000000-0000-4000-8000-000000000042";
const TIMELINE: &str = "7d000000-0000-4000-8000-000000000043";
fn builder() -> EngineBuilder {
    let mut b = layers::builder().unwrap();
    b.register_action("pause_actor", "Pause persistent sample", 0., 1.)
        .unwrap();
    b.add_system(
        SystemDescriptor::new("persistent.sample")
            .after("features.rig")
            .after("features.animation_blend")
            .after("features.animation"),
        |world, c| {
            if c.input.action("pause_actor") > 0. {
                if world.get::<AnimationBlendGraph>(ik::RIG_ID).is_some() {
                    pause_blend_graph(world, ik::RIG_ID)?;
                } else {
                    pause_rig(world, ik::RIG_ID)?;
                }
                pause_morph_animation(world, FACE)?;
                pause_animation(world, TIMELINE)?;
                world.get_mut::<Transform>(TIMELINE).unwrap().translation = [7., 8., 9.];
            }
            Ok(())
        },
    )
    .unwrap();
    b
}
#[test]
fn composed_world_travel_preserves_paused_rig_modifiers_morph_and_pending_timeline_pose() {
    for graph in [false, true] {
        let mut source = layers::bundle();
        let mut actor = ik::scene(graph).entities;
        actor.get_mut(ik::IK).unwrap().components.insert(
            FOOT_PLANT.into(),
            json!({"contact":[3,2,0],"generation":0,"blend_ticks":4}),
        );
        actor.insert(LIMIT.into(),layers::entity("Foot orientation",json!({JOINT_CONSTRAINT:{"rig":ik::RIG_ID,"joint":ik::TIP,"order":0,"kind":{"kind":"copy_rotation","target":ik::TARGET}}})));
        actor.insert(FACE.into(),layers::entity("Morph face",json!({"engine.transform3d@1":Transform::default(),"engine.mesh@1":{"asset":"a".repeat(64),"node_index":0},"engine.morph_weights@1":{"weights":[0]},MORPH_ANIMATION:{"rest_weights":[0],"autoplay":"face","clips":{"face":{"duration_ticks":30,"looped":true,"keys":[{"tick":0,"value":[0]},{"tick":30,"value":[1]}]}}}})));
        actor.insert(TIMELINE.into(),layers::entity("Timeline",json!({"engine.transform3d@1":Transform::default(),ANIMATION:{"duration_ticks":30,"looped":true,"tracks":[{"property":"translation","keys":[{"tick":0,"value":[0,0,0]},{"tick":30,"value":[1,0,0]}]}]}})));
        for entity in actor.values_mut() {
            if entity.parent.is_none() {
                entity
                    .components
                    .insert(PERSISTENT_ENTITY.into(), json!({}));
            }
        }
        let actor_ids: Vec<_> = actor.keys().cloned().collect();
        source
            .scenes
            .get_mut(layers::BASE)
            .unwrap()
            .entities
            .extend(actor);
        let mut session = WorldSession::from_builder(source.clone(), 29, builder()).unwrap();
        for _ in 0..22 {
            session.step(InputState::default()).unwrap();
        }
        session
            .step(InputState {
                actions: [("pause_actor".into(), 1.)].into(),
                messages: Vec::new(),
            })
            .unwrap();
        let before = session.active().engine().checkpoint().unwrap();
        assert!(before.tick > 0);
        assert_eq!(
            session
                .active()
                .engine()
                .world()
                .get::<Transform>(TIMELINE)
                .unwrap()
                .translation,
            [7., 8., 9.]
        );
        session
            .prepare_transition(layers::OUT, session.status().epoch)
            .unwrap();
        session.activate_pending().unwrap();
        let after = session.active().engine().checkpoint().unwrap();
        assert_eq!(after.tick, before.tick);
        for id in actor_ids {
            assert_eq!(
                after.scene.entities[&id], before.scene.entities[&id],
                "Retained actor {id} changed at admission"
            );
        }
        let save = session.save_game("persistent-animation").unwrap();
        let mut restored = WorldSession::from_builder_save(source, save, builder()).unwrap();
        for _ in 0..8 {
            session.step(InputState::default()).unwrap();
            restored.step(InputState::default()).unwrap();
            assert_eq!(session.snapshot().unwrap(), restored.snapshot().unwrap());
        }
    }
}
