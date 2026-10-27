//! Invariants the oracle vectors cannot state: the canonical round trip, order
//! agreeing with value, and `Hash` agreeing with `Eq`.
use engine_numeric::BigNum;
use std::collections::HashSet;

struct XorShift(u64);

impl XorShift {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// A seeded value: an 18-digit significand at an exponent in [-60, 60], or zero.
    fn big(&mut self) -> BigNum {
        if self.next().is_multiple_of(50) {
            return BigNum::ZERO;
        }
        let sig = 100_000_000_000_000_000 + self.next() % 900_000_000_000_000_000;
        let exp = (self.next() % 121) as i64 - 60;
        BigNum::parse_lenient(&format!("{sig}e{}", exp - 17)).expect("valid text")
    }
}

#[test]
fn canonical_text_round_trips() {
    let mut rng = XorShift(0x9E37_79B9_7F4A_7C15);
    for _ in 0..20_000 {
        let x = rng.big();
        let text = x.to_canonical();
        assert!(text.len() <= 40, "{text}");
        assert_eq!(BigNum::parse_lenient(&text), Ok(x), "{text}");
        let json = serde_json::to_string(&x).expect("serialize");
        assert_eq!(json, format!("\"{text}\""));
        assert_eq!(
            serde_json::from_str::<BigNum>(&json).expect("round trip"),
            x
        );
    }
    let longest = BigNum::parse_lenient("1.23456789012345678e-9007199254740991").expect("in range");
    assert_eq!(longest.to_canonical().len(), 37);
}

#[test]
fn schema_is_valid_json_with_the_documented_fields() {
    let schema: serde_json::Value = serde_json::from_str(BigNum::JSON_SCHEMA).expect("json");
    assert_eq!(schema["type"], "string");
    assert_eq!(schema["maxLength"], 40);
    assert_eq!(schema["x-engine-type"], "engine.bignum@1");
    assert_eq!(
        schema["pattern"],
        r"^(0|[1-9][0-9]{0,17}|[1-9](\.[0-9]{0,16}[1-9])?e(0|-?[1-9][0-9]{0,15}))$"
    );
}

#[test]
fn order_agrees_with_value() {
    let mut rng = XorShift(0xD1B5_4A32_D192_ED03);
    for _ in 0..20_000 {
        let (a, b) = (rng.big(), rng.big());
        match a.cmp(&b) {
            std::cmp::Ordering::Less => {
                assert_eq!(a.checked_sub(b), None, "{a} < {b}");
                assert!(a.to_f64() <= b.to_f64());
            }
            std::cmp::Ordering::Equal => {
                assert_eq!(a, b);
                assert_eq!(a.checked_sub(b), Some(BigNum::ZERO));
            }
            std::cmp::Ordering::Greater => {
                assert!(a.checked_sub(b).is_some_and(|d| !d.is_zero()), "{a} > {b}");
                assert!(a.to_f64() >= b.to_f64());
            }
        }
        assert_eq!(a.min(b).max(a.max(b)), a.max(b));
    }
}

#[test]
fn hash_agrees_with_eq() {
    let fifteen_hundred = [
        BigNum::from_u64(1500),
        BigNum::parse_lenient("1.5e3").unwrap(),
        BigNum::parse_lenient("15e2").unwrap(),
        BigNum::parse_lenient("0001500.000").unwrap(),
        BigNum::from_u64(3)
            .checked_mul(BigNum::from_u64(500))
            .unwrap(),
        BigNum::from_u64(3000)
            .checked_div(BigNum::from_u64(2))
            .unwrap(),
        BigNum::from_u64(1000)
            .checked_add(BigNum::from_u64(500))
            .unwrap(),
        BigNum::from_u64(2000)
            .checked_sub(BigNum::from_u64(500))
            .unwrap(),
    ];
    let set: HashSet<BigNum> = fifteen_hundred.into_iter().collect();
    assert_eq!(set.len(), 1);
    let distinct: HashSet<BigNum> = [0u64, 1, 10, 15, 150, 1500, 15_000]
        .map(BigNum::from_u64)
        .into();
    assert_eq!(distinct.len(), 7);
}
