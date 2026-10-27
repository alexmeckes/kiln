//! Big-number integration: the `engine_numeric` re-export and the opt-in catalog entry.
//!
//! `BigNum` itself lives in the leaf crate so pure game-rule crates can use it
//! without the engine; applications reach it here as `engine_core::numeric::BigNum`.
//! The type is carried as canonical text (`docs/big-numbers.md`), so a resource or
//! component field of type `BigNum` already passes `validate_wire_numbers`, snapshots
//! as its canonical string and rejects non-canonical text on restore. Binding tokens
//! (`engine_features`) and scenario assertions (`engine_cli`) work without
//! [`EngineBuilder::enable_big_numbers`]; the call only makes the catalog list the type.

use crate::{EngineBuilder, Registry};
pub use engine_numeric::{BigNum, Notation, NumError};
use serde_json::{Value, json};

/// The catalog and schema name of [`BigNum`].
pub const BIGNUM_TYPE: &str = "engine.bignum@1";

impl EngineBuilder {
    /// Declares that this application stores [`BigNum`] values, so the catalog
    /// lists the type under `numeric_types`. Idempotent.
    ///
    /// The entry changes the catalog hash, which binds checkpoints, so an
    /// application that never calls this keeps its historical catalog byte for
    /// byte (the same opt-in rule as extensions). Tokens and scenario assertions
    /// do not depend on it.
    pub fn enable_big_numbers(&mut self) -> &mut Self {
        self.registry.big_numbers = true;
        self
    }
}

pub(crate) fn include_catalog(registry: &Registry, catalog: &mut Value) {
    // Preserve historical catalogs for applications that do not store big numbers.
    if registry.big_numbers {
        catalog["numeric_types"] = json!({BIGNUM_TYPE: {
            "description": "Non-negative decimal big number (18-digit significand, i64 exponent, half-even). Carried as canonical text; Rust type engine_core::numeric::BigNum.",
            "schema": serde_json::from_str::<Value>(BigNum::JSON_SCHEMA)
                .expect("BigNum::JSON_SCHEMA is valid JSON"),
            "ui_tokens": ["{value:big}", "{value:big.N}", "{value:sci.N}", "{value:eng.N}", "{value:letters.N}"],
            "assertion": {"numeric": "big", "ops": ["eq", "lt", "lte", "gt", "gte"]}
        }});
    }
}
