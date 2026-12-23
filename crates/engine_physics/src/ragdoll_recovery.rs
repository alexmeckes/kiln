//! Explicit orientation-based recovery selection. Games request recovery; this
//! adapter selects among authored clips from the completed physical body pose.
use super::*;
use glam::{Quat, Vec3};
pub const RAGDOLL_RECOVERY: &str = "engine.ragdoll_recovery@1";
pub const RAGDOLL_RECOVERY_STATE: &str = "engine.ragdoll_recovery_state@1";
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RagdollRecovery {
    pub body: String,
    pub front_axis: [f32; 3],
    pub up: [f32; 3],
    pub face_up_clip: String,
    pub face_down_clip: String,
    pub side_clip: String,
    pub side_threshold: f32,
    pub fade_ticks: u32,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RagdollRecoverySample {
    pub source: RagdollRecovery,
    pub tick: u64,
    pub body_rotation: [f32; 4],
    pub facing_up: f32,
    pub selected_clip: String,
}
#[derive(Component, Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RagdollRecoveryState {
    pub sample: Option<RagdollRecoverySample>,
}
fn unit(v: [f32; 3]) -> bool {
    let v = Vec3::from_array(v);
    v.is_finite() && (v.length_squared() - 1.).abs() < 0.0001
}
fn valid(source: &RagdollRecovery) -> Result<(), String> {
    if !grounding::uuid(&source.body)
        || !unit(source.front_axis)
        || !unit(source.up)
        || !finite_range(source.side_threshold, 0., 1.)
        || source.fade_ticks > 3600
        || [
            &source.face_up_clip,
            &source.face_down_clip,
            &source.side_clip,
        ]
        .iter()
        .any(|s| s.is_empty() || s.len() > 96 || s.chars().any(char::is_control))
    {
        return Err("Recovery requires an owned body, unit front/up axes, three clip names, side threshold0..1 and fade0..3600 ticks".into());
    }
    Ok(())
}
fn choose(source: &RagdollRecovery, rotation: [f32; 4]) -> (f32, &str) {
    let facing = (Quat::from_array(rotation) * Vec3::from_array(source.front_axis))
        .dot(Vec3::from_array(source.up));
    let clip = if facing > source.side_threshold {
        source.face_up_clip.as_str()
    } else if facing < -source.side_threshold {
        source.face_down_clip.as_str()
    } else {
        source.side_clip.as_str()
    };
    (facing, clip)
}
fn state_valid(state: &RagdollRecoveryState) -> Result<(), String> {
    if let Some(s) = &state.sample {
        valid(&s.source)?;
        if s.tick > engine_core::MAX_TICK
            || !convex::unit_rotation(s.body_rotation)
            || (s.facing_up, s.selected_clip.as_str()) != choose(&s.source, s.body_rotation)
        {
            return Err("Recovery receipt differs from sampled body orientation".into());
        }
    }
    Ok(())
}
fn bindings(
    source: &RagdollRecovery,
    ragdoll: &Ragdoll,
    rig: &engine_features::Rig,
) -> Result<(), String> {
    valid(source)?;
    if !ragdoll.bones.iter().any(|b| b.body == source.body)
        || [
            &source.face_up_clip,
            &source.face_down_clip,
            &source.side_clip,
        ]
        .iter()
        .any(|clip| !rig.clips.contains_key(*clip))
    {
        return Err("Recovery body must belong to ragdoll and all three clips must exist".into());
    }
    Ok(())
}
pub(super) fn validate_request(w: &EngineWorld, id: &str) -> Result<(), String> {
    bindings(
        w.get::<RagdollRecovery>(id)
            .ok_or("Automatic recovery requires RagdollRecovery")?,
        w.get::<Ragdoll>(id).ok_or("Missing ragdoll")?,
        w.get::<engine_features::Rig>(id).ok_or("Missing rig")?,
    )?;
    if w.get::<RagdollState>(id)
        .is_none_or(|s| s.mode != RagdollMode::Physical)
    {
        return Err("Automatic recovery requires physical mode".into());
    }
    Ok(())
}
pub(super) fn select(w: &mut EngineWorld, id: &str) -> Result<(String, u32), String> {
    validate_request(w, id)?;
    let source = w.get::<RagdollRecovery>(id).unwrap().clone();
    let rotation = w
        .get::<Transform>(&source.body)
        .ok_or("Missing recovery body transform")?
        .rotation;
    let (facing_up, selected_clip) = {
        let (facing_up, clip) = choose(&source, rotation);
        (facing_up, clip.to_owned())
    };
    let fade = source.fade_ticks;
    w.insert(
        id,
        RagdollRecoveryState {
            sample: Some(RagdollRecoverySample {
                source,
                tick: w.tick(),
                body_rotation: rotation,
                facing_up,
                selected_clip: selected_clip.clone(),
            }),
        },
    )?;
    Ok((selected_clip, fade))
}
pub(super) fn initialize(w: &mut EngineWorld) -> Result<(), String> {
    if !w.has_component_type::<RagdollRecovery>() {
        return Ok(());
    }
    let mut uninitialized = Vec::new();
    for (id, recovery) in w.iter::<RagdollRecovery>() {
        bindings(
            recovery,
            w.get::<Ragdoll>(id).ok_or("Recovery requires ragdoll")?,
            w.get::<engine_features::Rig>(id)
                .ok_or("Recovery requires rig")?,
        )?;
        if w.get::<RagdollRecoveryState>(id).is_none() {
            uninitialized.push(id.to_owned());
        }
    }
    for id in uninitialized {
        w.insert(&id, RagdollRecoveryState::default())?;
    }
    Ok(())
}
pub(super) fn validate_restored(w: &EngineWorld) -> Result<(), String> {
    if !w.has_component_type::<RagdollRecoveryState>() && !w.has_component_type::<Ragdoll>() {
        return Ok(());
    }
    if w.has_component_type::<RagdollRecoveryState>() {
        for (id, state) in w.iter::<RagdollRecoveryState>() {
            if w.get::<RagdollRecovery>(id).is_none() {
                return Err("Orphan recovery receipt".into());
            }
            state_valid(state)?;
            if state.sample.as_ref().is_some_and(|s| s.tick > w.tick()) {
                return Err("Recovery receipt is from the future".into());
            }
        }
    }
    if w.has_component_type::<Ragdoll>() {
        for (id, _) in w.iter::<Ragdoll>() {
            if w.get::<RagdollState>(id)
                .is_some_and(|s| s.pending == Some(RagdollRequest::RecoverAutomatic))
            {
                validate_request(w, id)?;
            }
        }
    }
    Ok(())
}
pub(super) fn register(b: &mut EngineBuilder) -> Result<(), String> {
    b.register_component::<RagdollRecovery>(RAGDOLL_RECOVERY,json!({"requires":[RAGDOLL],"entity_references":["/body"],"description":"Automatic clip choice upon explicit RecoverAutomatic request. Dot completed body front with authored world up; above side threshold selects face_up, below negative threshold selects face_down, otherwise side. No root relocation or inferred anatomy.","fields":{"body":"owned ragdoll body UUID","front_axis":"local unit vector","up":"world unit vector","face_up_clip":"existing clip","face_down_clip":"existing clip","side_clip":"existing clip","side_threshold":"0..1","fade_ticks":"0..3600"}}),valid)?;
    b.register_component::<RagdollRecoveryState>(RAGDOLL_RECOVERY_STATE,json!({"scope":"runtime","requires":[RAGDOLL_RECOVERY],"description":"Last selected clip and exact sampled orientation/source; historical receipt, not live body authority."}),state_valid)?;
    b.register_component_clock_fields::<RagdollRecoveryState>(
        RAGDOLL_RECOVERY_STATE,
        engine_core::ClockFields::new(&["/sample/tick"]),
    )?;
    b.model_registry_mut()
        .register_scene_validator(RAGDOLL_RECOVERY, |scene| {
            scene
                .entities
                .iter()
                .filter_map(|(id, e)| {
                    let source: RagdollRecovery =
                        serde_json::from_value(e.components.get(RAGDOLL_RECOVERY)?.clone()).ok()?;
                    let result = (|| {
                        let ragdoll: Ragdoll = serde_json::from_value(
                            e.components.get(RAGDOLL).ok_or("Missing ragdoll")?.clone(),
                        )
                        .map_err(|e| e.to_string())?;
                        let rig: engine_features::Rig = serde_json::from_value(
                            e.components
                                .get(engine_features::RIG)
                                .ok_or("Missing rig")?
                                .clone(),
                        )
                        .map_err(|e| e.to_string())?;
                        bindings(&source, &ragdoll, &rig)
                    })();
                    result.err().map(|error| {
                        engine_model::Diagnostic::new(
                            "ragdoll_recovery",
                            format!("/entities/{id}"),
                            error,
                        )
                    })
                })
                .collect()
        })?;
    b.model_registry_mut()
        .declare_builtin_scene_validator_reads(
            RAGDOLL_RECOVERY,
            &[],
            &[(
                &[RAGDOLL_RECOVERY],
                &[RAGDOLL_RECOVERY, RAGDOLL, engine_features::RIG],
            )],
            Some(&[RAGDOLL_RECOVERY]),
        )?;
    b.model_registry_mut()
        .declare_builtin_scene_validator_watch(
            RAGDOLL_RECOVERY,
            &[RAGDOLL_RECOVERY, RAGDOLL, engine_features::RIG],
            &[],
            false,
            false,
        )?;
    Ok(())
}
