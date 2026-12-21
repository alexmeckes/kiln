//! Same character/two-switch fixture, with explicit objective and run policy.
#![allow(dead_code)]
#[path = "interaction_recipe.rs"]
pub mod interaction;
use engine_core::{Engine, EngineBuilder, Transform};
use engine_features::*;
use engine_runtime::recipes::*;
pub use interaction::{A, B, DOOR, Door, character, input, step};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
pub const HUD: &str = "ca200000-0000-4000-8000-000000000014";
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ResetReceipt {
    pub calls: u64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut b = interaction::builder_with_registry(|b, r| {
        b.register_resource("fixture.reset_receipt@1", ResetReceipt::default(), |r| {
            if r.calls <= engine_core::MAX_TICK {
                Ok(())
            } else {
                Err("Reset count bound".into())
            }
        })?;
        r.register_command(
            BehaviorCapabilityDescriptor {
                name: "fixture.reset_run".into(),
                version: 1,
                description: "Clear fixture door, record actual reset callback".into(),
                arguments: BTreeMap::new(),
                required_component: Some(interaction::DOOR_COMPONENT.into()),
                reads: vec![],
                writes: vec![
                    interaction::DOOR_COMPONENT.into(),
                    "fixture.reset_receipt@1".into(),
                ],
            },
            |_: &Empty| Ok(()),
            |_, _, _: &Empty| Ok(()),
            |w, id, _: &Empty, _| {
                *w.get_mut::<Door>(id).ok_or("Door missing")? = Door {
                    open: false,
                    completions: 0,
                };
                w.resource_mut::<ResetReceipt>().unwrap().calls += 1;
                Ok(())
            },
        )?;
        r.register_condition(
            BehaviorCapabilityDescriptor {
                name: "fixture.out_of_bounds".into(),
                version: 1,
                description: "Fixture failure policy: actor left of -0.5".into(),
                arguments: BTreeMap::new(),
                required_component: Some("engine.transform3d@1".into()),
                reads: vec!["engine.transform3d@1".into()],
                writes: vec![],
            },
            |_: &Empty| Ok(()),
            |_, _, _: &Empty| Ok(()),
            |w, id, _: &Empty, _| {
                Ok(w.get::<Transform>(id).ok_or("Pose missing")?.translation[0] < -0.5)
            },
        )?;
        Ok(())
    })?;
    b.add_plugin(ObjectiveGameFlowPlugin)?;
    // Game policy, not generic recipe inference: each fixture effect must have
    // its matching completion and reset receipt in every restored checkpoint.
    b.add_restore_validator(validate_effects);
    b.add_system(
        engine_core::SystemDescriptor::new("fixture.validate_effects").after(FLOW_UPDATE),
        |w, _| validate_effects(w),
    )?;
    Ok(b)
}
fn validate_effects(w: &engine_core::EngineWorld) -> Result<(), String> {
    let count = [A, B]
        .iter()
        .filter(|id| {
            w.get::<InteractionProgress>(id)
                .is_some_and(|p| p.hold.is_complete())
        })
        .count() as u32;
    if w.get::<Door>(DOOR).ok_or("Door missing")?.completions != count
        || w.resource::<ResetReceipt>().unwrap().calls
            != w.resource::<GameFlowState>().unwrap().restarts
    {
        return Err("Fixture effects disagree with completion/reset receipts".into());
    }
    Ok(())
}
pub fn config() -> ObjectiveGameFlow2d {
    ObjectiveGameFlow2d {
        hud: HUD.into(),
        objectives: BTreeMap::from([(
            "switches".into(),
            InteractionObjective {
                label: "Activate switches".into(),
                targets: vec![A.into(), B.into()],
                required_count: 2,
                prerequisites: vec![],
            },
        )]),
        win_objectives: vec!["switches".into()],
        won_text: "Run complete — N to restart".into(),
        failed_text: "Run failed — N to restart".into(),
        reset: BoundBehaviorCall {
            bindings: vec![BehaviorBinding {
                name: "door".into(),
                entity_id: DOOR.into(),
            }],
            call: BehaviorCall {
                capability: "fixture.reset_run".into(),
                target: Some("door".into()),
                arguments: BTreeMap::new(),
            },
        },
        failure: Some(BoundBehaviorCall {
            bindings: vec![],
            call: BehaviorCall {
                capability: "fixture.out_of_bounds".into(),
                target: None,
                arguments: BTreeMap::new(),
            },
        }),
    }
}
pub fn scene() -> engine_model::Scene {
    let mut s = interaction::scene();
    let actor = s.entities.get_mut(character::ACTOR).unwrap();
    actor.components.insert(GAME_FLOW.into(), json!(config()));
    let mut map: InputMap =
        serde_json::from_value(actor.components["engine.input_map@1"].clone()).unwrap();
    map.bindings.push(InputBinding::Keyboard {
        code: "KeyN".into(),
        action: RESTART_RUN.into(),
        value: 1.,
    });
    actor
        .components
        .insert("engine.input_map@1".into(), json!(map));
    s.entities.insert(
        HUD.into(),
        engine_model::EntityDef {
            label: "Objectives and result".into(),
            parent: None,
            components: BTreeMap::from([(
                UI.into(),
                json!(UiElement {
                    rect: [12., 96., 600., 100.],
                    fit_viewport: true,
                    binding: Some(UiBinding {
                        resource: GAME_FLOW_STATE.into(),
                        pointer: "/hud".into(),
                        format: "{value}".into()
                    }),
                    ..Default::default()
                }),
            )]),
        },
    );
    s
}
pub fn view(e: &Engine) -> Value {
    let mut v = interaction::view(e);
    v["flow"] = json!(e.world().resource::<GameFlowState>());
    v["reset_receipt"] = json!(e.world().resource::<ResetReceipt>());
    v["flow_hud"] = json!(e.world().get::<UiState>(HUD));
    v
}
fn require(b: bool, s: &str) -> Result<(), String> {
    if b { Ok(()) } else { Err(s.into()) }
}
pub fn run() -> Result<Value, String> {
    let source = scene();
    let mut e = builder()?.build(source.clone(), 71)?;
    step(&mut e, &["KeyE"], 6)?;
    require(
        view(&e)["flow"]["objectives"]["switches"]["count"] == 1,
        "Objective counter",
    )?;
    let saved = e.checkpoint()?;
    let mut restored = builder()?.restore_checkpoint(
        source.clone(),
        serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap(),
    )?;
    let mut checkpoints = vec![];
    for (keys, ticks) in [
        (&["KeyD"][..], 15),
        (&["KeyE"][..], 6),
        (&["KeyD", "KeyR", "KeyE"][..], 4),
        (&["KeyN", "KeyE", "KeyD"][..], 3),
        (&["KeyE", "KeyD"][..], 5),
        (&[][..], 1),
        (&["KeyE"][..], 6),
        (&["KeyA"][..], 12),
    ] {
        step(&mut e, keys, ticks)?;
        step(&mut restored, keys, ticks)?;
        require(
            e.checkpoint()? == restored.checkpoint()?,
            "Exact flow save continuation",
        )?;
        checkpoints.push(e.checkpoint()?);
    }
    require(view(&e)["flow"]["phase"] == "failed", "Failure phase")?;
    let failed = e.checkpoint()?;
    let mut resumed = builder()?.restore_checkpoint(source, failed.clone())?;
    step(&mut resumed, &["KeyN"], 1)?;
    let held = resumed.checkpoint()?;
    let mut held_restore = builder()?.restore_checkpoint(scene(), held.clone())?;
    step(&mut resumed, &["KeyN", "KeyE"], 6)?;
    step(&mut held_restore, &["KeyN", "KeyE"], 6)?;
    require(
        resumed.checkpoint()? == held_restore.checkpoint()?,
        "Held restart restore",
    )?;
    require(
        view(&resumed)["flow"]["restarts"] == 2 && view(&resumed)["door"]["completions"] == 0,
        "Reset once, held actions suppressed",
    )?;
    Ok(
        json!({"passed":true,"saved":saved,"checkpoints":checkpoints,"failed":failed,"held_restart":held,"final":resumed.checkpoint()?,"view":view(&resumed)}),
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
                .restore_checkpoint(scene(), saved.clone().ok_or("No saved checkpoint")?)?;
        } else if event.get("reload") == Some(&json!(true)) {
            e = builder()?.build(scene(), 71)?;
        } else {
            return Err("Unknown fixture event".into());
        }
    }
    Ok(json!({"checkpoint":e.checkpoint()?,"view":view(&e)}))
}
