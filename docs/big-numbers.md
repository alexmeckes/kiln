# Big numbers

Status: **implemented** (designed 2026-10-26). `crates/engine_numeric` came from
PS-N1; the integration (`engine_core::numeric`, the UI tokens, scenario
assertions and discovery) from PS-N2. [Implementation status](implementation-status.md)
stays authoritative. Companion design: [platform services](platform-services.md).

The representation, arithmetic rules and canonical text below are **frozen as of
2026-10-26** so the first implementation can build against them while the
platform-services contract is reviewed; that review may tighten bounds or add
operations but not change the type or its text form.

JSON numeric transport faults any magnitude above 2^53 (`validate_wire_numbers`
in `crates/engine_core/src/lib.rs`; components are checked every tick, resources
at save time). Incremental and idle games routinely need values past 10^100.
This guide defines one generic, deterministic big-number type so that games,
UI bindings, scenario assertions and offline balance simulators agree on the same
arithmetic and the same canonical text.

## Where it lives

`crates/engine_numeric` is a **leaf crate** whose only dependencies are `serde`
and `libm` (exact version pin). `engine_core` re-exports it as
`engine_core::numeric::BigNum` (with `NumError`, `Notation` and `BIGNUM_TYPE`, the
catalog name `engine.bignum@1`); `engine_features` and `engine_cli` use that
re-export. Pure game-rule crates and bot simulators can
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

Basic arithmetic uses round-to-nearest, ties-to-even with integer intermediates.
Powers compose rounded operations; transcendentals have the separate bounds below:

- `add` / `sub`: align when the exponent difference is at most 19 (`sig × 10^d ≤ 10^37`); beyond that the larger operand is already the exact rounded result. `checked_sub` returns `None` for a negative result; `saturating_sub` floors at zero.
- `mul`: 36-digit product, then renormalize.
- `div`: `sig_a × 10^18 / sig_b` when `sig_a ≥ sig_b` and `sig_a × 10^19 / sig_b` otherwise, so the quotient always has 19 digits (18 kept, one guard), with the remainder as a sticky bit.
- `powi(u32)`: square-and-multiply with rounding at each step; deterministic, rounding error can grow with `n`, not merely `log2(n)`. If all intermediates remain nonzero and in range, a conservative relative-error bound for `n >= 1` is `(n-1)u / (1-(n-1)u)`, with `u = 5e-18`. Each multiplication contributes at most `u`; squaring doubles the weight of preceding errors, giving at most `n-1` weighted factors. This is not a correctly rounded exact power. For example, `1.23456789012345678^1024` differs from the high-precision power by about 240 final-result ULP, rather than the previously stated 20.
- `x.pow_f64(1)` preserves the input exactly, `x.pow_f64(0)` returns one (including `0^0`), and `ONE.pow_f64(p)` returns one for finite `p`; nonfinite exponents remain errors.
- `log10`, `ln`, `exp10`, `pow_f64`, `root(n)`: **libm only**, bit-identical between native and Wasm. Accuracy: `log10` and `ln` (`f64` results) have absolute error at most `1e-15 · max(1, |result|)`; `exp10` and `root` have relative error at most `1e-15 · max(1, |log10 result|)`; `pow_f64` has relative error at most `1.5e-15 · max(1, |log10 result|)`, because `|p|` multiplies the error of `log10(x)`, which is largest just below 0.5 where `exp + log10(m)` cancels. The derivation is in the `engine_numeric` crate docs.
- `floor`, `ceil`, `round`, `to_u64_checked`, `Ord`, `Eq`, `Hash`, `min`, `max`.

Conversions: `from_u64` is exact below 10^18. `from_f64` goes through Rust's shortest round-trip `{:e}` formatting (implemented in `core`, deterministic) and rejects NaN, infinities and negatives. On an exact tie between the two neighbours of the shortest length, `{:e}` takes the upper one, not Python's even one: `0x42ec0e0bdf4d8014` is `246773234428928.625` and gives `2.4677323442892863e14`. `mul_f64(x) = mul(from_f64(x))`. `to_f64` parses the canonical text and saturates.

Authoritative code must use these paths, never `std` float transcendentals, consistent with the engine's pinned `libm` rule.

## Canonical text and schema

The serde form is a string with exactly one spelling per value:

- zero is `"0"`;
- an integer with `exp ∈ [0, 17]` uses plain digits (`"1500"`);
- everything else is `D[.DDD]e[-]N` with trailing zeros stripped and no `+` (`"1.25e1"`, `"2.5e-3"`, `"1e18"`).

Deserialization parses leniently, re-formats and rejects any non-canonical input, so `canonical_hash` equality equals value equality. `BigNum::parse_lenient` (≤ 64 characters, `^[0-9]+(\.[0-9]+)?([eE][+-]?[0-9]+)?$`) serves authoring and assertions.

JSON Schema: `{"type":"string","maxLength":40,"pattern":"…","x-engine-type":"engine.bignum@1"}`, listed in the catalog as `numeric_types` beside the existing integer-transport note. The entry appears only after `EngineBuilder::enable_big_numbers()`: an application that never calls it keeps its historical catalog and `catalog_hash` (which binds checkpoints). `numeric_types["engine.bignum@1"]` holds `description`, `schema`, `ui_tokens` and `assertion`, and discovery lists it as kind `numeric_type`. Tokens and assertions work without the call.

## Display

Display is presentation only and **floors**, so a player never sees an amount they cannot afford.

- Notations: `Suffix` (K M B T Qa Qi Sx Sp Oc No Dc, then letter pairs), `Letters` (aa, ab, …), `Scientific`, `Engineering`.
- UI binding tokens (`crates/engine_features/src/ui.rs`, grammar in `ui_numeric.rs`): `{value:big}` (suffix notation, 3 significant digits), `{value:big.N}`, `{value:sci.N}`, `{value:eng.N}`, `{value:letters.N}` with N a single digit 1..6. Only `big` has a default digit count; `{value:sci}` and the like are rejected. They accept canonical BigNum strings, JSON integers that fit a `u64` and other non-negative finite numbers; a negative number, a non-canonical string or any other JSON type is an error, like `{value:.N}` on a non-number. The text is `BigNum::display` exactly. UI text is checkpointed state, so token output must be identical in native and Wasm; display uses integer arithmetic only.
- The decimal separator is `.` in version 1; locale-aware formatting is an open question.

## Scenario assertions

Scenario assertions gain `"numeric": "big"` for `eq`, `lt`, `lte`, `gt` and `gte`, accepting canonical or lenient operands at a JSON pointer ([scenario feedback](scenario-feedback.md)). The `value` is a string read with `BigNum::parse_lenient` (underflow flushes to zero; overflow and malformed text are `invalid_assertion`) or a non-negative JSON number. The actual value at the pointer is read by the same rule and compared with `BigNum`'s ordering, so `"1.5e3"` equals `"1500"`; a missing or unparseable actual value fails the row. Above 2^53 authors use strings, because JSON numbers stay inside the wire contract. Result rows gain `"numeric":"big"`.

## Proof

- `scripts/bignum-oracle.py` uses Python's standard `decimal` module (precision 18, `ROUND_HALF_EVEN`) as an independent oracle and writes at least 20,000 vectors to `test-assets/bignum/vectors.json`, covering add, sub, mul, div, parse, format, rounding ties, alignment boundaries (d = 18, 19, 20), carry renormalization and exponent limits. Its `from_f64` model follows Rust's tie rule (committed tie vectors), and `pow_f64` has 400 vectors in each of five base regions held to the `1.5e-15` bound. `--stress N --stress-dir DIR` writes N `pow_f64` vectors per region (plus `log10` and `root` for every tenth base) to separate files that `verify_bignum.mjs --vectors FILE --no-bench` checks natively and in Wasm; it never touches the committed file.
- `crates/engine_numeric/examples/bignum_vectors.rs` with a `verify_bignum.mjs` driver checks native against wasm32 bit-for-bit, transcendentals included, following `crates/engine_core/examples/verify_progress.mjs`.
- Bench targets on a native release build: add/mul ≤ 60 ns, div ≤ 150 ns, pow ≤ 300 ns; Wasm within 4× native.

## Open questions

1. Locale-aware grouping and decimal separators in version 1 or later?
2. Is a signed variant needed by any consumer, or do separate add/sub calls suffice?
