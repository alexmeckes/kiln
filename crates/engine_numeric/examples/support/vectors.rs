//! Shared vector runner: vectors JSON in, results JSON out.
//!
//! Included with `#[path]` by `bignum_vectors` (native), `bignum_vectors_wasm`
//! (raw cdylib) and `tests/vectors.rs`, so every host runs the identical code.
//! The oracle (`scripts/bignum-oracle.py`) defines the encodings: BigNum values
//! are canonical strings, `f64` values are `0x` plus 16 hex digits of the bit
//! pattern, integers are decimal strings and errors are `overflow`,
//! `divide_by_zero`, `invalid` or `none`.
#![allow(dead_code)]

use engine_numeric::{BigNum, Notation, NumError};
use serde::Deserialize;

/// One oracle vector. Operand fields depend on `op`.
#[derive(Deserialize)]
pub struct Vector {
    pub op: String,
    pub a: Option<String>,
    pub b: Option<String>,
    #[serde(rename = "f64")]
    pub float_bits: Option<String>,
    pub n: Option<String>,
    #[serde(rename = "u64")]
    pub unsigned: Option<String>,
    pub s: Option<String>,
    pub notation: Option<String>,
    pub digits: Option<u8>,
    pub expect: String,
    pub tol: Option<f64>,
}

#[derive(Deserialize)]
struct Document {
    vectors: Vec<Vector>,
}

pub fn parse_vectors(bytes: &[u8]) -> Result<Vec<Vector>, String> {
    serde_json::from_slice::<Document>(bytes)
        .map(|document| document.vectors)
        .map_err(|e| format!("vectors file: {e}"))
}

fn error_name(e: NumError) -> &'static str {
    match e {
        NumError::Overflow => "overflow",
        NumError::DivideByZero => "divide_by_zero",
        NumError::Invalid => "invalid",
    }
}

fn big(r: Result<BigNum, NumError>) -> String {
    match r {
        Ok(v) => v.to_canonical(),
        Err(e) => error_name(e).to_string(),
    }
}

fn maybe(r: Option<BigNum>) -> String {
    r.map_or_else(|| "none".to_string(), BigNum::to_canonical)
}

fn hex(f: f64) -> String {
    format!("0x{:016x}", f.to_bits())
}

fn operand(field: &Option<String>, name: &str, op: &str) -> Result<BigNum, String> {
    let text = field
        .as_deref()
        .ok_or_else(|| format!("{op}: missing {name}"))?;
    BigNum::parse_lenient(text).map_err(|e| format!("{op}: {name} {text:?}: {e}"))
}

fn bits(field: &Option<String>, op: &str) -> Result<f64, String> {
    let text = field
        .as_deref()
        .ok_or_else(|| format!("{op}: missing f64"))?;
    text.strip_prefix("0x")
        .and_then(|digits| u64::from_str_radix(digits, 16).ok())
        .map(f64::from_bits)
        .ok_or_else(|| format!("{op}: bad f64 bits {text:?}"))
}

fn integer<T: std::str::FromStr>(
    field: &Option<String>,
    name: &str,
    op: &str,
) -> Result<T, String> {
    field
        .as_deref()
        .and_then(|text| text.parse().ok())
        .ok_or_else(|| format!("{op}: bad {name}"))
}

/// The implementation's answer for one vector, in the oracle's encoding.
pub fn result_for(v: &Vector) -> Result<String, String> {
    let op = v.op.as_str();
    let a = || operand(&v.a, "a", op);
    let b = || operand(&v.b, "b", op);
    Ok(match op {
        "checked_add" => big(a()?.checked_add(b()?)),
        "saturating_add" => a()?.saturating_add(b()?).to_canonical(),
        "checked_sub" => maybe(a()?.checked_sub(b()?)),
        "saturating_sub" => a()?.saturating_sub(b()?).to_canonical(),
        "checked_mul" => big(a()?.checked_mul(b()?)),
        "saturating_mul" => a()?.saturating_mul(b()?).to_canonical(),
        "mul_f64" => big(a()?.mul_f64(bits(&v.float_bits, op)?)),
        "checked_div" => big(a()?.checked_div(b()?)),
        "checked_powi" => big(a()?.checked_powi(integer(&v.n, "n", op)?)),
        "saturating_powi" => a()?.saturating_powi(integer(&v.n, "n", op)?).to_canonical(),
        "from_u64" => BigNum::from_u64(integer(&v.unsigned, "u64", op)?).to_canonical(),
        "from_f64" => big(BigNum::from_f64(bits(&v.float_bits, op)?)),
        "to_f64" => hex(a()?.to_f64()),
        "to_u64_checked" => a()?
            .to_u64_checked()
            .map_or_else(|| "none".to_string(), |x| x.to_string()),
        "parse_lenient" => big(BigNum::parse_lenient(
            v.s.as_deref().ok_or("parse_lenient: missing s")?,
        )),
        "deserialize" => {
            let text = v.s.as_deref().ok_or("deserialize: missing s")?;
            let json = serde_json::to_string(text).map_err(|e| e.to_string())?;
            serde_json::from_str::<BigNum>(&json)
                .map_or_else(|_| "invalid".to_string(), BigNum::to_canonical)
        }
        "floor" => a()?.floor().to_canonical(),
        "ceil" => a()?.ceil().to_canonical(),
        "round" => a()?.round().to_canonical(),
        "cmp" => match a()?.cmp(&b()?) {
            std::cmp::Ordering::Less => "lt",
            std::cmp::Ordering::Equal => "eq",
            std::cmp::Ordering::Greater => "gt",
        }
        .to_string(),
        "min" => a()?.min(b()?).to_canonical(),
        "max" => a()?.max(b()?).to_canonical(),
        "display" => {
            let notation = match v.notation.as_deref() {
                Some("suffix") => Notation::Suffix,
                Some("letters") => Notation::Letters,
                Some("scientific") => Notation::Scientific,
                Some("engineering") => Notation::Engineering,
                other => return Err(format!("display: bad notation {other:?}")),
            };
            a()?.display(notation, v.digits.ok_or("display: missing digits")?)
        }
        "log10" => a()?.log10().map_or_else(|| "none".to_string(), hex),
        "ln" => a()?.ln().map_or_else(|| "none".to_string(), hex),
        "exp10" => big(BigNum::exp10(bits(&v.float_bits, op)?)),
        "pow_f64" => big(a()?.pow_f64(bits(&v.float_bits, op)?)),
        "root" => big(a()?.root(integer(&v.n, "n", op)?)),
        other => return Err(format!("unknown op {other:?}")),
    })
}

/// Run every vector and build the results document (one result per line).
pub fn results_document(vectors: &[Vector]) -> Result<String, String> {
    let mut out = format!(
        "{{\"format\":\"engine.bignum-results@1\",\"count\":{},\n\"results\":[\n",
        vectors.len()
    );
    for (index, vector) in vectors.iter().enumerate() {
        let result = result_for(vector).map_err(|e| format!("vector {index}: {e}"))?;
        if index > 0 {
            out.push_str(",\n");
        }
        out.push_str(&serde_json::to_string(&result).map_err(|e| e.to_string())?);
    }
    out.push_str("\n]}\n");
    Ok(out)
}

// ---------------------------------------------------------------- checking

/// A decimal with its leading digit's exponent and up to 36 digits
/// (`mantissa × 10^(adjusted − 35)`), for exact tolerance checks.
struct Decimal36 {
    mantissa: u128,
    adjusted: i128,
}

fn decimal36(text: &str) -> Result<Decimal36, String> {
    let (mantissa_text, exponent) = match text.split_once('e') {
        Some((m, e)) => (m, e.parse::<i128>().map_err(|e| e.to_string())?),
        None => (text, 0),
    };
    let integer_digits = mantissa_text.find('.').unwrap_or(mantissa_text.len());
    let mut mantissa = 0u128;
    let mut taken = 0;
    for digit in mantissa_text.bytes().filter(u8::is_ascii_digit).take(36) {
        mantissa = mantissa * 10 + (digit - b'0') as u128;
        taken += 1;
    }
    for _ in taken..36 {
        mantissa *= 10;
    }
    Ok(Decimal36 {
        mantissa,
        adjusted: exponent + integer_digits as i128 - 1,
    })
}

/// Check one result against its vector. Exact vectors must match the text;
/// tolerance vectors return the observed error as a fraction of the allowed
/// error (at most 1.0 passes). Exact vectors return 0.0.
///
/// BigNum-valued tolerance results (`exp10`, `pow_f64`, `root`) are compared
/// exactly in `u128`. `f64`-valued ones (`log10`, `ln`) are compared in `f64`,
/// which can misjudge by about a tenth of the tolerance; `verify_bignum.mjs`
/// is the exact judge and reports the authoritative ratios.
pub fn check(v: &Vector, result: &str) -> Result<f64, String> {
    let Some(tol) = v.tol else {
        return if result == v.expect {
            Ok(0.0)
        } else {
            Err(format!("expected {:?}, got {result:?}", v.expect))
        };
    };
    if matches!(v.op.as_str(), "log10" | "ln") {
        let out = result
            .strip_prefix("0x")
            .and_then(|digits| u64::from_str_radix(digits, 16).ok())
            .map(f64::from_bits)
            .ok_or_else(|| format!("bad f64 result {result:?}"))?;
        let truth: f64 = v.expect.parse().map_err(|e| format!("{e}"))?;
        return Ok((out - truth).abs() / tol);
    }
    let (out, truth) = (decimal36(result)?, decimal36(&v.expect)?);
    // Bring both to the smaller leading exponent; 36 digits times 10 fit a u128.
    let (out_units, truth_units) = match out.adjusted - truth.adjusted {
        0 => (out.mantissa, truth.mantissa),
        1 => (out.mantissa * 10, truth.mantissa),
        -1 => (out.mantissa, truth.mantissa * 10),
        _ => return Ok(f64::INFINITY),
    };
    let diff = out_units.abs_diff(truth_units);
    Ok(diff as f64 / truth_units as f64 / tol)
}
