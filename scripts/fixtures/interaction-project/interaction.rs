//! Independent-project proof: game policy uses the public engine helper.
//! This nonphysical actor is a test fixture, not a physical movement recipe.
use engine_core::{EngineBuilder, EngineWorld, SystemDescriptor, TickContext, Transform};
use engine_features::{
    HoldInteraction, HoldInteractionConfig, HoldOutcome, within_interaction_radius,
};
use serde::{Deserialize, Serialize};

const ACTOR: &str = "b8200000-0000-4000-8000-000000000001";
const TARGET: &str = "b8200000-0000-4000-8000-000000000002";
const RESOURCE: &str = "interaction_proof.run@1";
const DURATION: u32 = 180;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Run {
    hold: HoldInteraction,
    activations: u32,
    reset_held: bool,
    hud: String,
}
impl Run {
    fn text(&self) -> Result<String, String> {
        Ok(if self.hold.is_complete() {
            "Switch online".into()
        } else {
            format!("Hold E: {}%", self.hold.progress_percent()?)
        })
    }
    fn validate(&self) -> Result<(), String> {
        self.hold.validate()?;
        if self.hold.config() != HoldInteractionConfig::nearby(DURATION)
            || self.activations != u32::from(self.hold.is_complete())
            || self.hud != self.text()?
        {
            return Err("Interaction progress, effect and HUD disagree".into());
        }
        Ok(())
    }
}
pub fn install(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_action("interact", "Hold to activate the nearby switch", 0., 1.)?;
    builder.register_action("move", "Move the nonphysical proof actor", -1., 1.)?;
    builder.register_action("reset_interaction", "Rearm the switch", 0., 1.)?;
    let mut run = Run {
        hold: HoldInteraction::new(HoldInteractionConfig::nearby(DURATION))?,
        activations: 0,
        reset_held: false,
        hud: String::new(),
    };
    run.hud = run.text()?;
    builder.register_resource(RESOURCE, run, Run::validate)?;
    builder.add_system(
        SystemDescriptor::new("interaction_proof.move")
            .writes("engine.transform3d@1")
            .before("interaction_proof.hold"),
        move_actor,
    )?;
    builder.add_system(
        SystemDescriptor::new("interaction_proof.hold")
            .reads("engine.transform3d@1")
            .writes(RESOURCE)
            .before("features.ui"),
        update,
    )?;
    Ok(())
}
fn move_actor(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let actor = world
        .get_mut::<Transform>(ACTOR)
        .ok_or("Proof actor missing")?;
    actor.translation[0] =
        (actor.translation[0] + context.input.action("move") * 3. * context.dt).clamp(0., 2.5);
    Ok(())
}
fn update(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let actor = world.world_matrix(ACTOR)?.w_axis.truncate().to_array();
    let target = world.world_matrix(TARGET)?.w_axis.truncate().to_array();
    let eligible = within_interaction_radius(actor, target, 1.)?;
    let reset = context.input.action("reset_interaction") > 0.;
    let run = world
        .resource_mut::<Run>()
        .ok_or("Proof resource missing")?;
    let rising = reset && !run.reset_held;
    run.reset_held = reset;
    if rising {
        run.hold.reset()?;
        run.activations = 0;
    } else if run
        .hold
        .step(eligible, context.input.action("interact") > 0.)?
        == HoldOutcome::Completed
    {
        run.activations += 1;
    }
    run.hud = run.text()?;
    Ok(())
}
