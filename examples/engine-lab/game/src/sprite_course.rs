//! Courier course rules. Tile preparation, collision, clip sampling and rendering
//! are engine services; pickups, victory, restart edges and respawning are game policy.
use engine_core::{
    Component, EngineBuilder, EngineWorld, Presentation, SystemDescriptor, TickContext, Transform,
};
use engine_features::{sprite_set_clip, sprite_set_flips};
use engine_physics2d::CharacterMotor2d;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeSet;

pub const COURIER: &str = "lab.courier@1";
pub const ITEM: &str = "lab.course_item@1";
pub const STATE: &str = "lab.course_state@1";

#[derive(Component, Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Courier {
    pub spawn: [f32; 2],
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    Pickup,
    Hazard,
    Exit,
}

#[derive(Component, Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CourseItem {
    pub kind: ItemKind,
    pub radius: f32,
}

#[derive(Default, Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CourseState {
    pub collected: BTreeSet<String>,
    pub won: bool,
    pub deaths: u32,
    pub restart_held: bool,
    pub respawn_pending: bool,
    pub message: String,
}

pub fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder
        .model_registry_mut()
        .register_scene_validator("lab.course.scene@1", |scene| {
            let mut diagnostics = Vec::new();
            let mut couriers = 0;
            let mut pickups = 0;
            for (id, entity) in &scene.entities {
                let courier = entity.components.contains_key(COURIER);
                let item = entity.components.get(ITEM);
                couriers += usize::from(courier);
                pickups += usize::from(item.is_some_and(|value| value["kind"] == "pickup"));
                if (courier || item.is_some()) && entity.parent.is_some() {
                    diagnostics.push(engine_model::Diagnostic::new(
                        "course_root_required",
                        format!("/entities/{id}/parent"),
                        "Courier and course item positions are root-space gameplay coordinates",
                    ));
                }
            }
            if couriers > 1 || pickups > 32 {
                diagnostics.push(engine_model::Diagnostic::new(
                    "course_capacity",
                    "/entities",
                    "A course supports one courier and at most 32 pickups",
                ));
            }
            diagnostics
        })?;
    builder.register_component::<Courier>(
        COURIER,
        json!({
            "requires":["engine.character_motor2d@1","engine.sprite_animation@1"],
            "fields":{"spawn":{"type":"number_array","length":2,"minimum":-100,"maximum":100}}
        }),
        |courier| {
            if courier
                .spawn
                .iter()
                .all(|v| v.is_finite() && v.abs() <= 100.)
            {
                Ok(())
            } else {
                Err("Courier spawn must be finite within +/-100".into())
            }
        },
    )?;
    builder.register_component::<CourseItem>(ITEM, json!({
        "requires":["engine.transform3d@1","engine.presentation@1"],
        "fields":{"kind":{"enum":["pickup","hazard","exit"]},"radius":{"type":"number","minimum":0.01,"maximum":4}}
    }), |item| {
        if item.radius.is_finite() && (0.01..=4.).contains(&item.radius) { Ok(()) }
        else { Err("Course item radius must be within 0.01..4".into()) }
    })?;
    builder.register_resource(STATE, CourseState::default(), |state| {
        if state.collected.len() <= 32
            && state.collected.iter().all(|id| id.len() == 36)
            && state.deaths <= 1_000_000
            && state.message.len() <= 256
        {
            Ok(())
        } else {
            Err("Course state exceeds bounded pickups/deaths/message".into())
        }
    })?;
    builder.register_action("lab.restart_course", "Restart the courier course", 0., 1.)?;
    builder.add_system(
        SystemDescriptor::new("lab.course_input")
            .after("lab.controls")
            .before("physics2d.step")
            .reads(COURIER)
            .reads(ITEM)
            .writes(STATE)
            .writes("engine.transform3d@1")
            .writes("engine.character_motor2d@1")
            .writes("engine.presentation@1"),
        input,
    )?;
    builder.add_system(
        SystemDescriptor::new("lab.course_rules")
            .after("physics2d.step")
            .before("features.sprite_animation")
            .before("features.ui")
            .reads(COURIER)
            .reads(ITEM)
            .writes(STATE)
            .writes("engine.transform3d@1")
            .writes("engine.character_motor2d@1")
            .writes("engine.sprite_animation_state@1")
            .writes("engine.presentation@1"),
        update,
    )?;
    builder.add_restore_validator(|world| {
        let state = world
            .resource::<CourseState>()
            .ok_or("Missing course state")?;
        for id in &state.collected {
            if world
                .get::<CourseItem>(id)
                .is_none_or(|item| item.kind != ItemKind::Pickup)
                || world.get::<Presentation>(id).is_none_or(|view| view.active)
            {
                return Err("Saved course pickup does not match its hidden collectible".into());
            }
        }
        Ok(())
    });
    Ok(())
}

fn respawn(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    let spawn = world.get::<Courier>(id).ok_or("Missing courier")?.spawn;
    let transform = world
        .get_mut::<Transform>(id)
        .ok_or("Courier needs transform")?;
    transform.translation[0] = spawn[0];
    transform.translation[1] = spawn[1];
    *world
        .get_mut::<CharacterMotor2d>(id)
        .ok_or("Courier needs motor")? = CharacterMotor2d::default();
    Ok(())
}

fn input(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let couriers = world.query::<Courier>();
    if couriers.is_empty() {
        return Ok(());
    }
    let held = context.input.action("lab.restart_course") > 0.;
    let state = world.resource_mut::<CourseState>().unwrap();
    let restart = held && !state.restart_held;
    state.restart_held = held;
    if restart {
        *state = CourseState {
            restart_held: held,
            ..Default::default()
        };
        for id in world.query::<CourseItem>() {
            world.get_mut::<Presentation>(&id).unwrap().active = true;
        }
        for id in &couriers {
            respawn(world, id)?;
            sprite_set_clip(world, id, "idle", true)?;
        }
    }
    // Contacts are observed after physics, but teleports must enter before the
    // next solver step. The pending decision is save state, not an out-of-band
    // transform edit that would invalidate the solver checkpoint.
    if world.resource::<CourseState>().unwrap().respawn_pending {
        for id in &couriers {
            respawn(world, id)?;
        }
        world.resource_mut::<CourseState>().unwrap().respawn_pending = false;
    }
    if world.resource::<CourseState>().unwrap().won {
        for id in couriers {
            let motor = world.get_mut::<CharacterMotor2d>(&id).unwrap();
            motor.desired_velocity = 0.;
            motor.jump = false;
        }
    } else {
        for id in couriers {
            let motor = world
                .get::<CharacterMotor2d>(&id)
                .ok_or("Missing courier motor")?;
            if motor.jump && motor.grounded {
                world.emit("course.jump", &id, None, "Grounded courier jump");
            }
        }
    }
    Ok(())
}

fn update(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let items: Vec<_> = world
        .query::<CourseItem>()
        .into_iter()
        .map(|id| {
            let item = world.get::<CourseItem>(&id).unwrap().clone();
            let position = world.get::<Transform>(&id).unwrap().translation;
            (id, item, position)
        })
        .collect();
    let total = items
        .iter()
        .filter(|(_, item, _)| item.kind == ItemKind::Pickup)
        .count();
    for id in world.query::<Courier>() {
        let position = world.get::<Transform>(&id).unwrap().translation;
        let mut state = world.resource::<CourseState>().unwrap().clone();
        let mut dead = position[1] < -8.;
        for (item_id, item, location) in &items {
            let dx = position[0] - location[0];
            let dy = position[1] - location[1];
            if dx * dx + dy * dy > item.radius * item.radius {
                continue;
            }
            match item.kind {
                ItemKind::Pickup if state.collected.insert(item_id.clone()) => {
                    world.get_mut::<Presentation>(item_id).unwrap().active = false;
                    world.emit("course.pickup", &id, Some(item_id), "Energy cell collected");
                }
                ItemKind::Hazard => dead = true,
                ItemKind::Exit if state.collected.len() == total && !state.won => {
                    state.won = true;
                    world.emit(
                        "course.complete",
                        &id,
                        Some(item_id),
                        "Courier delivery complete",
                    );
                }
                _ => {}
            }
        }
        if dead && !state.won {
            state.deaths = state.deaths.saturating_add(1).min(1_000_000);
            state.respawn_pending = true;
            world.emit(
                "course.respawn",
                &id,
                None,
                "Courier returned to the checkpoint",
            );
        }
        state.message = if state.won {
            "DELIVERY COMPLETE · R to play again".into()
        } else {
            format!(
                "ENERGY {}/{} · Falls {} · Reach the cyan gate",
                state.collected.len(),
                total,
                state.deaths
            )
        };
        let motor = world.get::<CharacterMotor2d>(&id).unwrap();
        let clip = if state.won {
            "cheer"
        } else if !motor.grounded {
            "jump"
        } else if motor.applied_velocity[0].abs() > 0.1 {
            "walk"
        } else {
            "idle"
        };
        sprite_set_clip(world, &id, clip, false)?;
        let move_x = context.input.action("lab.move");
        if move_x != 0. {
            sprite_set_flips(world, &id, move_x < 0., false)?;
        }
        *world.resource_mut::<CourseState>().unwrap() = state;
    }
    Ok(())
}
