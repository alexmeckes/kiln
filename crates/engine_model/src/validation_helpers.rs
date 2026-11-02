//! Shared component diagnostic construction for typed plugin schemas.
use crate::Diagnostic;
use serde_json::Value;

pub fn check_number(
    value: f64,
    min: f64,
    max: f64,
    path: std::fmt::Arguments<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    if !value.is_finite() || value < min || value > max {
        diagnostics.push(Diagnostic::new(
            "number_out_of_range",
            path.to_string(),
            format!("Expected a finite number in [{min}, {max}]."),
        ));
    }
}

pub fn check_integer(
    value: u32,
    min: u32,
    max: u32,
    path: std::fmt::Arguments<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    if value < min || value > max {
        diagnostics.push(Diagnostic::new(
            "integer_out_of_range",
            path.to_string(),
            format!("Expected an integer in [{min}, {max}]."),
        ));
    }
}

pub fn parse_component<T: serde::de::DeserializeOwned>(
    value: &Value,
    path: &str,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<T> {
    match T::deserialize(value) {
        Ok(component) => Some(component),
        Err(error) => {
            diagnostics.push(Diagnostic::new(
                "invalid_component",
                path,
                error.to_string(),
            ));
            None
        }
    }
}
