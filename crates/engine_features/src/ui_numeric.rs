//! Big-number binding tokens: `{value:big}`, `{value:big.N}`, `{value:sci.N}`,
//! `{value:eng.N}` and `{value:letters.N}` with `N` a single digit from 1 to 6.
//!
//! Output is exactly [`BigNum::display`], which uses integer arithmetic only, so
//! native and Wasm text are identical by construction (UI text is checkpointed
//! state). Inputs follow `docs/big-numbers.md`: a canonical BigNum string, a JSON
//! integer that fits a `u64`, or any other non-negative finite JSON number.
use engine_core::numeric::{BigNum, Notation};
use serde_json::Value;

/// A parsed big-number token: the notation and the significant-digit count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BigFormat {
    notation: Notation,
    digits: u8,
}

impl BigFormat {
    /// Parse the text between `{value:` and `}`. Only `big` has a default digit
    /// count (3); every other spelling needs `.N` with `N` in `1..=6`.
    pub(crate) fn parse(spec: &str) -> Option<BigFormat> {
        if spec == "big" {
            return Some(BigFormat {
                notation: Notation::Suffix,
                digits: 3,
            });
        }
        let (name, digits) = spec.split_once('.')?;
        let notation = match name {
            "big" => Notation::Suffix,
            "sci" => Notation::Scientific,
            "eng" => Notation::Engineering,
            "letters" => Notation::Letters,
            _ => return None,
        };
        match digits.as_bytes() {
            [digit @ b'1'..=b'6'] => Some(BigFormat {
                notation,
                digits: digit - b'0',
            }),
            _ => None,
        }
    }

    /// Format a bound JSON value; anything that is not a valid BigNum input is an error.
    pub(crate) fn format(self, value: &Value) -> Result<String, String> {
        Ok(operand(value)?.display(self.notation, self.digits))
    }
}

/// The BigNum a bound value stands for. The serde rule for strings (lenient
/// parse, then reject unless it equals its canonical spelling), `from_u64` for
/// integers that fit and `from_f64` for the remaining non-negative numbers.
fn operand(value: &Value) -> Result<BigNum, String> {
    const REASON: &str =
        "UI big-number tokens need a canonical BigNum string or a non-negative number";
    match value {
        Value::String(text) => BigNum::parse_lenient(text)
            .ok()
            .filter(|parsed| parsed.to_canonical() == *text)
            .ok_or_else(|| REASON.to_string()),
        Value::Number(number) => match number.as_u64() {
            Some(whole) => Ok(BigNum::from_u64(whole)),
            None => BigNum::from_f64(number.as_f64().ok_or(REASON)?).map_err(|_| REASON.into()),
        },
        _ => Err(REASON.into()),
    }
}
