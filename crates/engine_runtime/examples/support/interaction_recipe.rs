//! Extends the existing character-and-wall fixture; fixture-only door policy.
#![allow(dead_code)]
#[path = "controllable_character.rs"]
pub mod character;
use engine_core::{Component, Engine, EngineBuilder, InputState, Transform};
use engine_features::*;
use engine_runtime::recipes::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
pub const A: &str = "ca200000-0000-4000-8000-000000000010";
pub const B: &str = "ca200000-0000-4000-8000-000000000011";
pub const DOOR: &str = "ca200000-0000-4000-8000-000000000012";
pub const HUD: &str = "ca200000-0000-4000-8000-000000000013";
pub const DOOR_COMPONENT: &str = "fixture.door@1";
#[derive(Component, Clone, Debug, Serialize, Deserialize)]
pub struct Door {
    pub open: bool,
    pub completions: u32,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Open {
    amount: i64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}
pub fn builder() -> Result<EngineBuilder, String> {
    builder_with_registry(|_, _| Ok(()))
}
pub fn builder_with_registry(
    configure: impl FnOnce(&mut EngineBuilder, &mut BehaviorRegistry) -> Result<(), String>,
) -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    b.enable_player_controls("pause")?;
    b.register_component::<Door>(
        DOOR_COMPONENT,
        json!({"description":"Fixture-only door receipt"}),
        |d| {
            if d.completions <= 2 && d.open == (d.completions > 0) {
                Ok(())
            } else {
                Err("Invalid fixture door receipt".into())
            }
        },
    )?;
    let mut r = BehaviorRegistry::builtin();
    r.register_command(
        BehaviorCapabilityDescriptor {
            name: "fixture.open".into(),
            version: 1,
            description: "Open fixture door once per target".into(),
            arguments: BTreeMap::from([("amount".into(), BehaviorValueType::Integer)]),
            required_component: Some(DOOR_COMPONENT.into()),
            reads: vec![],
            writes: vec![DOOR_COMPONENT.into()],
        },
        |p: &Open| {
            if p.amount == 1 {
                Ok(())
            } else {
                Err("Door increment must be one".into())
            }
        },
        |_, _, _: &Open| Ok(()),
        |w, id, _: &Open, _| {
            let d = w.get_mut::<Door>(id).ok_or("Door missing")?;
            d.open = true;
            d.completions += 1;
            Ok(())
        },
    )?;
    r.register_command(
        BehaviorCapabilityDescriptor {
            name: "fixture.fail".into(),
            version: 1,
            description: "Fixture callback failure after a partial write".into(),
            arguments: BTreeMap::new(),
            required_component: Some(DOOR_COMPONENT.into()),
            reads: vec![],
            writes: vec![DOOR_COMPONENT.into()],
        },
        |_: &Empty| Ok(()),
        |_, _, _: &Empty| Ok(()),
        |w, id, _: &Empty, _| {
            let d = w.get_mut::<Door>(id).ok_or("Door missing")?;
            d.open = true;
            d.completions += 1;
            Err("fixture completion failure".into())
        },
    )?;
    r.register_command(
        BehaviorCapabilityDescriptor {
            name: "fixture.move".into(),
            version: 1,
            description: "Declared transform writer for ownership rejection".into(),
            arguments: BTreeMap::new(),
            required_component: Some("engine.transform3d@1".into()),
            reads: vec![],
            writes: vec!["engine.transform3d@1".into()],
        },
        |_: &Empty| Ok(()),
        |_, _, _: &Empty| Ok(()),
        |_, _, _: &Empty, _| Ok(()),
    )?;
    r.register_condition(
        BehaviorCapabilityDescriptor {
            name: "fixture.opened".into(),
            version: 1,
            description: "Fixture door must be open".into(),
            arguments: BTreeMap::new(),
            required_component: Some(DOOR_COMPONENT.into()),
            reads: vec![DOOR_COMPONENT.into()],
            writes: vec![],
        },
        |_: &Empty| Ok(()),
        |_, _, _: &Empty| Ok(()),
        |w, id, _: &Empty, _| Ok(w.get::<Door>(id).ok_or("Door missing")?.open),
    )?;
    configure(&mut b, &mut r)?;
    r.install(&mut b)?;
    b.add_plugin(engine_physics2d::Physics2dPlugin)?;
    b.add_plugin(FeaturesPlugin)?;
    b.add_plugin(ControllableCharacterPlugin)?;
    b.add_plugin(InteractionRecipePlugin)?;
    Ok(b)
}
pub fn target(second: bool) -> InteractionTarget2d {
    let binding = vec![BehaviorBinding {
        name: "door".into(),
        entity_id: DOOR.into(),
    }];
    InteractionTarget2d {
        radius: 0.6,
        prompt: if second {
            "Hold E: switch B"
        } else {
            "Hold E: switch A"
        }
        .into(),
        unavailable_prompt: "Open switch A first".into(),
        hold: HoldInteractionConfig::nearby(6),
        completion: BoundBehaviorCall {
            bindings: binding.clone(),
            call: BehaviorCall {
                capability: "fixture.open".into(),
                target: Some("door".into()),
                arguments: BTreeMap::from([(
                    "amount".into(),
                    BehaviorArgument::Literal {
                        value: BehaviorValue::Integer(1),
                    },
                )]),
            },
        },
        eligibility: second.then_some(BoundBehaviorCall {
            bindings: binding,
            call: BehaviorCall {
                capability: "fixture.opened".into(),
                target: Some("door".into()),
                arguments: BTreeMap::new(),
            },
        }),
    }
}
pub fn scene() -> engine_model::Scene {
    let mut s = character::scene();
    let actor = s.entities.get_mut(character::ACTOR).unwrap();
    actor.components.insert(
        INTERACTOR.into(),
        json!(Interactor2d {
            hud: HUD.into(),
            targets: vec![B.into(), A.into()]
        }),
    );
    let mut input: InputMap =
        serde_json::from_value(actor.components["engine.input_map@1"].clone()).unwrap();
    input.bindings.push(InputBinding::Keyboard {
        code: "KeyE".into(),
        action: INTERACT.into(),
        value: 1.,
    });
    actor
        .components
        .insert("engine.input_map@1".into(), json!(input));
    for (id, x, second) in [(A, 0., false), (B, 1., true)] {
        s.entities.insert(
            id.into(),
            engine_model::EntityDef {
                label: if second { "Switch B" } else { "Switch A" }.into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [x, 0., 0.],
                            ..Default::default()
                        }),
                    ),
                    (INTERACTION_TARGET.into(), json!(target(second))),
                ]),
            },
        );
    }
    s.entities.insert(
        DOOR.into(),
        engine_model::EntityDef {
            label: "Fixture door".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    "engine.transform3d@1".into(),
                    json!(Transform {
                        translation: [1.6, 1., 0.],
                        ..Default::default()
                    }),
                ),
                (
                    DOOR_COMPONENT.into(),
                    json!(Door {
                        open: false,
                        completions: 0
                    }),
                ),
            ]),
        },
    );
    s.entities.insert(
        HUD.into(),
        engine_model::EntityDef {
            label: "Interaction prompt".into(),
            parent: None,
            components: BTreeMap::from([(
                UI.into(),
                json!(UiElement {
                    rect: [12., 52., 420., 36.],
                    fit_viewport: true,
                    binding: Some(UiBinding {
                        resource: INTERACTION_STATE.into(),
                        pointer: "/prompt".into(),
                        format: "{value}".into()
                    }),
                    ..Default::default()
                }),
            )]),
        },
    );
    s
}
pub fn input(e: &Engine, sample: InputSample) -> Result<InputState, String> {
    map_input(
        e.world()
            .get::<InputMap>(character::ACTOR)
            .ok_or("Input missing")?,
        &sample,
    )
}
pub fn step(e: &mut Engine, keys: &[&str], ticks: usize) -> Result<(), String> {
    for _ in 0..ticks {
        let i = input(
            e,
            InputSample {
                keys: keys.iter().map(|s| (*s).into()).collect(),
                ..Default::default()
            },
        )?;
        e.step(i)?;
    }
    Ok(())
}
pub fn view(e: &Engine) -> Value {
    json!({"tick":e.tick(),"actor":e.world().get::<Transform>(character::ACTOR),"camera":e.world().get::<Transform>(character::CAMERA),"sprite":e.world().get::<SpriteAnimationState>(character::VISUAL),"character":e.world().resource::<CharacterState>(),"interaction":e.world().resource::<InteractionState>(),"a":e.world().get::<InteractionProgress>(A),"b":e.world().get::<InteractionProgress>(B),"door":e.world().get::<Door>(DOOR),"hud":e.world().get::<UiState>(HUD)})
}
fn require(ok: bool, message: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(message.into()) }
}
pub fn run() -> Result<Value, String> {
    let source = scene();
    let mut e = builder()?.build(source.clone(), 71)?;
    step(&mut e, &[], 1)?;
    require(view(&e)["interaction"]["selected"] == A, "Select A")?;
    step(&mut e, &["KeyE"], 3)?;
    require(
        view(&e)["interaction"]["progress_percent"] == 50,
        "Halfway progress",
    )?;
    step(&mut e, &[], 1)?;
    require(
        view(&e)["interaction"]["progress_percent"] == 50,
        "Release should retain progress",
    )?;
    step(&mut e, &["KeyD"], 20)?;
    require(
        view(&e)["interaction"]["status"] == "unavailable"
            && view(&e)["a"]["hold"]["progress_ticks"] == 0,
        "Range loss resets progress and locked B shows unavailable",
    )?;
    step(&mut e, &["KeyR", "KeyE"], 1)?;
    require(
        view(&e)["a"]["hold"]["progress_ticks"] == 0,
        "Respawn must interrupt interaction",
    )?;
    step(&mut e, &[], 1)?;
    step(&mut e, &["KeyE"], 3)?;
    step(&mut e, &["Escape"], 1)?;
    let frozen = e.tick();
    step(&mut e, &["KeyE"], 5)?;
    require(e.tick() == frozen, "Pause advanced interaction")?;
    let saved = e.checkpoint()?;
    let mut resumed = builder()?.restore_checkpoint(
        source.clone(),
        serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap(),
    )?;
    let mut checkpoints = vec![];
    for (keys, ticks) in [
        (&["Escape"][..], 1),
        (&["KeyE"][..], 3),
        (&["KeyE", "KeyD"][..], 15),
        (&["KeyE"][..], 4),
        (&[][..], 1),
        (&["KeyE"][..], 6),
        (&["KeyE"][..], 8),
    ] {
        step(&mut e, keys, ticks)?;
        step(&mut resumed, keys, ticks)?;
        require(
            e.checkpoint()? == resumed.checkpoint()?,
            "Saved continuation mismatch",
        )?;
        checkpoints.push(e.checkpoint()?);
    }
    require(
        view(&e)["door"]["completions"] == 2,
        "Completion must execute once for each target",
    )?;
    let held = e.checkpoint()?;
    let mut restored = builder()?.restore_checkpoint(source, held.clone())?;
    step(&mut restored, &["KeyE"], 8)?;
    require(
        view(&restored)["door"]["completions"] == 2,
        "Completed save replayed effect",
    )?;
    Ok(
        json!({"passed":true,"saved":saved,"checkpoints":checkpoints,"held":held,"final":restored.checkpoint()?,"view":view(&restored)}),
    )
}
pub fn replay(tape: &[Value]) -> Result<Value, String> {
    if tape.len() > 4096 {
        return Err("Fixture tape too long".into());
    }
    let mut e = builder()?.build(scene(), 71)?;
    let mut saved = None;
    for event in tape {
        if let Some(sample) = event.get("sample") {
            let i = input(
                &e,
                serde_json::from_value(sample.clone()).map_err(|e| e.to_string())?,
            )?;
            e.step(i)?;
        } else if event.get("save") == Some(&json!(true)) {
            saved = Some(e.checkpoint()?);
        } else if event.get("load") == Some(&json!(true)) {
            e = builder()?
                .restore_checkpoint(scene(), saved.clone().ok_or("No saved fixture checkpoint")?)?;
        } else {
            return Err("Unknown fixture event".into());
        }
    }
    Ok(json!({"checkpoint":e.checkpoint()?,"view":view(&e)}))
}
