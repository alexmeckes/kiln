//! One actor, three independent state paths; no game rules in the engine.
use engine_core::{Engine, EngineBuilder, InputState};
use engine_features::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
pub const OWNER: &str = "b7000000-0000-4000-8000-000000000011";
pub const TRACE: &str = "fixture.region_trace@1";
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Trace(pub Vec<String>);
#[derive(Deserialize)]
struct Mark {
    name: String,
}
fn text(v: &str) -> Value {
    json!({"kind":"literal","value":{"type":"text","value":v}})
}
fn mark(v: &str) -> Value {
    json!({"capability":"fixture.mark","arguments":{"name":text(v)}})
}
fn transition(to: &str, action: &str) -> Value {
    json!({"to":to,"trigger":{"kind":"input","action":action}})
}
fn signal(to: &str, name: &str) -> Value {
    json!({"to":to,"trigger":{"kind":"signal","name":name}})
}
fn after(to: &str, ticks: u64) -> Value {
    json!({"to":to,"trigger":{"kind":"after","ticks":{"kind":"literal","value":{"type":"integer","value":ticks}}}})
}
pub fn scene() -> engine_model::Scene {
    let source = json!({"regions":[
        {"name":"movement","behavior":{"initial":"grounded","states":[
            {"name":"grounded","enter":[mark("move.grounded")],"transitions":[transition("airborne","jump")]},
            {"name":"airborne","enter":[mark("move.airborne")],"transitions":[after("grounded",3)]}]}},
        {"name":"action","behavior":{"initial":"idle","parameters":{"count":{"type":"integer","value":0}},"states":[
            {"name":"idle","enter":[mark("action.idle")],"transitions":[transition("attacking","attack")]},
            {"name":"attacking","enter":[mark("action.attack")],"exit":[mark("action.exit")],"transitions":[signal("interrupted","interrupt"),after("idle",5)]},
            {"name":"interrupted","enter":[mark("action.interrupted")],"transitions":[after("idle",2)]}]}},
        {"name":"status","behavior":{"initial":"normal","states":[
            {"name":"normal","enter":[mark("status.normal")],"transitions":[transition("stunned","stun")]},
            {"name":"stunned","enter":[mark("status.stunned"),{"capability":"behavior.region_signal","arguments":{"region":text("action"),"name":text("interrupt")}}],"transitions":[after("normal",4)]}]}}
    ]});
    serde_json::from_value(json!({"schema_version":1,"id":"b7000000-0000-4000-8000-000000000010","label":"Independent region fixture","entities":{OWNER:{"label":"Actor","components":{BEHAVIOR_REGIONS:source}}}})).unwrap()
}
pub fn builder() -> EngineBuilder {
    let mut b = EngineBuilder::new();
    let mut registry = BehaviorRegistry::builtin();
    registry
        .register_command(
            BehaviorCapabilityDescriptor {
                name: "fixture.mark".into(),
                version: 1,
                description: "Append a bounded explicit entry/exit receipt".into(),
                arguments: [("name".into(), BehaviorValueType::Text)].into(),
                required_component: None,
                reads: vec![],
                writes: vec![TRACE.into()],
            },
            |a: &Mark| {
                if a.name.len() <= 64 {
                    Ok(())
                } else {
                    Err("Trace name too long".into())
                }
            },
            |_, _, _| Ok(()),
            |w, _, a, _| {
                let trace = w.resource_mut::<Trace>().unwrap();
                if trace.0.len() >= 128 {
                    return Err("Trace full".into());
                }
                trace.0.push(a.name.clone());
                Ok(())
            },
        )
        .unwrap();
    registry.install(&mut b).unwrap();
    b.register_resource(TRACE, Trace::default(), |v| {
        if v.0.len() <= 128 {
            Ok(())
        } else {
            Err("Trace full".into())
        }
    })
    .unwrap();
    b.add_plugin(FeaturesPlugin).unwrap();
    b.enable_player_controls("pause").unwrap();
    for a in ["jump", "attack", "stun"] {
        b.register_action(a, a, 0., 1.).unwrap();
    }
    b
}
pub fn input(actions: &[&str]) -> InputState {
    InputState {
        actions: actions.iter().map(|s| (s.to_string(), 1.)).collect(),
        ..Default::default()
    }
}
pub fn state(e: &Engine, name: &str) -> BehaviorState {
    inspect_behavior_regions(e.world(), OWNER)
        .unwrap()
        .regions
        .into_iter()
        .find(|r| r.name == name)
        .unwrap()
        .state
}
pub fn run() -> Result<Value, String> {
    let mut e = builder().build(scene(), 17)?;
    if !e.world().resource::<Trace>().unwrap().0.is_empty() {
        return Err("Startup ran entries".into());
    }
    e.step(input(&["jump", "attack", "stun"]))?;
    if state(&e, "movement").state != "airborne"
        || state(&e, "action").state != "attacking"
        || state(&e, "status").state != "stunned"
    {
        return Err("Independent transitions interfered".into());
    }
    let expected = [
        "move.grounded",
        "move.airborne",
        "action.idle",
        "action.attack",
        "status.normal",
        "status.stunned",
    ];
    if e.world().resource::<Trace>().unwrap().0 != expected {
        return Err("Region entry order differs".into());
    }
    let checkpoint = e.checkpoint()?;
    let cp = serde_json::from_value(json!(checkpoint)).map_err(|e| e.to_string())?;
    let mut restored = builder().restore_checkpoint(scene(), cp)?;
    if restored.checkpoint()? != checkpoint {
        return Err("Restoration changed pending signal/entries".into());
    }
    let mut frames = vec![];
    for tick in 0..12 {
        for run in [&mut e, &mut restored] {
            if tick == 2 {
                *run =
                    run.edited_candidate(|w| pause_behavior_region(w, OWNER, "movement", true))?;
            }
            if tick == 4 {
                run.set_player_paused(true)?;
            }
            if tick == 6 {
                run.set_player_paused(false)?;
                *run =
                    run.edited_candidate(|w| pause_behavior_region(w, OWNER, "movement", false))?;
            }
            run.step(Default::default())?;
        }
        if tick == 0
            && (state(&e, "action").state != "interrupted"
                || state(&e, "movement").state != "airborne")
        {
            return Err("Targeted next-tick interruption escaped its region".into());
        }
        if tick == 3
            && (state(&e, "movement").elapsed_ticks != 2 || state(&e, "action").state != "idle")
        {
            return Err("Region pause froze another region or lost its own timer".into());
        }
        if e.checkpoint()? != restored.checkpoint()? {
            return Err("Complete saved region continuation differs".into());
        }
        if e.restored_candidate(e.checkpoint()?)?.checkpoint()? != e.checkpoint()? {
            return Err("Restore repeated entries".into());
        }
        frames.push(json!({"snapshot":e.snapshot()?,"checkpoint":e.checkpoint()?}));
    }
    if e.world()
        .resource::<Trace>()
        .unwrap()
        .0
        .iter()
        .filter(|s| s.as_str() == "action.exit")
        .count()
        != 1
    {
        return Err("Exit duplicated or skipped".into());
    }
    let dormant = e.dormant_candidate(e.tick() + 40)?;
    if dormant
        .restored_candidate(dormant.checkpoint()?)?
        .checkpoint()?
        != dormant.checkpoint()?
    {
        return Err("Dormant region restoration differs".into());
    }
    Ok(json!({"passed":true,"pending":checkpoint,"frames":frames,"dormant":dormant.checkpoint()?}))
}
