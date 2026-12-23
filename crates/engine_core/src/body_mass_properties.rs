//! Optional body-local mass distribution shared by the dimensional physics adapters.
use crate::{EngineBuilder, deferred_commands::EntityLifetime};
use bevy_ecs::component::Component;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Moments about the selected center of mass, in kg*m^2. Rotation is XYZW
/// from principal axes to body-local axes. XY uses only principal[2].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BodyInertia {
    /// Principal moments in kg·m²; XY uses only the Z moment.
    pub principal: [f32; 3],
    /// Unit XYZW frame from principal axes to body-local axes.
    #[serde(default = "identity")]
    pub rotation: [f32; 4],
}

fn identity() -> [f32; 4] {
    [0., 0., 0., 1.]
}

/// Independent automatic or custom center/inertia; total mass stays on the body.
#[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BodyMassProperties<const D: u8> {
    /// Body-local meters, independent of visual scale. None derives from shape.
    #[serde(default)]
    pub center_of_mass: Option<[f32; 3]>,
    /// None derives from the scaled collider and total body mass.
    #[serde(default)]
    pub inertia: Option<BodyInertia>,
}

impl<const D: u8> BodyMassProperties<D> {
    /// Validate dimensional restrictions and finite, conditioned mass distribution.
    pub fn validate(&self) -> Result<(), String> {
        if ![2, 3].contains(&D)
            || self.center_of_mass.is_some_and(|c| {
                !c.iter().all(|v| v.is_finite() && v.abs() <= 1000.) || (D == 2 && c[2] != 0.)
            })
        {
            return Err(
                "Mass properties require bounded body-local center of mass (XY requires Z=0)"
                    .into(),
            );
        }
        if let Some(inertia) = &self.inertia {
            let moments = if D == 2 {
                &inertia.principal[2..]
            } else {
                &inertia.principal[..]
            };
            let frame_norm_squared: f32 = inertia.rotation.iter().map(|v| v * v).sum();
            let minimum_moment = moments.iter().copied().fold(f32::INFINITY, f32::min);
            let maximum_moment = moments.iter().copied().fold(0., f32::max);
            let moments_out_of_bounds = !moments
                .iter()
                .all(|v| v.is_finite() && (0.000001..=1.0e12).contains(v));
            let ill_conditioned = maximum_moment / minimum_moment > 1.0e6;
            let invalid_frame = !inertia.rotation.iter().all(|v| v.is_finite())
                || (frame_norm_squared - 1.).abs() > 0.0001;
            let invalid_planar_inertia = D == 2
                && (inertia.principal[0] != 0.
                    || inertia.principal[1] != 0.
                    || inertia.rotation != identity());
            // Compare authored f32 moments in f64 so the sum does not round first.
            let violates_triangle_inequality = D == 3
                && (0..3).any(|axis| {
                    inertia.principal[axis] as f64
                        > inertia.principal[(axis + 1) % 3] as f64
                            + inertia.principal[(axis + 2) % 3] as f64
                });
            if moments_out_of_bounds
                || ill_conditioned
                || invalid_frame
                || invalid_planar_inertia
                || violates_triangle_inequality
            {
                return Err("Inertia requires positive bounded well-conditioned moments, triangle inequalities and a unit principal frame; XY uses Z only and identity frame".into());
            }
        }
        Ok(())
    }
}

/// Resolved physical properties before axis locks, plus the current body pose.
/// Disabled bodies retain configured properties but do not participate in solving.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BodyMassPropertiesSample {
    pub target: EntityLifetime,
    pub enabled: bool,
    pub mass: f32,
    pub center_of_mass: [f32; 3],
    pub world_center_of_mass: [f32; 3],
    pub inertia: BodyInertia,
}

fn runtime_eligible<const D: u8>(v: &BodyMassProperties<D>) -> bool {
    const SAFE: f64 = 9_007_199_254_740_991.0;
    let ok = |x: f32| x.is_finite() && f64::from(x).abs() <= SAFE;
    v.center_of_mass.is_none_or(|c| c.into_iter().all(ok))
        && v.inertia
            .as_ref()
            .is_none_or(|i| i.principal.into_iter().all(ok) && i.rotation.into_iter().all(ok))
}

#[doc(hidden)]
pub fn register<const D: u8>(
    builder: &mut EngineBuilder,
    name: &'static str,
    body: &'static str,
    excluded: &'static [&'static str],
) -> Result<(), String> {
    builder.register_component::<BodyMassProperties<D>>(
        name,
        json!({
            "requires": [body],
            "dimension": D,
            "description": "Optional ordinary dynamic-body center of mass and rotational inertia. Null fields derive from collider geometry and total mass. Custom values use unscaled body-local meters and kg*m^2; edits preserve pose and velocities, wake changed bodies and retain exact save history.",
            "fields": {
                "center_of_mass": "null or [f32;3] within +/-1000; XY requires Z=0",
                "inertia": "null or {principal:[f32;3],rotation:[f32;4]}; XY requires principal X/Y=0 and identity rotation"
            },
            "inertia_limits": {
                "minimum": 0.000001,
                "maximum": 1.0e12,
                "max_condition_ratio": 1.0e6,
                "triangle_inequalities_3d": true,
                "quaternion_norm_squared_tolerance": 0.0001
            },
            "automatic": "independent center and inertia fallback; center override does not translate the collider or apply a parallel-axis adjustment"
        }),
        BodyMassProperties::<D>::validate,
    )?;
    builder.enable_runtime_component_validation::<BodyMassProperties<D>>(
        name,
        runtime_eligible::<D>,
    )?;
    builder.enable_runtime_component_hash::<BodyMassProperties<D>>(name)?;
    builder
        .model_registry_mut()
        .register_scene_validator(name, move |scene| {
            scene
                .entities
                .iter()
                .filter_map(|(id, entity)| {
                    if !entity.components.contains_key(name) {
                        return None;
                    }
                    let dynamic = entity
                        .components
                        .get(body)
                        .is_some_and(|v| v.get("kind").is_none_or(|k| k == "dynamic"));
                    (!dynamic || excluded.iter().any(|x| entity.components.contains_key(*x))).then(
                        || {
                            engine_model::Diagnostic::new(
                                "body_mass_authority",
                                format!("/entities/{id}/components/{name}"),
                                "Mass properties require an ordinary dynamic body",
                            )
                        },
                    )
                })
                .collect()
        })?;
    builder
        .model_registry_mut()
        .declare_builtin_scene_validator_reads(name, &[], &[(&[name], &[body])], Some(&[name]))?;
    builder
        .model_registry_mut()
        .declare_builtin_scene_validator_watch(name, &[body], &[], false, false)
}

/// Validate that every live `BodyMassProperties<D>` belongs to an ordinary dynamic body.
#[doc(hidden)]
pub fn validate_world<const D: u8>(
    world: &crate::EngineWorld,
    is_ordinary_dynamic: impl Fn(crate::EntityView<'_>) -> bool,
) -> Result<(), String> {
    for (view, settings) in world.iter_views_with::<BodyMassProperties<D>>() {
        settings.validate()?;
        if !is_ordinary_dynamic(view) {
            return Err("Mass properties require an ordinary dynamic body".into());
        }
    }
    Ok(())
}
