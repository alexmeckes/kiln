//! Physics-independent foot locking. A preceding system supplies contact intent;
//! the modifier captures its world point and drives the existing two-bone solver.
use crate::{TWO_BONE_IK, TwoBoneIk, TwoBoneIkState};
use engine_core::{Component, EngineBuilder, EngineWorld, MAX_TICK};
use glam::{Mat4, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const FOOT_PLANT: &str = "engine.foot_plant@1";
pub const FOOT_PLANT_STATE: &str = "engine.foot_plant_state@1";
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FootPlant {
    /// None releases the foot. A fresh contact captures this world-space point;
    /// subsequent contact motion does not slide the locked foot.
    pub contact: Option<[f32; 3]>,
    /// Increment to explicitly reacquire a contact without first releasing.
    #[serde(default)]
    pub generation: u32,
    /// Symmetric integer fade. Zero captures/releases immediately.
    #[serde(default)]
    pub blend_ticks: u32,
}
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FootPlantState {
    pub sampled: FootPlant,
    pub sampled_tick: u64,
    pub anchor_world: Option<[f32; 3]>,
    pub blend_position: u32,
    pub blend_weight: f32,
    pub ik_weight: f32,
    /// Captured frame makes owner motion after sampling a valid pending edit.
    pub rig_world: [[f32; 4]; 4],
    pub target_in_rig: [f32; 3],
}
fn bounded(point: &[f32; 3]) -> bool {
    point.iter().all(|v| v.is_finite() && v.abs() <= 100000.)
}
fn validate(value: &FootPlant) -> Result<(), String> {
    if value.blend_ticks > 3600 || value.contact.as_ref().is_some_and(|p| !bounded(p)) {
        return Err(
            "Foot contact requires a finite world point within +/-100000 and blend ticks 0..3600"
                .into(),
        );
    }
    Ok(())
}
fn validate_state(state: &FootPlantState) -> Result<(), String> {
    validate(&state.sampled)?;
    let matrix = Mat4::from_cols_array_2d(&state.rig_world);
    if state.sampled_tick > MAX_TICK
        || !bounded(&state.target_in_rig)
        || state.anchor_world.as_ref().is_some_and(|p| !bounded(p))
        || state.blend_position > state.sampled.blend_ticks
        || !matrix.is_finite()
        || matrix.x_axis.w != 0.
        || matrix.y_axis.w != 0.
        || matrix.z_axis.w != 0.
        || matrix.w_axis.w != 1.
        || !matrix.determinant().is_finite()
        || matrix.determinant() <= 0.
    {
        return Err("Foot plant output has invalid point, frame or clock".into());
    }
    let weight = if state.sampled.blend_ticks == 0 {
        if state.anchor_world.is_some() { 1. } else { 0. }
    } else {
        state.blend_position as f32 / state.sampled.blend_ticks as f32
    };
    if !state.ik_weight.is_finite()
        || !(0. ..=1.).contains(&state.ik_weight)
        || state.blend_weight != weight
        || (state.anchor_world.is_none() && state.blend_position != 0)
        || (state.sampled.contact.is_some() && state.anchor_world.is_none())
    {
        return Err("Foot lock and blend observations disagree".into());
    }
    if let Some(anchor) = state.anchor_world {
        let expected = matrix
            .inverse()
            .transform_point3(Vec3::from_array(anchor))
            .to_array();
        if expected != state.target_in_rig {
            return Err("Foot target disagrees with its captured world anchor/frame".into());
        }
    }
    Ok(())
}
pub(crate) fn prepare(
    world: &EngineWorld,
    id: &str,
    ik: &mut TwoBoneIkState,
) -> Result<Option<FootPlantState>, String> {
    let Some(definition) = world.get::<FootPlant>(id) else {
        return Ok(None);
    };
    validate(definition)?;
    let previous = world.get::<FootPlantState>(id);
    if let Some(previous) = previous {
        validate_state(previous)?;
    }
    let fresh = previous.is_none_or(|p| {
        p.sampled.generation != definition.generation
            || p.sampled.blend_ticks != definition.blend_ticks
    });
    let mut anchor = if fresh {
        None
    } else {
        previous.and_then(|p| p.anchor_world)
    };
    let mut position = if fresh {
        0
    } else {
        previous.map_or(0, |p| p.blend_position)
    };
    let advance = fresh || previous.is_none_or(|p| p.sampled_tick != world.tick());
    if let Some(contact) = definition.contact {
        if anchor.is_none() {
            anchor = Some(contact);
        }
        if advance {
            position = (position + 1).min(definition.blend_ticks);
        }
    } else {
        if advance {
            position = position.saturating_sub(1);
        }
        if position == 0 {
            anchor = None;
        }
    }
    let matrix = world.world_matrix(&ik.sampled.rig)?;
    let target = anchor.map_or(ik.target_in_rig, |p| {
        matrix
            .inverse()
            .transform_point3(Vec3::from_array(p))
            .to_array()
    });
    let weight = if definition.blend_ticks == 0 {
        if anchor.is_some() { 1. } else { 0. }
    } else {
        position as f32 / definition.blend_ticks as f32
    };
    let state = FootPlantState {
        sampled: definition.clone(),
        sampled_tick: world.tick(),
        anchor_world: anchor,
        blend_position: position,
        blend_weight: weight,
        ik_weight: ik.sampled.weight,
        rig_world: matrix.to_cols_array_2d(),
        target_in_rig: target,
    };
    validate_state(&state)?;
    ik.target_in_rig = state.target_in_rig;
    ik.sampled.weight *= state.blend_weight;
    Ok(Some(state))
}
pub(crate) fn validate_sample(
    world: &EngineWorld,
    id: &str,
    _definition: &TwoBoneIk,
    ik: &TwoBoneIkState,
) -> Result<(), String> {
    if world.get::<FootPlant>(id).is_none() {
        return Ok(());
    }
    let state = world
        .get::<FootPlantState>(id)
        .ok_or("Initialized foot IK has no captured foot state")?;
    validate_state(state)?;
    if state.sampled_tick > world.tick()
        || state.sampled_tick != ik.sampled_tick
        || state.target_in_rig != ik.target_in_rig
        || ik.sampled.weight != state.ik_weight * state.blend_weight
    {
        return Err("Foot lock and sampled IK state disagree".into());
    }
    Ok(())
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    for id in world.query::<FootPlant>() {
        if world.get::<TwoBoneIk>(&id).is_none() {
            return Err("Foot planting requires TwoBoneIk on the same modifier entity".into());
        }
    }
    for id in world.query::<FootPlantState>() {
        if world.get::<FootPlant>(&id).is_none() || world.get::<TwoBoneIkState>(&id).is_none() {
            return Err("Orphan foot plant state".into());
        }
    }
    Ok(())
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<FootPlant>(FOOT_PLANT,json!({
        "requires":[TWO_BONE_IK],
        "description":"Opt-in sampled world-space foot lock over TwoBoneIk. Supply contact intent before rig sampling. Captures contact on entry; generation reacquires; null releases. No automatic ground query, collision authority or pelvis warping.",
        "fields":{"contact":"[x,y,z] finite world point +/-100000 or null","generation":{"type":"integer","minimum":0,"maximum":u32::MAX},"blend_ticks":{"type":"integer","minimum":0,"maximum":3600}}
    }),validate)?;
    builder.register_component::<FootPlantState>(FOOT_PLANT_STATE,json!({"scope":"runtime","requires":[FOOT_PLANT],"description":"Captured anchor, integer fade and sampled rig frame. Restore derives rig target exactly from anchor/frame and replays IK.","fields":{"sampled":"FootPlant used at sample","sampled_tick":"world tick","anchor_world":"locked point or null","blend_position":"integer strength clock","blend_weight":"derived 0..1","rig_world":"captured frame","target_in_rig":"resolved rig-space target"}}),validate_state).map(|_|())
}
