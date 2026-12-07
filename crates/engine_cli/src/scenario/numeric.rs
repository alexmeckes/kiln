//! `"numeric": "big"` assertions: `eq`, `lt`, `lte`, `gt` and `gte` compare
//! [`BigNum`] values, so magnitudes beyond the JSON wire contract stay exact.
//!
//! One operand rule serves both sides of a comparison. A string is read with
//! [`BigNum::parse_lenient`] (canonical text is a subset, so `"1.5e3"` equals
//! `"1500"`; an underflow flushes to zero). A non-negative JSON number is
//! converted like a UI token input: `from_u64` for integers that fit, `from_f64`
//! for the rest. Anything else is not a big number. Authors use strings above 2^53.
use super::{Assertion, Operator};
use crate::CliError;
use engine_core::numeric::BigNum;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// How an assertion compares its operands; absent means the plain JSON comparison.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NumericMode {
    Big,
}

/// The big number a string or non-negative JSON number stands for.
fn operand(value: &Value) -> Option<BigNum> {
    match value {
        Value::String(text) => BigNum::parse_lenient(text).ok(),
        Value::Number(number) => match number.as_u64() {
            Some(whole) => Some(BigNum::from_u64(whole)),
            None => BigNum::from_f64(number.as_f64()?).ok(),
        },
        _ => None,
    }
}

impl NumericMode {
    /// Request-time rules: an ordering or equality operator and a valid operand.
    pub(super) fn validate(self, assertion: &Assertion) -> Result<(), CliError> {
        let detail = json!({"path":assertion.path,"op":assertion.op,"numeric":self});
        if matches!(assertion.op, Operator::Exists | Operator::Contains) {
            return Err(CliError::new(
                "invalid_assertion",
                "numeric big assertions support eq, ne, lt, lte, gt and gte; exists and contains do not take numeric",
                detail,
            ));
        }
        if assertion.other.is_some() {
            return Ok(());
        }
        if assertion.value.as_ref().and_then(operand).is_none() {
            return Err(CliError::new(
                "invalid_assertion",
                "numeric big needs a value that is a string matching ^[0-9]+(\\.[0-9]+)?([eE][+-]?[0-9]+)?$ (at most 64 characters, within BigNum range) or a non-negative JSON number",
                detail,
            ));
        }
        Ok(())
    }

    /// Whether the value found at the pointer satisfies the assertion. A missing
    /// or non-big-number actual value never passes.
    pub(super) fn holds(self, actual: Option<&Value>, expected: &Value, op: &Operator) -> bool {
        let (Some(actual), Some(expected)) = (actual.and_then(operand), operand(expected)) else {
            return false;
        };
        match op {
            Operator::Eq => actual == expected,
            Operator::Ne => actual != expected,
            Operator::Lt => actual < expected,
            Operator::Lte => actual <= expected,
            Operator::Gt => actual > expected,
            Operator::Gte => actual >= expected,
            Operator::Exists | Operator::Contains => false,
        }
    }
}
