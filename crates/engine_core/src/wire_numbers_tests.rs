use super::*;
use serde::ser::{Error as _, SerializeMap, SerializeStruct};
use serde::{Deserialize, Serialize, Serializer};

const WIRE_ERROR: &str =
    "Integer exceeds JavaScript safe range; use a decimal-string serde adapter";

#[test]
fn wire_numbers_safe_integer_boundaries_and_float_neighbors_retain_limits() {
    const SAFE: u64 = 9_007_199_254_740_991;
    for integer in [0, 1, SAFE - 1, SAFE, SAFE + 1, SAFE + 2, u64::MAX] {
        let positive = Value::from(integer);
        assert_eq!(validate_wire_numbers(&positive).is_ok(), integer <= SAFE);
    }
    for integer in [
        i64::MIN,
        -(SAFE as i64) - 2,
        -(SAFE as i64) - 1,
        -(SAFE as i64),
        -(SAFE as i64) + 1,
        -1,
        0,
        i64::MAX,
    ] {
        let negative = Value::from(integer);
        assert_eq!(
            validate_wire_numbers(&negative).is_ok(),
            integer.unsigned_abs() <= SAFE
        );
    }
    let boundary = SAFE as f64;
    for bits in [
        0,
        1,
        0x8000_0000_0000_0000,
        0x8000_0000_0000_0001,
        boundary.to_bits() - 1,
        boundary.to_bits(),
        boundary.to_bits() + 1,
        (-boundary).to_bits() - 1,
        (-boundary).to_bits(),
        (-boundary).to_bits() + 1,
        f64::MAX.to_bits(),
        (-f64::MAX).to_bits(),
    ] {
        let number = f64::from_bits(bits);
        let value = Value::from(number);
        assert_eq!(
            validate_wire_numbers(&value).is_ok(),
            number.abs() <= boundary
        );
        assert_eq!(
            value.as_f64().unwrap().to_bits(),
            bits,
            "wire checking must not normalize a value"
        );
    }
}

#[test]
fn wire_numbers_nested_values_and_non_numeric_data_retain_limits() {
    let safe = json!({"a":[null,true,"9007199254740992",{"n":9007199254740991_u64}],"z":-0.});
    assert_eq!(validate_wire_numbers(&safe), Ok(()));
    for unsafe_number in [
        json!(u64::MAX),
        json!(i64::MIN),
        json!(9007199254740992_f64),
    ] {
        for value in [
            json!([safe.clone(), [unsafe_number.clone()]]),
            json!({"a":safe.clone(),"z":{"nested":[unsafe_number.clone()]}}),
            json!({"a":unsafe_number.clone(),"z":[unsafe_number.clone()]}),
        ] {
            assert_eq!(validate_wire_numbers(&value), Err(WIRE_ERROR.into()));
        }
    }
}

struct DuplicateAndNumericKeys;
impl Serialize for DuplicateAndNumericKeys {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(3))?;
        map.serialize_entry("overwritten", &u64::MAX)?;
        map.serialize_entry("overwritten", &0_u64)?;
        map.serialize_entry(&u64::MAX, &f64::NAN)?;
        map.end()
    }
}

#[test]
fn wire_numbers_inspect_completed_json_after_custom_key_and_value_serialization() {
    let value = serde_json::to_value(DuplicateAndNumericKeys).unwrap();
    assert_eq!(value, json!({"overwritten":0,"18446744073709551615":null}));
    assert_eq!(validate_wire_numbers(&value), Ok(()));
    for number in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let value = serde_json::to_value(number).unwrap();
        assert_eq!(value, Value::Null);
        assert_eq!(validate_wire_numbers(&value), Ok(()));
    }
}

thread_local! {
    static CODECS: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[derive(Component, Clone, Deserialize)]
struct NumericCodec<const N: u8> {
    wide: u64,
    fail: bool,
}

impl<const N: u8> Serialize for NumericCodec<N> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        CODECS.with(|calls| calls.borrow_mut().push(N));
        let mut state = serializer.serialize_struct("NumericCodec", 2)?;
        state.serialize_field("wide", &self.wide)?;
        if self.fail {
            return Err(S::Error::custom(format!("codec-after-number-{N}")));
        }
        state.serialize_field("fail", &self.fail)?;
        state.end()
    }
}

#[test]
fn wire_numbers_preserve_codec_failure_precedence_and_callback_order() {
    const ENTITY: &str = "bc100000-0000-4000-8000-000000000001";
    let mut builder = EngineBuilder::new();
    builder
        .register_component::<NumericCodec<2>>("test.z@1", json!({}), |_| Ok(()))
        .unwrap();
    builder
        .register_component::<NumericCodec<1>>("test.a@1", json!({}), |_| Ok(()))
        .unwrap();
    builder
        .add_startup_system(SystemDescriptor::new("test.wire_order"), |world, _| {
            world.insert(
                ENTITY,
                NumericCodec::<1> {
                    wide: 0,
                    fail: false,
                },
            )?;
            world.insert(
                ENTITY,
                NumericCodec::<2> {
                    wide: 0,
                    fail: false,
                },
            )?;
            world.get_mut::<NumericCodec<1>>(ENTITY).unwrap().wide = u64::MAX;
            world.get_mut::<NumericCodec<1>>(ENTITY).unwrap().fail = true;
            world.get_mut::<NumericCodec<2>>(ENTITY).unwrap().wide = u64::MAX;
            world.get_mut::<NumericCodec<2>>(ENTITY).unwrap().fail = true;

            let observe = |world: &EngineWorld, expected: &str, callbacks: &[u8]| {
                CODECS.with(|calls| calls.borrow_mut().clear());
                assert_eq!(world.scene().unwrap_err(), expected);
                CODECS.with(|calls| assert_eq!(&*calls.borrow(), callbacks));
            };
            // A complete serialization failure precedes any wire-number rejection
            // within that same component, including an earlier oversized field.
            observe(world, "codec-after-number-1", &[1]);
            world.get_mut::<NumericCodec<1>>(ENTITY).unwrap().fail = false;
            observe(world, &format!("Component test.a@1: {WIRE_ERROR}"), &[1]);
            world.get_mut::<NumericCodec<1>>(ENTITY).unwrap().wide = 0;
            observe(world, "codec-after-number-2", &[1, 2]);
            world.get_mut::<NumericCodec<2>>(ENTITY).unwrap().fail = false;
            observe(world, &format!("Component test.z@1: {WIRE_ERROR}"), &[1, 2]);
            world.get_mut::<NumericCodec<2>>(ENTITY).unwrap().wide = 0;
            CODECS.with(|calls| calls.borrow_mut().clear());
            world.scene()?;
            CODECS.with(|calls| assert_eq!(&*calls.borrow(), &[1, 2]));
            Ok(())
        })
        .unwrap();
    let source = Scene {
        schema_version: 1,
        id: "bc100000-0000-4000-8000-000000000000".into(),
        label: "Wire error precedence".into(),
        entities: BTreeMap::from([(
            ENTITY.into(),
            EntityDef {
                label: "Probe".into(),
                parent: None,
                components: BTreeMap::new(),
            },
        )]),
    };
    builder.build(source, 0).unwrap();
}
