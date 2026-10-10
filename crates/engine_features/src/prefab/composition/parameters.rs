use super::{failure, types::*};
use crate::prefab::PrefabOverride;
use engine_model::{Diagnostic, EntityDef};
use serde_json::Value;
use std::collections::BTreeMap;

pub(super) fn parameter_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        && name.as_bytes()[0].is_ascii_alphabetic()
}

fn accepts_kind(kind: PrefabParameterKind, value: &Value) -> bool {
    let number = |value: &Value| value.as_f64().is_some_and(f64::is_finite);
    match kind {
        PrefabParameterKind::Boolean => value.is_boolean(),
        PrefabParameterKind::Number => number(value),
        PrefabParameterKind::Integer => value.as_f64().is_some_and(|number| {
            number.is_finite() && number.fract() == 0. && number.abs() <= 9_007_199_254_740_991.
        }),
        PrefabParameterKind::String => value.as_str().is_some_and(|text| text.len() <= 4096),
        PrefabParameterKind::Vec2 | PrefabParameterKind::Vec3 | PrefabParameterKind::Vec4 => {
            let width = match kind {
                PrefabParameterKind::Vec2 => 2,
                PrefabParameterKind::Vec3 => 3,
                _ => 4,
            };
            value
                .as_array()
                .is_some_and(|values| values.len() == width && values.iter().all(number))
        }
    }
}

fn validate_value(
    name: &str,
    parameter: &PrefabParameter,
    value: &Value,
) -> Result<(), Vec<Diagnostic>> {
    let canonical_value = engine_core::canonical_hash(value).map_err(|error| {
        failure(
            "prefab_parameter_value",
            format!("/parameters/{name}"),
            error,
        )
    })?;
    let matches_choice = parameter.choices.iter().any(|choice| {
        engine_core::canonical_hash(choice).is_ok_and(|choice| choice == canonical_value)
    });
    let numeric_bounds = |value: &Value| {
        value.as_f64().is_none_or(|number| {
            parameter.minimum.is_none_or(|minimum| number >= minimum)
                && parameter.maximum.is_none_or(|maximum| number <= maximum)
        })
    };
    let within_bounds = value.as_array().map_or_else(
        || numeric_bounds(value),
        |values| values.iter().all(numeric_bounds),
    );
    if !accepts_kind(parameter.kind, value)
        || !within_bounds
        || (!parameter.choices.is_empty() && !matches_choice)
    {
        return Err(failure(
            "prefab_parameter_value",
            format!("/parameters/{name}"),
            "Parameter value does not satisfy its explicit type, range or choices",
        ));
    }
    Ok(())
}

/// Validate the complete contract even when the caller supplies no arguments.
/// Bindings may not overlap: parameter evaluation order must not affect output.
pub(super) fn parameter_overrides(
    entities: &BTreeMap<String, EntityDef>,
    definitions: &BTreeMap<String, PrefabParameter>,
    arguments: &BTreeMap<String, Value>,
    include_defaults: bool,
) -> Result<Vec<(String, PrefabOverride)>, Vec<Diagnostic>> {
    if definitions.len() > MAX_PREFAB_PARAMETERS || arguments.len() > MAX_PREFAB_PARAMETERS {
        return Err(failure(
            "prefab_parameter_capacity",
            "/parameters",
            "At most 64 parameters are supported",
        ));
    }
    if let Some(name) = arguments
        .keys()
        .find(|name| !definitions.contains_key(*name))
    {
        return Err(failure(
            "unknown_prefab_parameter",
            format!("/parameters/{name}"),
            "Parameter is not declared by this source",
        ));
    }
    let mut bindings: Vec<&PrefabParameterBinding> = Vec::new();
    let mut overrides = Vec::new();
    for (name, parameter) in definitions {
        if !parameter_name(name)
            || parameter.bindings.is_empty()
            || parameter.bindings.len() > MAX_PREFAB_BINDINGS
            || parameter.choices.len() > 64
            || parameter.minimum.is_some_and(|value| !value.is_finite())
            || parameter.maximum.is_some_and(|value| !value.is_finite())
            || parameter
                .minimum
                .zip(parameter.maximum)
                .is_some_and(|(minimum, maximum)| minimum > maximum)
            || (matches!(
                parameter.kind,
                PrefabParameterKind::Boolean | PrefabParameterKind::String
            ) && (parameter.minimum.is_some() || parameter.maximum.is_some()))
        {
            return Err(failure(
                "invalid_prefab_parameter",
                format!("/parameters/{name}"),
                "Invalid parameter name, bounds, choices or bindings",
            ));
        }
        validate_value(name, parameter, &parameter.default)?;
        for choice in &parameter.choices {
            validate_value(name, parameter, choice)?;
        }
        let value = arguments.get(name).unwrap_or(&parameter.default);
        validate_value(name, parameter, value)?;
        // JSON transports can change `2.0` into `2`. Integer parameters always
        // publish an integer number so typed Rust integer fields admit both.
        let value = if parameter.kind == PrefabParameterKind::Integer {
            Value::from(value.as_f64().expect("Validated integer") as i64)
        } else {
            value.clone()
        };
        for binding in &parameter.bindings {
            if !super::super::id(&binding.entity)
                || binding.component.is_empty()
                || binding.component.len() > 128
                || matches!(
                    binding.component.as_str(),
                    crate::PREFAB_INSTANCE | PREFAB_COMPOSITION
                )
                || binding.path.len() > 512
                || (!binding.path.is_empty() && !binding.path.starts_with('/'))
            {
                return Err(failure(
                    "invalid_prefab_binding",
                    format!("/parameters/{name}/bindings"),
                    "Invalid entity, component or JSON pointer",
                ));
            }
            if bindings.iter().any(|previous| {
                previous.entity == binding.entity
                    && previous.component == binding.component
                    && pointers_overlap(&previous.path, &binding.path)
            }) {
                return Err(failure(
                    "overlapping_prefab_bindings",
                    format!("/parameters/{name}/bindings"),
                    "Parameter bindings must have exclusive, nonoverlapping property paths",
                ));
            }
            let target = entities
                .get(&binding.entity)
                .and_then(|entity| entity.components.get(&binding.component))
                .and_then(|component| component.pointer(&binding.path))
                .ok_or_else(|| {
                    failure(
                        "stale_prefab_binding",
                        format!("/parameters/{name}/bindings"),
                        "Bound entity, component or property no longer exists",
                    )
                })?;
            if !accepts_kind(parameter.kind, target) {
                return Err(failure(
                    "prefab_binding_type",
                    format!("/parameters/{name}/bindings"),
                    "Existing target does not match the declared parameter type",
                ));
            }
            bindings.push(binding);
            if bindings.len() > MAX_PREFAB_BINDINGS {
                return Err(failure(
                    "prefab_parameter_capacity",
                    "/parameters",
                    "At most 256 bindings are supported",
                ));
            }
            if include_defaults || arguments.contains_key(name) {
                overrides.push((
                    name.clone(),
                    PrefabOverride::SetProperty {
                        entity: binding.entity.clone(),
                        component: binding.component.clone(),
                        path: binding.path.clone(),
                        value: value.clone(),
                    },
                ));
            }
        }
    }
    Ok(overrides)
}

fn pointers_overlap(left: &str, right: &str) -> bool {
    left == right
        || left
            .strip_prefix(right)
            .is_some_and(|suffix| suffix.starts_with('/'))
        || right
            .strip_prefix(left)
            .is_some_and(|suffix| suffix.starts_with('/'))
}
