//! Field types that share one domain between Rust, serde and Kiln's catalog.
//! The wire representation stays a JSON scalar. No clamping or sentinel values.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Descriptor for one required, serde-compatible field.
pub trait FieldContract {
    fn field() -> Value;
}

macro_rules! float_domain {
    ($name:ident, $min:expr, $max:expr, $description:literal) => {
        #[doc = $description]
        #[derive(Clone, Copy, Debug, PartialEq, PartialOrd, Serialize, Deserialize)]
        #[serde(try_from = "f64", into = "f32")]
        pub struct $name(f32);

        impl $name {
            pub const MIN: f32 = $min;
            pub const MAX: f32 = $max;
            pub fn new(value: f32) -> Result<Self, &'static str> {
                if (Self::MIN..=Self::MAX).contains(&value) {
                    Ok(Self(value))
                } else {
                    Err($description)
                }
            }
            pub const fn get(self) -> f32 { self.0 }
        }
        impl TryFrom<f32> for $name {
            type Error = &'static str;
            fn try_from(value: f32) -> Result<Self, Self::Error> { Self::new(value) }
        }
        impl TryFrom<f64> for $name {
            type Error = &'static str;
            fn try_from(value: f64) -> Result<Self, Self::Error> {
                // Do not let narrowing round out-of-range inputs back to 0 or 1.
                // At the limits of f32, accept its own shortest JSON encoding.
                if (Self::MIN >= 0.0 && value < 0.0)
                    || (Self::MAX == 1.0 && value > 1.0)
                {
                    return Err($description);
                }
                Self::new(value as f32)
            }
        }
        impl From<$name> for f32 {
            fn from(value: $name) -> Self { value.0 }
        }
        impl FieldContract for $name {
            fn field() -> Value {
                json!({"type":"number","finite":true,"minimum":Self::MIN,"maximum":Self::MAX})
            }
        }
    };
}

float_domain!(FiniteF32, f32::MIN, f32::MAX, "Expected a finite f32");
float_domain!(
    NonNegativeF32,
    0.0,
    f32::MAX,
    "Expected a finite non-negative f32"
);
float_domain!(
    PositiveF32,
    f32::from_bits(1),
    f32::MAX,
    "Expected a finite positive f32"
);
float_domain!(UnitInterval, 0.0, 1.0, "Expected a finite number in [0, 1]");

/// An inclusive integer range, e.g. `BoundedU32<1, 600>` for a nonzero tick count.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "u32", into = "u32")]
pub struct BoundedU32<const MIN: u32, const MAX: u32>(u32);

impl<const MIN: u32, const MAX: u32> BoundedU32<MIN, MAX> {
    pub fn new(value: u32) -> Result<Self, String> {
        const {
            assert!(MIN <= MAX);
        }
        if (MIN..=MAX).contains(&value) {
            Ok(Self(value))
        } else {
            Err(format!("Expected an integer in [{MIN}, {MAX}]"))
        }
    }
    pub const fn get(self) -> u32 {
        self.0
    }
}
impl<const MIN: u32, const MAX: u32> TryFrom<u32> for BoundedU32<MIN, MAX> {
    type Error = String;
    fn try_from(value: u32) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}
impl<const MIN: u32, const MAX: u32> From<BoundedU32<MIN, MAX>> for u32 {
    fn from(value: BoundedU32<MIN, MAX>) -> Self {
        value.0
    }
}
impl<const MIN: u32, const MAX: u32> FieldContract for BoundedU32<MIN, MAX> {
    fn field() -> Value {
        const {
            assert!(MIN <= MAX);
        }
        json!({"type":"integer","minimum":MIN,"maximum":MAX})
    }
}
impl FieldContract for bool {
    fn field() -> Value {
        json!({"type":"boolean"})
    }
}
impl FieldContract for String {
    fn field() -> Value {
        json!({"type":"string"})
    }
}
impl FieldContract for u32 {
    fn field() -> Value {
        BoundedU32::<0, { u32::MAX }>::field()
    }
}
impl FieldContract for i32 {
    fn field() -> Value {
        json!({"type":"integer","minimum":i32::MIN,"maximum":i32::MAX})
    }
}

/// One source of truth for both standalone model validation and the live ECS.
pub trait ComponentContract: serde::de::DeserializeOwned + Serialize + 'static {
    const KIND: &'static str;
    fn descriptor() -> Value;
    fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

impl crate::ComponentRegistry {
    pub fn register_contract<T: ComponentContract>(&mut self) -> Result<(), String> {
        self.register::<T>(T::KIND, T::descriptor(), T::validate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_wire_values_cannot_bypass_domain_construction() {
        for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(FiniteF32::new(value).is_err());
            assert!(NonNegativeF32::new(value).is_err());
            assert!(PositiveF32::new(value).is_err());
            assert!(UnitInterval::new(value).is_err());
        }
        for raw in [
            "1.00000001",
            "-1e-48",
            "-1",
            "2",
            "null",
            "true",
            "{}",
            "1e80",
        ] {
            assert!(serde_json::from_str::<UnitInterval>(raw).is_err(), "{raw}");
        }
        for raw in ["-1", "-0.0", "0.0", "1e-48", "1e80"] {
            assert!(serde_json::from_str::<PositiveF32>(raw).is_err(), "{raw}");
        }
        for f in [f32::MIN, -0.0, 0.0, f32::from_bits(1), 0.2, 1.0, f32::MAX] {
            let value = FiniteF32::new(f).unwrap();
            let encoded = serde_json::to_string(&value).unwrap();
            assert_eq!(
                serde_json::from_str::<FiniteF32>(&encoded)
                    .unwrap()
                    .get()
                    .to_bits(),
                f.to_bits()
            );
        }
        type Count = BoundedU32<1, 3>;
        for raw in ["0", "4", "-1", "1.5", "null"] {
            assert!(serde_json::from_str::<Count>(raw).is_err());
        }
        assert_eq!(
            Count::field(),
            json!({"type":"integer","minimum":1,"maximum":3})
        );
        assert_eq!(serde_json::to_value(Count::new(3).unwrap()).unwrap(), 3);
        assert_eq!(serde_json::from_str::<Count>("1").unwrap().get(), 1);
    }
}
