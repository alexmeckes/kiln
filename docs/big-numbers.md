# Big numbers (design)

Status: **design, not implemented** (drafted 2026-10-26). No `engine_numeric`
crate exists yet; [implementation status](implementation-status.md) stays
authoritative. Companion design: [platform services](platform-services.md).

The representation, arithmetic rules and canonical text below are **frozen as of
2026-10-26** so the first implementation can build against them while the
platform-services contract is reviewed; that review may tighten bounds or add
operations but not change the type or its text form.

JSON numeric transport faults any magnitude above 2^53 (`validate_wire_numbers`
in `crates/engine_core/src/lib.rs`; components are checked every tick, resources
at save time). Incremental and idle games routinely need values past 10^100.
This guide proposes one generic, deterministic big-number type so that games,
UI bindings, scenario assertions and offline balance simulators agree on the same
arithmetic and the same canonical text.

## Where it lives

`crates/engine_numeric` is a **leaf crate** whose only dependencies are `serde`
and `libm` (exact version pin). `engine_core` re-exports it as
`engine_core::numeric::BigNum`. Pure game-rule crates and bot simulators can
depend on the leaf alone, without the engine, which keeps them portable and fast.
It contains no game rules.

## Representation

```rust
pub struct BigNum { sig: u64, exp: i64 }
```

- Value = `sig × 10^(exp − 17)` with `sig ∈ [10^17, 10^18)`: an 18-digit decimal significand. Zero is `sig = 0, exp = 0`.
- Non-negative only. Deltas are expressed as separate add/sub calls.
- `|exp| ≤ 9_007_199_254_740_991`. Results below the minimum flush to zero. Above the maximum, `checked_*` returns `Err(Overflow)` and `saturating_*` returns `BigNum::MAX`.

A decimal significand was chosen over an `f64` mantissa with an integer exponent because integers below 10^18 are exact, canonical text is unique and round-trips without float formatting, and rounding is defined by integer arithmetic rather than by platform float behavior. The cost is a few tens of nanoseconds per operation.

## Arithmetic

All operations are correctly rounded with ties-to-even, using `u128` intermediates:

- `add` / `sub`: align when the exponent difference is at most 19 (`sig × 10^d ≤ 10^37`); beyond that the larger operand is already the exact rounded result. `checked_sub` returns `None` for a negative result; `saturating_sub` floors at zero.
- `mul`: 36-digit product, then renormalize.
- `div`: `sig_a × 10^18 / sig_b` with the remainder as a sticky bit.
- `powi(u32)`: square-and-multiply with rounding at each step; deterministic, error at most `2·log2(n)` units in the last place.
- `log10`, `ln`, `exp10`, `pow_f64`, `root(n)`: **libm only**, bit-identical between native and Wasm, relative accuracy about `1e-15 · max(1, |log10 result|)`.
- `floor`, `ceil`, `round`, `to_u64_checked`, `Ord`, `Eq`, `Hash`, `min`, `max`.

Conversions: `from_u64` is exact below 10^18. `from_f64` goes through Rust's shortest round-trip `{:e}` formatting (implemented in `core`, deterministic) and rejects NaN, infinities and negatives. `mul_f64(x) = mul(from_f64(x))`. `to_f64` parses the canonical text and saturates.

Authoritative code must use these paths, never `std` float transcendentals, consistent with the engine's pinned `libm` rule.

## Canonical text and schema

The serde form is a string with exactly one spelling per value:

- zero is `"0"`;
- an integer with `exp ∈ [0, 17]` uses plain digits (`"1500"`);
- everything else is `D[.DDD]e[-]N` with trailing zeros stripped and no `+` (`"1.25e1"`, `"2.5e-3"`, `"1e18"`).

Deserialization parses leniently, re-formats and rejects any non-canonical input, so `canonical_hash` equality equals value equality. `BigNum::parse_lenient` (≤ 64 characters, `^[0-9]+(\.[0-9]+)?([eE][+-]?[0-9]+)?$`) serves authoring and assertions.

JSON Schema: `{"type":"string","maxLength":40,"pattern":"…","x-engine-type":"engine.bignum@1"}`, listed in the catalog as `numeric_types` beside the existing integer-transport note.

## Display

Display is presentation only and **floors**, so a player never sees an amount they cannot afford.

- Notations: `Suffix` (K M B T Qa Qi Sx Sp Oc No Dc, then letter pairs), `Letters` (aa, ab, …), `Scientific`, `Engineering`.
- UI binding tokens in `crates/engine_features/src/ui.rs`: `{value:big}` (3 significant digits), `{value:big.N}`, `{value:sci.N}`, `{value:eng.N}`, `{value:letters.N}` with N = 1..6. They accept canonical BigNum strings or safe numbers. UI text is checkpointed state, so token output must be identical in native and Wasm.
- The decimal separator is `.` in version 1; locale-aware formatting is an open question.

## Scenario assertions

Scenario assertions gain `"numeric": "big"` for `eq`, `lt`, `lte`, `gt` and `gte`, accepting canonical or lenient operands at a JSON pointer ([scenario feedback](scenario-feedback.md)).

## Proof

- `scripts/bignum-oracle.py` uses Python's standard `decimal` module (precision 18, `ROUND_HALF_EVEN`) as an independent oracle and writes at least 20,000 vectors to `test-assets/bignum/vectors.json`, covering add, sub, mul, div, parse, format, rounding ties, alignment boundaries (d = 18, 19, 20), carry renormalization and exponent limits.
- `crates/engine_numeric/examples/bignum_vectors.rs` with a `verify_bignum.mjs` driver checks native against wasm32 bit-for-bit, transcendentals included, following `crates/engine_core/examples/verify_progress.mjs`.
- Bench targets on a native release build: add/mul ≤ 60 ns, div ≤ 150 ns, pow ≤ 300 ns; Wasm within 4× native.

## Open questions

1. Locale-aware grouping and decimal separators in version 1 or later?
2. Is a signed variant needed by any consumer, or do separate add/sub calls suffice?
