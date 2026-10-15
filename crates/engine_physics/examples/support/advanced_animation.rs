#[path = "root_motion_character.rs"]
pub mod motion;
use engine_core::{EngineBuilder, InputState, SystemDescriptor, Transform};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde_json::{Value, json};
use std::collections::BTreeMap;
pub const TARGET: &str = "89000000-0000-4000-8000-000000000021";
pub fn scene(blocked: bool, capped: bool) -> Scene {
    let mut s = motion::scene();
    s.entities
        .get_mut(motion::BODY)
        .unwrap()
        .components
        .get_mut(engine_physics::CHARACTER_CONTROLLER)
        .unwrap()["max_speed"] = json!(20.);
    if !blocked {
        s.entities.remove(motion::WALL);
    }
    s.entities.insert(
        TARGET.into(),
        EntityDef {
            label: "Warp endpoint".into(),
            parent: None,
            components: BTreeMap::from([(
                "engine.transform3d@1".into(),
                json!(Transform {
                    translation: if blocked { [0., 0., -5.] } else { [2., 0., 0.] },
                    ..Default::default()
                }),
            )]),
        },
    );
    s.entities
        .get_mut(motion::RIG_OWNER)
        .unwrap()
        .components
        .insert(
            MOTION_WARP.into(),
            json!(MotionWarp {
                target: TARGET.into(),
                generation: 0,
                duration_ticks: 40,
                expected_translation: if blocked { [0., 0., -2.] } else { [2., 0., 0.] },
                expected_yaw: 0.,
                max_translation_correction: if capped { 0.001 } else { 0.1 },
                max_yaw_correction: 0.1,
                enabled: true
            }),
        );
    s
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut b = motion::builder()?;
    for action in ["warp.move", "warp.cancel", "warp.restart"] {
        b.register_action(action, "Warp test control", 0., 1.)?;
    }
    b.add_system(
        SystemDescriptor::new("warp.controls").before("fixture.controls"),
        |world, c| {
            if c.input.action("warp.move") > 0. {
                world.get_mut::<Transform>(TARGET).unwrap().translation[0] += 0.4;
            }
            if c.input.action("warp.cancel") > 0. {
                let d = world.get_mut::<MotionWarp>(motion::RIG_OWNER).unwrap();
                d.generation += 1;
                d.enabled = false;
            }
            if c.input.action("warp.restart") > 0. {
                let d = world.get_mut::<MotionWarp>(motion::RIG_OWNER).unwrap();
                d.generation += 1;
                d.enabled = true;
            }
            Ok(())
        },
    )?;
    Ok(b)
}
pub fn conformance() -> Result<Value, String> {
    let mut cases = Vec::new();
    for (blocked, capped, turning) in [
        (false, false, false),
        (true, false, false),
        (false, true, false),
        (false, false, true),
    ] {
        let mut source = scene(blocked, capped);
        if turning {
            source
                .entities
                .get_mut(TARGET)
                .unwrap()
                .components
                .get_mut("engine.transform3d@1")
                .unwrap()["rotation"] = json!(glam::Quat::from_rotation_y(0.6).to_array());
        }
        let mut e = builder()?.build(source.clone(), 23)?;
        let input = if blocked {
            motion::input(0., 1., 0.)
        } else {
            motion::input(1., 0., 0.)
        };
        e.advance(11, input.clone())?;
        let cp = e.checkpoint()?;
        let cp = serde_json::from_str(&serde_json::to_string(&cp).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        let mut restored = builder()?.restore_checkpoint(source, cp)?;
        let mut frames = Vec::new();
        let mut was_blocked = false;
        let mut was_capped = false;
        for tick in 0..50 {
            let mut i = input.clone();
            if tick == 1 {
                i.actions.insert("warp.move".into(), 1.);
            }
            if tick == 3 {
                i.actions.insert("fixture.pause".into(), 1.);
            }
            if tick == 6 {
                i.actions.insert("fixture.resume".into(), 1.);
            }
            e.step(i.clone())?;
            restored.step(i)?;
            if e.checkpoint()? != restored.checkpoint()? {
                return Err("Warp save continuation diverged".into());
            }
            let s = e.world().get::<MotionWarpState>(motion::RIG_OWNER).unwrap();
            was_capped |= s.capped;
            let r = e
                .world()
                .get::<engine_physics::CharacterMotion>(motion::BODY)
                .unwrap()
                .receipt
                .as_ref()
                .unwrap();
            was_blocked |= r.blocked;
            frames.push(e.snapshot()?);
        }
        if blocked && !was_blocked {
            return Err("Warp fixture did not hit its wall".into());
        }
        if capped && !was_capped {
            return Err("Warp fixture did not exercise cap".into());
        }
        let complete = e.checkpoint()?;
        for action in ["warp.cancel", "warp.restart"] {
            let i = InputState {
                actions: BTreeMap::from([(action.into(), 1.)]),
                messages: vec![],
            };
            e.step(i.clone())?;
            restored.step(i)?;
            if e.checkpoint()? != restored.checkpoint()? {
                return Err("Warp cancellation/restart diverged".into());
            }
        }
        cases.push(json!({"blocked":blocked,"capped":capped,"turning":turning,"saw_blocked":was_blocked,"saw_cap":was_capped,"frames":frames,"complete":complete,"restarted":e.checkpoint()?}));
    }
    Ok(json!({"cases":cases}))
}
