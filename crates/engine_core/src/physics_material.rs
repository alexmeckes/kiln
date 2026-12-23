//! Authored surface properties shared by the dimensional physics adapters.
use crate::{EngineBuilder, deferred_commands::EntityLifetime};
use bevy_ecs::component::Component;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// When surfaces disagree, precedence is Max > Multiply > Min > Average.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialCombineRule {
    #[default]
    Average,
    Min,
    Multiply,
    Max,
}

/// Optional coefficients fall back independently to the existing body/collider.
/// One material covers all parts of an entity's collider, including tile compounds.
#[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PhysicsMaterial<const D: u8> {
    #[serde(default)]
    pub friction: Option<f32>,
    #[serde(default)]
    pub restitution: Option<f32>,
    #[serde(default)]
    pub friction_combine: MaterialCombineRule,
    #[serde(default)]
    pub restitution_combine: MaterialCombineRule,
}
impl<const D: u8> PhysicsMaterial<D> {
    pub fn validate(&self) -> Result<(), String> {
        if ![2, 3].contains(&D)
            || self
                .friction
                .is_some_and(|v| !v.is_finite() || !(0.0..=10.0).contains(&v))
            || self
                .restitution
                .is_some_and(|v| !v.is_finite() || !(0.0..=1.0).contains(&v))
        {
            return Err(
                "Physics material requires dimension 2/3, friction 0..10 and restitution 0..1"
                    .into(),
            );
        }
        Ok(())
    }
}

/// Last reconciled collider values, not a contact-pair result or pending edit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PhysicsMaterialSample {
    pub target: EntityLifetime,
    pub enabled: bool,
    pub friction: f32,
    pub restitution: f32,
    pub friction_combine: MaterialCombineRule,
    pub restitution_combine: MaterialCombineRule,
}

fn runtime_eligible<const D: u8>(v: &PhysicsMaterial<D>) -> bool {
    const SAFE: f64 = 9_007_199_254_740_991.0;
    let ok = |x: f32| x.is_finite() && f64::from(x).abs() <= SAFE;
    v.friction.is_none_or(ok) && v.restitution.is_none_or(ok)
}

#[doc(hidden)]
pub fn register<const D: u8>(
    builder: &mut EngineBuilder,
    name: &'static str,
    body: &'static str,
    collider: &'static str,
) -> Result<(), String> {
    builder.register_component::<PhysicsMaterial<D>>(
        name,
        json!({
            "requires": [body, collider],
            "dimension": D,
            "description": "Optional collider-wide physical material. Null coefficients inherit legacy fields. Effective edits update in place; unchanged values preserve sleep. No rendering or character movement policy.",
            "fields": {
                "friction": "null or finite f32 in 0..10",
                "restitution": "null or finite f32 in 0..1",
                "friction_combine": ["average", "min", "multiply", "max"],
                "restitution_combine": ["average", "min", "multiply", "max"]
            },
            "combine_precedence": ["max", "multiply", "min", "average"],
            "default_combine": "average"
        }),
        PhysicsMaterial::<D>::validate,
    )?;
    builder
        .enable_runtime_component_validation::<PhysicsMaterial<D>>(name, runtime_eligible::<D>)?;
    builder.enable_runtime_component_hash::<PhysicsMaterial<D>>(name)?;
    builder
        .model_registry_mut()
        .register_scene_validator(name, move |scene| {
            scene
                .entities
                .iter()
                .filter_map(|(id, entity)| {
                    let has_material = entity.components.contains_key(name);
                    let has_physics = entity.components.contains_key(body)
                        && entity.components.contains_key(collider);
                    if !has_material || has_physics {
                        return None;
                    }
                    Some(engine_model::Diagnostic::new(
                        "physics_material_membership",
                        format!("/entities/{id}/components/{name}"),
                        "Physics material requires a body and collider in the selected dimension",
                    ))
                })
                .collect()
        })?;
    builder
        .model_registry_mut()
        .declare_builtin_scene_validator_reads(name, &[], &[], Some(&[name]))?;
    builder
        .model_registry_mut()
        .declare_builtin_scene_validator_watch(name, &[], &[], false, false)
}

/// Validate every live `PhysicsMaterial<D>` component has matching body `B` and collider `C`.
#[doc(hidden)]
pub fn validate_world<const D: u8, B: Component, C: Component>(
    world: &crate::EngineWorld,
) -> Result<(), String> {
    for (view, material) in world.iter_views_with::<PhysicsMaterial<D>>() {
        material.validate()?;
        if view.get::<B>().is_none() || view.get::<C>().is_none() {
            return Err(
                "Physics material requires a body and collider in the selected dimension".into(),
            );
        }
    }
    Ok(())
}
