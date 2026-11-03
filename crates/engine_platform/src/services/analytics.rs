//! Emit-time analytics schema check and user property values.
use crate::manifest::{ParamType, PropertyType};
use crate::state::{Ctx, PlatformError};
use crate::wire::{Effect, MAX_INT, text_ok_chars};
use engine_numeric::BigNum;
use serde_json::Value;
use std::collections::BTreeMap;

/// Whether `value` is a legal value of an analytics parameter of type `ty`: `Bool` a
/// boolean, `Int` a JSON integer within ±(2^53 − 1), `Number` a finite number, `Enum` a
/// declared value, `Text` at most `max` characters without control characters, `Big`
/// canonical BigNum text.
fn param_fits(ty: &ParamType, value: &Value) -> bool {
    match (ty, value) {
        (ParamType::Bool, Value::Bool(_)) => true,
        (ParamType::Int, Value::Number(number)) => number
            .as_i64()
            .is_some_and(|value| value.unsigned_abs() <= MAX_INT),
        (ParamType::Number, Value::Number(number)) => number
            .as_f64()
            .is_some_and(|value| value.is_finite() && value.abs() <= MAX_INT as f64),
        (ParamType::Enum(values), Value::String(text)) => values.contains(text),
        (ParamType::Text { max }, Value::String(text)) => text_ok_chars(text, usize::from(*max)),
        (ParamType::Big, Value::String(text)) => {
            BigNum::parse_lenient(text).is_ok_and(|value| value.to_canonical() == *text)
        }
        _ => false,
    }
}

/// Schema check of an effect before it is logged. An analytics event must be declared, and
/// every parameter it carries must be declared for that event and fit its type (a declared
/// parameter the event omits is allowed). Everything else the foundation already checked.
pub fn check_effect(ctx: &Ctx, effect: &Effect) -> Result<(), PlatformError> {
    let Effect::AnalyticsEvent { name, params } = effect else {
        return Ok(());
    };
    let event = ctx
        .manifest
        .analytics
        .iter()
        .find(|event| &event.name == name)
        .ok_or(PlatformError::SchemaViolation)?;
    for (param, value) in params {
        let declared = event
            .params
            .iter()
            .find(|declared| &declared.name == param)
            .ok_or(PlatformError::SchemaViolation)?;
        if !param_fits(&declared.ty, value) {
            return Err(PlatformError::SchemaViolation);
        }
    }
    Ok(())
}

/// Per-declaration checks of user property values: `Enum` membership and the `Text`
/// maximum in characters.
pub fn check_user_properties(
    ctx: &Ctx,
    values: &BTreeMap<String, String>,
) -> Result<(), PlatformError> {
    for (name, value) in values {
        let declared = ctx
            .manifest
            .user_properties
            .iter()
            .find(|declared| &declared.name == name)
            .ok_or(PlatformError::UnknownKey)?;
        let fits = match &declared.ty {
            PropertyType::Enum(allowed) => allowed.contains(value),
            PropertyType::Text { max } => text_ok_chars(value, usize::from(*max)),
        };
        if !fits {
            return Err(PlatformError::SchemaViolation);
        }
    }
    Ok(())
}
