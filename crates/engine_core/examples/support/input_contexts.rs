//! A device-free routing fixture, shared by tests and native/Wasm evidence.
#![allow(dead_code)]
use engine_core::{
    Engine, EngineBuilder, EngineWorld, InputState, SystemDescriptor, input_contexts::*,
};
use engine_model::Scene;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
pub const OWNER: &str = "ca000000-0000-4000-8000-000000000001";
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Observations {
    pub game_confirm: u32,
    pub menu_confirm: u32,
    pub move_samples: u32,
    pub menu: Option<ContextId>,
}
pub fn declarations() -> InputContextsPlugin {
    InputContextsPlugin {
        default_context: "game".into(),
        contexts: vec![
            InputContext {
                name: "game".into(),
                actions: ["move", "confirm", "menu"].map(str::to_owned).into(),
                modal: false,
                buffer_samples: 6,
            },
            InputContext {
                name: "menu".into(),
                actions: ["confirm", "menu"].map(str::to_owned).into(),
                modal: true,
                buffer_samples: 6,
            },
        ],
    }
}
pub fn scene() -> Scene {
    let mut scene = engine_legacy::sample_scene();
    scene.entities.clear();
    scene.entities.insert(
        OWNER.into(),
        serde_json::from_value(json!({"label":"Context owner","parent":null,"components":{}}))
            .unwrap(),
    );
    scene
}
pub fn builder() -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.enable_player_controls("pause").unwrap();
    for a in ["move", "confirm", "menu"] {
        b.register_action(a, "Fixture input", -1., 1.).unwrap();
    }
    b.add_plugin(engine_core::activation::ActivationPlugin)
        .unwrap();
    b.add_plugin(declarations()).unwrap();
    b.register_resource(
        "fixture.input_observations@1",
        Observations::default(),
        |_| Ok(()),
    )
    .unwrap();
    b.add_system(SystemDescriptor::new("a.game"), |w, c| {
        let confirm = w.action_state("game", "confirm").unwrap().just_pressed;
        let open = w.action_state("game", "menu").unwrap().just_pressed;
        assert_eq!(
            c.input.action("confirm"),
            w.action_state("game", "confirm").unwrap().value
        );
        let o = w.resource_mut::<Observations>().unwrap();
        o.game_confirm += u32::from(confirm);
        o.move_samples += u32::from(c.input.action("move") != 0.);
        if open {
            let owner = w.entity_lifetime(OWNER).ok_or("Missing owner")?;
            let id = w.push_input_context("menu", Some(&owner))?;
            w.resource_mut::<Observations>().unwrap().menu = Some(id);
        }
        Ok(())
    })
    .unwrap();
    b.add_system(
        SystemDescriptor::new("b.menu").in_input_context("menu"),
        |w, c| {
            let pressed = w.action_state("menu", "confirm").unwrap().just_pressed;
            assert_eq!(
                c.input.action("confirm"),
                w.action_state("menu", "confirm").unwrap().value
            );
            if pressed {
                let id = w.resource_mut::<Observations>().unwrap().menu.take();
                w.resource_mut::<Observations>().unwrap().menu_confirm += 1;
                if let Some(id) = id {
                    w.remove_input_context(id);
                }
            }
            Ok(())
        },
    )
    .unwrap();
    b
}
pub fn engine() -> Engine {
    builder().build(scene(), 23).unwrap()
}
pub fn frame(values: &[(&str, f32)]) -> InputState {
    InputState {
        actions: values.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
        messages: vec![],
    }
}
pub fn edit(e: &mut Engine, f: impl FnOnce(&mut EngineWorld) -> Result<(), String>) {
    *e = e.edited_candidate(f).unwrap();
}
pub fn run() -> Value {
    let mut e = engine();
    let mut tape = vec![];
    let frames = vec![
        frame(&[("move", 1.)]),
        frame(&[("move", 1.), ("menu", 1.)]),
        frame(&[("move", 1.)]),
        frame(&[("confirm", 1.), ("move", 1.)]),
        frame(&[("confirm", 1.), ("move", 1.)]),
        frame(&[]),
        frame(&[("confirm", 1.)]),
        frame(&[]),
    ];
    for input in frames {
        e.step(input).unwrap();
        let cp = e.checkpoint().unwrap();
        let mut restored = builder()
            .restore_checkpoint(scene(), serde_json::from_value(json!(cp)).unwrap())
            .unwrap();
        let mut continuation = vec![];
        for next in [
            frame(&[]),
            frame(&[("confirm", 1.)]),
            frame(&[("confirm", 1.)]),
            frame(&[]),
        ] {
            e.step(next.clone()).unwrap();
            restored.step(next).unwrap();
            assert_eq!(e.checkpoint().unwrap(), restored.checkpoint().unwrap());
            continuation.push(e.checkpoint().unwrap());
        }
        e.restore(cp.clone()).unwrap();
        tape.push(
            json!({"checkpoint":cp,"snapshot":e.snapshot().unwrap(),"continuation":continuation}),
        );
    }
    let o = e.world().resource::<Observations>().unwrap();
    assert_eq!((o.game_confirm, o.menu_confirm, o.move_samples), (1, 1, 2));
    // Pending buffers survive exact restoration and are explicitly consumed once.
    edit(&mut e, |w| {
        assert!(w.take_buffered_press("game", "confirm")?.is_some());
        assert!(w.take_buffered_press("game", "confirm")?.is_none());
        Ok(())
    });
    json!({"passed":true,"tape":tape,"final":e.checkpoint().unwrap()})
}
