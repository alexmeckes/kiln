//! Explicit fixed gravity/control frame for swept capsules. Physics never rotates
//! a character to guess a gravity direction; source edits supply both frames.
use super::*;
use glam::{Quat, Vec3};
pub const CHARACTER_FRAME: &str = "engine.character_frame@1";
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CharacterFrame {
    /// Unit quaternion: local +Y is up, local X/Z span the control plane.
    pub rotation: [f32; 4],
}
impl CharacterFrame {
    fn identity(&self) -> bool {
        self.rotation == [0., 0., 0., 1.] || self.rotation == [0., 0., 0., -1.]
    }
    pub(crate) fn up(&self) -> Vec3 {
        Quat::from_array(self.rotation) * Vec3::Y
    }
    pub(crate) fn vector(&self, value: Vector) -> Vector {
        Vector::from_array(
            (Quat::from_array(self.rotation) * Vec3::from_array(value.to_array())).to_array(),
        )
    }
}
fn validate(frame: &CharacterFrame) -> Result<(), String> {
    if !convex::unit_rotation(frame.rotation) {
        return Err("Character frame requires a unit quaternion".into());
    }
    Ok(())
}
pub(super) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<CharacterFrame>(CHARACTER_FRAME,json!({"requires":[CHARACTER_CONTROLLER],"description":"Explicit arbitrary-gravity capsule frame. Local +Y is up; motor desired_velocity uses frame X/Z. Body up must match. World-Y displacement/navigation/root-motion/balance adapters cannot share a nonidentity frame.","fields":{"rotation":"unit XYZW quaternion"}}),validate)?;
    builder.model_registry_mut().register_scene_validator(CHARACTER_FRAME, |scene| {
        let mut errors=Vec::new();
        for (id,e) in &scene.entities {
            let Some(value)=e.components.get(CHARACTER_FRAME) else {continue;};
            let Ok(frame)=serde_json::from_value::<CharacterFrame>(value.clone()) else {continue;};
            if !frame.identity() && [CHARACTER_MOTION,NAV_AGENT,crate::root_motion::CHARACTER_ROOT_MOTION,crate::balance::CHARACTER_BALANCE].iter().any(|key|e.components.contains_key(*key)) {
                errors.push(engine_model::Diagnostic::new("character_frame_authority",format!("/entities/{id}/components/{CHARACTER_FRAME}"),"Nonidentity gravity frames cannot use world-Y displacement/navigation/root-motion/balance adapters"));
            }
        }
        errors
    })?;
    Ok(())
}
pub(super) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    for id in world.query::<CharacterFrame>() {
        let frame = world.get::<CharacterFrame>(&id).unwrap();
        validate(frame)?;
        if world.get::<CharacterController>(&id).is_none() {
            return Err("Character frame requires controller".into());
        }
        if !frame.identity()
            && (world.get::<CharacterMotion>(&id).is_some()
                || world.get::<NavigationAgent>(&id).is_some()
                || world
                    .get::<crate::root_motion::CharacterRootMotion>(&id)
                    .is_some()
                || world.get::<crate::balance::CharacterBalance>(&id).is_some())
        {
            return Err(
                "Nonidentity gravity frame conflicts with world-Y displacement adapter".into(),
            );
        }
    }
    Ok(())
}
