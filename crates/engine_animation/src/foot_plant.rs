//! Physics-independent foot locking. A preceding system supplies contact intent;
//! the modifier captures its world point and drives the existing two-bone solver.
use crate::{TWO_BONE_IK, TwoBoneIk, TwoBoneIkState};
use engine_core::{Component, EngineBuilder, EngineWorld, MAX_TICK};
use glam::{Mat4, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const FOOT_PLANT: &str = "engine.foot_plant@1";
pub const FOOT_PLANT_STATE: &str = "engine.foot_plant_state@1";
pub const FOOT_PLANT_SURFACE: &str = "engine.foot_plant_surface@1";
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FootPlantSurface {
    pub surface: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FootSurfaceSample {
    pub entity: String,
    pub anchor_local: [f32; 3],
    pub world: [[f32; 4]; 4],
}
fn surface_id(s: &FootPlantSurface) -> Result<(), String> {
    if uuid::Uuid::parse_str(&s.surface).is_ok_and(|v| v.to_string() == s.surface) {
        Ok(())
    } else {
        Err("Foot surface requires canonical external transform UUID".into())
    }
}
fn surface_matrix<W: crate::world_read::AnimWorldRead>(
    world: &W,
    id: &str,
    rig: &str,
) -> Result<Mat4, String> {
    let mut current = Some(id);
    let mut count = 0;
    while let Some(id) = current {
        count += 1;
        if count > 256 || id == rig || world.get::<crate::Joint>(id)?.is_some() {
            return Err(
                "Foot surface must be outside the planted rig and all animated joint hierarchies"
                    .into(),
            );
        }
        crate::ik::uniform(
            world
                .get::<engine_core::Transform>(id)?
                .ok_or("Foot surface hierarchy requires Transform")?,
        )?;
        current = world.parent(id)?;
    }
    world.world_matrix(id)
}

#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FootPlant {
    /// Accept a producer-resolved world anchor each sample without restarting fade.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tracking: bool,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<FootSurfaceSample>,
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
        || (state.sampled.tracking
            && state.sampled.contact.is_some()
            && state.anchor_world != state.sampled.contact)
        || (state.sampled.tracking && state.surface.is_some())
    {
        return Err("Foot lock and blend observations disagree".into());
    }
    if let Some(surface) = &state.surface {
        surface_id(&FootPlantSurface {
            surface: surface.entity.clone(),
        })?;
        let frame = Mat4::from_cols_array_2d(&surface.world);
        crate::root_motion::uniform_frame(frame)?;
        if !bounded(&surface.anchor_local)
            || !frame.is_finite()
            || frame.determinant() <= 0.
            || frame.x_axis.w != 0.
            || frame.y_axis.w != 0.
            || frame.z_axis.w != 0.
            || frame.w_axis.w != 1.
            || state.anchor_world
                != Some(
                    frame
                        .transform_point3(Vec3::from_array(surface.anchor_local))
                        .to_array(),
                )
        {
            return Err(
                "Foot surface local anchor/frame disagree with captured world point".into(),
            );
        }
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
pub(crate) fn prepare<W: crate::world_read::AnimWorldRead>(
    world: &W,
    id: &str,
    ik: &mut TwoBoneIkState,
    tier_override: Option<crate::AnimationLodTier>,
) -> Result<Option<FootPlantState>, String> {
    if crate::animation_lod::secondary_solvers_disabled_with_tier(
        world,
        &ik.sampled.rig,
        tier_override,
    )? {
        return Ok(None);
    }
    let Some(definition) = world.get::<FootPlant>(id)? else {
        return Ok(None);
    };
    validate(definition)?;
    let previous = world.get::<FootPlantState>(id)?;
    let surface = world.get::<FootPlantSurface>(id)?;
    if let Some(surface) = surface {
        if definition.tracking {
            return Err("Tracked foot contact cannot also own a FootPlantSurface".into());
        }
        surface_id(surface)?;
    }
    if let Some(previous) = previous {
        validate_state(previous)?;
    }
    let fresh = previous.is_none_or(|p| {
        p.surface.as_ref().map(|s| &s.entity) != surface.map(|s| &s.surface)
            || p.sampled.tracking != definition.tracking
            || p.sampled.generation != definition.generation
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
        if anchor.is_none() || definition.tracking {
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
    let surface = if let (Some(surface), Some(anchor_world)) = (surface, anchor) {
        let frame = surface_matrix(world, &surface.surface, &ik.sampled.rig)?;
        let anchor_local = if fresh {
            None
        } else {
            previous
                .and_then(|p| p.surface.as_ref())
                .map(|s| s.anchor_local)
        }
        .unwrap_or_else(|| {
            frame
                .inverse()
                .transform_point3(Vec3::from_array(anchor_world))
                .to_array()
        });
        anchor = Some(
            frame
                .transform_point3(Vec3::from_array(anchor_local))
                .to_array(),
        );
        Some(FootSurfaceSample {
            entity: surface.surface.clone(),
            anchor_local,
            world: frame.to_cols_array_2d(),
        })
    } else {
        None
    };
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
        surface,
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
/// Released plants for every foot of `rig` still holding a contact. Contacts are not sampled
/// while LOD disables the solvers, so a rig that plays on without them loses its locks and the
/// next solve begins a fresh acquisition.
pub(crate) fn released<W: crate::world_read::AnimWorldRead>(
    world: &W,
    rig: &str,
) -> Result<Vec<(String, FootPlantState)>, String> {
    let mut feet = Vec::new();
    if !world.has_component_type::<FootPlantState>() {
        return Ok(feet);
    }
    let mut ids = Vec::new();
    world.for_each::<TwoBoneIk>(|id, definition| {
        if definition.rig == rig {
            ids.push(id.to_owned());
        }
    })?;
    for id in ids {
        if let Some(state) = world.get::<FootPlantState>(&id)?
            && state.anchor_world.is_some()
        {
            let mut state = state.clone();
            state.surface = None;
            state.sampled.contact = None;
            state.anchor_world = None;
            state.blend_position = 0;
            state.blend_weight = 0.;
            feet.push((id, state));
        }
    }
    Ok(feet)
}
pub(crate) fn validate_sample<W: crate::world_read::AnimWorldRead>(
    world: &W,
    id: &str,
    _definition: &TwoBoneIk,
    ik: &TwoBoneIkState,
) -> Result<(), String> {
    if crate::animation_lod::secondary_solvers_disabled(world, &ik.sampled.rig)? {
        return Ok(());
    }
    if world.get::<FootPlant>(id)?.is_none() {
        return Ok(());
    }
    let state = world
        .get::<FootPlantState>(id)?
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
    if world.has_component_type::<FootPlantSurface>() {
        for (view, surface) in world.iter_views_with::<FootPlantSurface>() {
            let ik = view
                .get::<TwoBoneIk>()
                .ok_or("Foot surface requires TwoBoneIk")?;
            if view.get::<FootPlant>().is_none() {
                return Err("Foot surface requires FootPlant".into());
            }
            surface_matrix(world, &surface.surface, &ik.rig)?;
        }
    }
    if world.has_component_type::<FootPlant>() {
        for (view, _) in world.iter_views_with::<FootPlant>() {
            if view.get::<TwoBoneIk>().is_none() {
                return Err("Foot planting requires TwoBoneIk on the same modifier entity".into());
            }
        }
    }
    if world.has_component_type::<FootPlantState>() {
        for (view, _) in world.iter_views_with::<FootPlantState>() {
            if view.get::<FootPlant>().is_none() || view.get::<TwoBoneIkState>().is_none() {
                return Err("Orphan foot plant state".into());
            }
        }
    }
    Ok(())
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<FootPlantSurface>(FOOT_PLANT_SURFACE,json!({"requires":[FOOT_PLANT],"entity_references":["/surface"],"description":"Explicit translating/rotating external surface frame for a sampled foot lock. Capture contact in surface-local space; no automatic ground queries. Positive uniform nonanimated hierarchy.","fields":{"surface":"external Transform UUID"}}),surface_id)?;
    builder.model_registry_mut().register_scene_validator(
        "engine.foot_surface.scene@1",
        |scene| {
            let mut errors = Vec::new();
            for (id, e) in &scene.entities {
                let Some(value) = e.components.get(FOOT_PLANT_SURFACE) else {
                    continue;
                };
                let result = (|| -> Result<(), String> {
                    let surface: FootPlantSurface =
                        serde::Deserialize::deserialize(value).map_err(|e| e.to_string())?;
                    let ik: TwoBoneIk = serde_json::from_value(
                        e.components
                            .get(TWO_BONE_IK)
                            .ok_or("Foot surface requires IK")?
                            .clone(),
                    )
                    .map_err(|e| e.to_string())?;
                    let mut current = Some(surface.surface.as_str());
                    let mut seen = std::collections::BTreeSet::new();
                    while let Some(id) = current {
                        if !seen.insert(id) || seen.len() > 256 || id == ik.rig {
                            return Err("Foot surface hierarchy is cyclic or inside its rig".into());
                        }
                        let e = scene.entities.get(id).ok_or("Foot surface missing")?;
                        if e.components.contains_key(crate::JOINT) {
                            return Err("Foot surface cannot descend from animated joint".into());
                        }
                        let t: engine_core::Transform = serde_json::from_value(
                            e.components
                                .get("engine.transform3d@1")
                                .ok_or("Foot surface Transform missing")?
                                .clone(),
                        )
                        .map_err(|e| e.to_string())?;
                        crate::ik::uniform(&t)?;
                        current = e.parent.as_deref();
                    }
                    Ok(())
                })();
                if let Err(error) = result {
                    errors.push(engine_model::Diagnostic::new(
                        "foot_surface",
                        format!("/entities/{id}"),
                        error,
                    ));
                }
            }
            errors
        },
    )?;

    builder.register_component::<FootPlant>(FOOT_PLANT,json!({
        "requires":[TWO_BONE_IK],
        "description":"Opt-in sampled world-space foot lock over TwoBoneIk. Supply contact intent before rig sampling. Captures contact on entry; generation reacquires; null releases. No automatic ground query, collision authority or pelvis warping.",
        "fields":{"tracking":"bool, default false; producer resolves world anchor; mutually exclusive with FootPlantSurface","contact":"[x,y,z] finite world point +/-100000 or null","generation":{"type":"integer","minimum":0,"maximum":u32::MAX},"blend_ticks":{"type":"integer","minimum":0,"maximum":3600}}
    }),validate)?;
    builder.register_component::<FootPlantState>(FOOT_PLANT_STATE,json!({"scope":"runtime","requires":[FOOT_PLANT],"description":"Captured anchor, integer fade and sampled rig frame. Restore derives rig target exactly from anchor/frame and replays IK.","fields":{"sampled":"FootPlant used at sample","sampled_tick":"world tick","anchor_world":"locked point or null","blend_position":"integer strength clock","blend_weight":"derived 0..1","rig_world":"captured frame","target_in_rig":"resolved rig-space target"}}),validate_state)?;
    builder
        .enable_runtime_component_validation::<FootPlantSurface>(FOOT_PLANT_SURFACE, |_| true)?;
    builder.enable_runtime_component_hash::<FootPlantSurface>(FOOT_PLANT_SURFACE)?;
    builder.enable_runtime_component_validation::<FootPlant>(FOOT_PLANT, |v| {
        v.contact
            .is_none_or(|p| p.iter().all(|&c| crate::wire_f32(c)))
    })?;
    builder.enable_runtime_component_hash::<FootPlant>(FOOT_PLANT)?;
    builder.enable_runtime_component_validation::<FootPlantState>(FOOT_PLANT_STATE, |s| {
        s.surface.as_ref().is_none_or(|surf| {
            surf.anchor_local.iter().all(|&v| crate::wire_f32(v))
                && surf.world.iter().flatten().all(|&v| crate::wire_f32(v))
        }) && s
            .sampled
            .contact
            .is_none_or(|p| p.iter().all(|&c| crate::wire_f32(c)))
            && crate::wire_u64(s.sampled_tick)
            && s.anchor_world
                .is_none_or(|p| p.iter().all(|&c| crate::wire_f32(c)))
            && crate::wire_f32(s.blend_weight)
            && crate::wire_f32(s.ik_weight)
            && s.rig_world.iter().flatten().all(|&v| crate::wire_f32(v))
            && s.target_in_rig.iter().all(|&v| crate::wire_f32(v))
    })?;
    builder.enable_runtime_component_hash::<FootPlantState>(FOOT_PLANT_STATE)?;
    builder
        .model_registry_mut()
        .declare_builtin_scene_validator_watch(
            "engine.foot_surface.scene@1",
            &[FOOT_PLANT_SURFACE, TWO_BONE_IK, engine_model::TRANSFORM],
            &[],
            true,
            true,
        )?;
    Ok(())
}
