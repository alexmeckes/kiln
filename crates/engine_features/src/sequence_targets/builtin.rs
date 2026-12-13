//! Deliberate property adapters. Identities, asset hashes, booleans and physics
//! settings are not interpolated, and unrelated component fields stay intact.
use super::*;
use crate::{FollowCamera, UiElement};
use engine_core::{Camera2d, Light, Material, Shape, Sprite, Surface, Transform};
use std::sync::OnceLock;

fn validate_builtin<T: Serialize>(component: &str, value: &T) -> Result<(), String> {
    static REGISTRY: OnceLock<engine_model::ComponentRegistry> = OnceLock::new();
    let encoded = serde_json::to_value(value).map_err(|error| error.to_string())?;
    let errors = REGISTRY
        .get_or_init(engine_model::builtin_registry)
        .validate_component(component, &encoded);
    if errors.is_empty() {
        Ok(())
    } else {
        Err(serde_json::to_string(&errors).unwrap())
    }
}

fn descriptor(
    property: &str,
    component: &str,
    value_type: SequenceValueType,
    bounds: [f32; 2],
) -> SequenceTargetDescriptor {
    SequenceTargetDescriptor {
        property: property.into(),
        component: component.into(),
        write_paths: match property {
            "ui.position" => vec!["/rect/0".into(), "/rect/1".into()],
            "ui.size" => vec!["/rect/2".into(), "/rect/3".into()],
            _ => vec![format!("/{}", property.rsplit('.').next().unwrap())],
        },
        value_types: vec![value_type],
        parameter: false,
        bounds: Some(bounds),
        description: format!(
            "Typed {property} field; preserves unrelated {component} fields. Physical, rig and competing animation owners are rejected."
        ),
    }
}

pub(super) fn registry() -> SequenceTargetRegistry {
    let mut registry = SequenceTargetRegistry::default();
    macro_rules! field {
        ($ty:ty, $component:literal, $property:literal, $variant:ident, [$($field:tt)+], $bounds:expr, $validator:expr) => {
            registry.register(SequenceTargetAdapter::component::<$ty>(
                descriptor($property, $component, SequenceValueType::$variant, $bounds),
                |component, _| Ok(SequenceValue::$variant(component.$($field)+)),
                |component, _, value| {
                    let SequenceValue::$variant(value) = value else { return Err("Sequence value type mismatch".into()); };
                    component.$($field)+ = *value;
                    Ok(())
                },
                $validator,
                |_, _| Ok(()),
            ).with_builtin_ownership()).expect("Unique valid builtin sequence target");
        };
    }
    field!(
        Transform,
        "engine.transform3d@1",
        "transform.translation",
        Vec3,
        [translation],
        [-100000., 100000.],
        |v| validate_builtin("engine.transform3d@1", v)
    );
    field!(
        Transform,
        "engine.transform3d@1",
        "transform.rotation",
        Quaternion,
        [rotation],
        [-1., 1.],
        |v| validate_builtin("engine.transform3d@1", v)
    );
    field!(
        Transform,
        "engine.transform3d@1",
        "transform.scale",
        Vec3,
        [scale],
        [0.001, 1000.],
        |v| validate_builtin("engine.transform3d@1", v)
    );
    field!(
        Material,
        "engine.material@1",
        "material.color",
        Vec3,
        [color],
        [0., 1.],
        |v| validate_builtin("engine.material@1", v)
    );
    field!(
        Material,
        "engine.material@1",
        "material.emissive",
        Vec3,
        [emissive],
        [0., 100.],
        |v| validate_builtin("engine.material@1", v)
    );
    field!(
        Material,
        "engine.material@1",
        "material.roughness",
        Scalar,
        [roughness],
        [0., 1.],
        |v| validate_builtin("engine.material@1", v)
    );
    field!(
        Material,
        "engine.material@1",
        "material.metallic",
        Scalar,
        [metallic],
        [0., 1.],
        |v| validate_builtin("engine.material@1", v)
    );
    field!(
        Material,
        "engine.material@1",
        "material.opacity",
        Scalar,
        [opacity],
        [0., 1.],
        |v| validate_builtin("engine.material@1", v)
    );
    field!(
        Shape,
        "engine.shape@1",
        "shape.color",
        Vec3,
        [color],
        [0., 1.],
        |v| validate_builtin("engine.shape@1", v)
    );
    field!(
        Sprite,
        "engine.sprite@1",
        "sprite.tint",
        Vec4,
        [tint],
        [0., 1.],
        |v| validate_builtin("engine.sprite@1", v)
    );
    field!(
        Light,
        "engine.light@1",
        "light.color",
        Vec3,
        [0.color],
        [0., 1.],
        |v: &Light| v.0.validate()
    );
    field!(
        Light,
        "engine.light@1",
        "light.intensity",
        Scalar,
        [0.intensity],
        [0., 100000.],
        |v: &Light| v.0.validate()
    );
    field!(
        Light,
        "engine.light@1",
        "light.range",
        Scalar,
        [0.range],
        [0.01, 10000.],
        |v: &Light| v.0.validate()
    );
    field!(
        Camera2d,
        "engine.camera2d@1",
        "camera2d.height",
        Scalar,
        [height],
        [0.1, 4000.],
        |v| validate_builtin("engine.camera2d@1", v)
    );
    field!(
        Camera2d,
        "engine.camera2d@1",
        "camera2d.minimum_width",
        Scalar,
        [minimum_width],
        [0., 4000.],
        |v| validate_builtin("engine.camera2d@1", v)
    );
    field!(
        Camera2d,
        "engine.camera2d@1",
        "camera2d.viewport_insets",
        Vec4,
        [viewport_insets],
        [0., 4096.],
        |v| validate_builtin("engine.camera2d@1", v)
    );
    field!(
        FollowCamera,
        "engine.follow_camera@1",
        "camera.distance",
        Scalar,
        [distance],
        [0.1, 500.],
        crate::validate_follow_camera
    );
    field!(
        FollowCamera,
        "engine.follow_camera@1",
        "camera.offset",
        Vec3,
        [offset],
        [-10000., 10000.],
        crate::validate_follow_camera
    );
    field!(
        FollowCamera,
        "engine.follow_camera@1",
        "camera.fov_y",
        Scalar,
        [fov_y],
        [0.1, 3.],
        crate::validate_follow_camera
    );
    field!(
        UiElement,
        "engine.ui@1",
        "ui.color",
        Vec4,
        [color],
        [0., 1.],
        crate::validate_ui
    );
    field!(
        UiElement,
        "engine.ui@1",
        "ui.background",
        Vec4,
        [background],
        [0., 1.],
        crate::validate_ui
    );
    field!(
        UiElement,
        "engine.ui@1",
        "ui.font_size",
        Scalar,
        [font_size],
        [6., 256.],
        crate::validate_ui
    );
    field!(
        crate::UiMotion,
        "engine.ui_motion@1",
        "ui.offset",
        Vec2,
        [offset],
        [-4096., 4096.],
        crate::validate_ui_motion
    );
    for (property, start, bounds) in [
        ("ui.position", 0, [-16384., 16384.]),
        ("ui.size", 2, [1., 8192.]),
    ] {
        registry
            .register(
                SequenceTargetAdapter::component::<UiElement>(
                    descriptor(property, "engine.ui@1", SequenceValueType::Vec2, bounds),
                    move |component, _| {
                        Ok(SequenceValue::Vec2([
                            component.rect[start],
                            component.rect[start + 1],
                        ]))
                    },
                    move |component, _, value| {
                        let SequenceValue::Vec2(value) = value else {
                            return Err("UI rectangle targets require vec2".into());
                        };
                        component.rect[start..start + 2].copy_from_slice(value);
                        Ok(())
                    },
                    crate::validate_ui,
                    |_, _| Ok(()),
                )
                .with_builtin_ownership(),
            )
            .expect("Valid unique UI rectangle target");
    }
    registry
        .register(surface_adapter())
        .expect("Valid material-program target");
    registry
}

fn surface_adapter() -> SequenceTargetAdapter {
    let descriptor = SequenceTargetDescriptor {
        property: "surface.parameter".into(),
        component: "engine.surface@1".into(),
        write_paths: vec!["/parameters".into()],
        value_types: vec![
            SequenceValueType::Scalar, SequenceValueType::Vec2,
            SequenceValueType::Vec3, SequenceValueType::Vec4,
        ],
        parameter: true,
        bounds: Some([-10000., 10000.]),
        description: "One explicitly authored material-program override. Its existing scalar/vector width is retained; prepare an override before animating a program default.".into(),
    };
    SequenceTargetAdapter::component::<Surface>(
        descriptor,
        surface_parameter,
        write_surface_parameter,
        |value| validate_builtin("engine.surface@1", value),
        |_, _| Ok(()),
    )
    .with_builtin_ownership()
    .with_parameters(|source| {
        source["parameters"]
            .as_object()
            .map(|parameters| parameters.keys().cloned().collect())
            .unwrap_or_default()
    })
}

fn write_surface_parameter(
    surface: &mut Surface,
    parameter: Option<&str>,
    value: &SequenceValue,
) -> Result<(), String> {
    let current = surface_parameter(surface, parameter)?;
    if current.value_type() != value.value_type() {
        return Err("Material-program parameter type cannot change during animation".into());
    }
    let encoded = match value {
        SequenceValue::Scalar(value) => json!(value),
        SequenceValue::Vec2(value) => json!(value),
        SequenceValue::Vec3(value) => json!(value),
        SequenceValue::Vec4(value) => json!(value),
        SequenceValue::Quaternion(_) => {
            return Err("Material-program parameters do not accept quaternion targets".into());
        }
    };
    surface
        .0
        .parameters
        .insert(parameter.unwrap().to_owned(), encoded);
    Ok(())
}

fn surface_parameter(surface: &Surface, parameter: Option<&str>) -> Result<SequenceValue, String> {
    let value = surface
        .0
        .parameters
        .get(parameter.ok_or("Material-program target requires a parameter name")?)
        .ok_or("Material-program animation requires an explicitly authored parameter override")?;
    let number = |value: &Value| {
        value
            .as_f64()
            .filter(|v| v.is_finite() && v.abs() <= 10000.)
            .map(|v| v as f32)
            .ok_or_else(|| "Material-program parameter must contain bounded numbers".to_owned())
    };
    if value.is_number() {
        return Ok(SequenceValue::Scalar(number(value)?));
    }
    let array = value
        .as_array()
        .ok_or("Material-program parameter requires a scalar or vector")?;
    Ok(match array.as_slice() {
        [x, y] => SequenceValue::Vec2([number(x)?, number(y)?]),
        [x, y, z] => SequenceValue::Vec3([number(x)?, number(y)?, number(z)?]),
        [x, y, z, w] => SequenceValue::Vec4([number(x)?, number(y)?, number(z)?, number(w)?]),
        _ => return Err("Material-program vector parameter requires 2..4 values".into()),
    })
}
