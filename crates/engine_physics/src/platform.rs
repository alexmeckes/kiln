//! Explicit translating, yawing or opt-in tilting 3D character supports. Physics owns all carry displacement.
use super::*;
pub const CHARACTER_PLATFORM: &str = "engine.character_platform@1";
#[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CharacterPlatform {
    pub rotating: bool,
    /// World-Y angular intent. Pitch/roll comes only from commanded `tilting` moves.
    pub yaw_speed: f32,
    /// Admit any orientation and compound geometry for commanded platform moves.
    /// The platform stays solid to a rider whose carry is obstructed.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub tilting: bool,
}
pub(crate) fn policy(p: &CharacterPlatform) -> Result<(), String> {
    if !p.yaw_speed.is_finite() || p.yaw_speed.abs() > 1. || (!p.rotating && p.yaw_speed != 0.) {
        return Err("Platform yaw requires rotating opt-in and speed within +/-1 rad/s".into());
    }
    if p.tilting && (!p.rotating || p.yaw_speed != 0.) {
        return Err("Tilting platforms require rotating:true and zero yaw_speed".into());
    }
    Ok(())
}
pub(crate) fn validate(
    p: &CharacterPlatform,
    body: &RigidBody,
    collider: &Collider,
    t: &Transform,
) -> Result<(), String> {
    policy(p)?;
    let q = glam::Quat::from_array(t.rotation);
    if p.rotating
        && !p.tilting
        && ((q * glam::Vec3::Y - glam::Vec3::Y).length_squared() > 1e-8
            || (body.kind == "fixed" && p.yaw_speed != 0.)
            || glam::Vec3::from_array(body.velocity).length()
                + p.yaw_speed.abs() * glam::Vec2::new(t.scale[0], t.scale[2]).length() * 0.5
                > 10.)
    {
        return Err("Rotating platforms require upright yaw, fixed zero angular intent, and <=10m/s combined center/tip speed".into());
    }
    if p.tilting {
        if body.kind != "kinematic"
            || body.velocity != [0.; 3]
            || !matches!(collider.shape.as_str(), "box" | "compound")
            || collider.sensor
        {
            return Err("Tilting platforms require a resting kinematic solid box or compound, driven by platform moves".into());
        }
        return Ok(());
    }
    if (body.kind == "fixed" && body.velocity != [0.; 3])
        || !matches!(body.kind.as_str(), "fixed" | "kinematic")
        || collider.shape != "box"
        || collider.sensor
        || body
            .velocity
            .iter()
            .any(|v| !v.is_finite() || v.abs() > 10.)
        || (!p.rotating && (q - glam::Quat::IDENTITY).length_squared() > 1e-8)
    {
        return Err("3D character platforms require fixed/kinematic unrotated solid boxes and translation speed within +/-10m/s per axis".into());
    }
    Ok(())
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<CharacterPlatform>() {
        return Ok(());
    }
    let has_character = world.has_component_type::<CharacterController>();
    let mut count = 0usize;
    for (view, policy) in world.iter_views_with::<CharacterPlatform>() {
        count += 1;
        if count > 128 {
            return Err("At most128 character platforms".into());
        }
        if has_character && view.get::<CharacterController>().is_some() {
            return Err("Character cannot also be a platform".into());
        }
        let t = view
            .get::<Transform>()
            .ok_or("Platform transform missing")?;
        let t = physical_world_transform(t, physical_parent_for_view(world, &view)?)?;
        validate(
            policy,
            view.get::<RigidBody>().ok_or("Platform body missing")?,
            view.get::<Collider>().ok_or("Platform collider missing")?,
            &t,
        )?;
    }
    Ok(())
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<CharacterPlatform>(CHARACTER_PLATFORM,json!({"requires":[RIGID_BODY,COLLIDER,"engine.transform3d@1"],"description":"Opt-in bounded translating support. Solid unrotated fixed/kinematic box, <=10m/s per axis. Character carry is swept separately and reported; no double Rapier friction carry. Optional rotating:true admits world-Y yaw_speed within +/-1rad/s and combined center/tip speed10m/s; no pitch/roll. Optional tilting:true (with rotating:true, zero yaw_speed and body velocity) admits any orientation and a kinematic box or compound driven by platform moves, and stays solid to a rider whose carry is obstructed.","fields":{"rotating":"boolean, default false","yaw_speed":"world-Y rad/s, default0","tilting":"boolean, default false"}}), policy)?;
    builder
        .model_registry_mut()
        .register_context_scene_validator("engine.character_platforms@2", |context| {
            let scene = context.scene();
            let mut diagnostics = Vec::new();
            for (id, e) in &scene.entities {
                if !e.components.contains_key(CHARACTER_PLATFORM) {
                    continue;
                }
                let result = (|| {
                    let body_value = e
                        .components
                        .get(RIGID_BODY)
                        .ok_or("Platform body missing")?;
                    let body = if let Some(live) =
                        context.runtime_component::<RigidBody>(id, RIGID_BODY)
                    {
                        std::borrow::Cow::Borrowed(live)
                    } else {
                        std::borrow::Cow::Owned(
                            RigidBody::deserialize(body_value).map_err(|e| e.to_string())?,
                        )
                    };
                    let collider_value = e
                        .components
                        .get(COLLIDER)
                        .ok_or("Platform collider missing")?;
                    let collider =
                        if let Some(live) = context.runtime_component::<Collider>(id, COLLIDER) {
                            std::borrow::Cow::Borrowed(live)
                        } else {
                            std::borrow::Cow::Owned(
                                Collider::deserialize(collider_value).map_err(|e| e.to_string())?,
                            )
                        };
                    if e.components.contains_key(CHARACTER_CONTROLLER) {
                        return Err("Character cannot be platform".into());
                    }
                    let policy = CharacterPlatform::deserialize(&e.components[CHARACTER_PLATFORM])
                        .map_err(|e| e.to_string())?;
                    let pose = geometry::scene_pose_context(context, id)
                        .ok_or("Invalid platform hierarchy")?;
                    validate(&policy, &body, &collider, &pose)
                })();
                if let Err(message) = result {
                    diagnostics.push(engine_model::Diagnostic::new(
                        "character_platform",
                        format!("/entities/{id}"),
                        message,
                    ));
                }
            }
            if scene
                .entities
                .values()
                .filter(|e| e.components.contains_key(CHARACTER_PLATFORM))
                .count()
                > 128
            {
                diagnostics.push(engine_model::Diagnostic::new(
                    "character_platform_capacity",
                    "/entities",
                    "At most128 platforms",
                ));
            }
            diagnostics
        })?;
    Ok(())
}
