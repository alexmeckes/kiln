#[path = "../examples/support/canonical_hash_oracle.rs"]
mod oracle;
use engine_core::canonical_hash;
use serde::{
    Serialize, Serializer,
    ser::{Error as _, SerializeMap},
};
use serde_json::{Value, json};

#[test]
fn semantic_hash_matches_frozen_encoding_for_nested_objects_and_numbers() {
    for reverse in [false, true] {
        for count in [0, 1, 8, 64] {
            let value = oracle::nested_objects(count, reverse);
            assert_eq!(canonical_hash(&value), oracle::reference(&value));
        }
    }
    let mut seed = 0x1234_5678_9abc_def0_u64;
    for _ in 0..2048 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let number = f64::from_bits(seed);
        let value = json!({"z":[number, null, true], "a":{"é":"雪", "empty":{}, "list":[]}});
        assert_eq!(canonical_hash(&value), oracle::reference(&value));
    }
    for value in [
        json!(u64::MAX),
        json!(i64::MIN),
        json!(9_007_199_254_740_991_u64),
        json!(-0.),
    ] {
        assert_eq!(canonical_hash(&value), oracle::reference(&value));
    }
    assert_eq!(canonical_hash(&json!(1)), canonical_hash(&json!(1.0)));
    assert_eq!(canonical_hash(&json!(-0.)), canonical_hash(&json!(0)));
}

struct OrderedMap {
    fail: bool,
}
impl Serialize for OrderedMap {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(4))?;
        map.serialize_entry("z", &u64::MAX)?;
        map.serialize_entry("a", &f64::NAN)?;
        map.serialize_entry("z", &1)?;
        map.serialize_entry(&42, &"numeric key")?;
        if self.fail {
            return Err(S::Error::custom("serializer failure wins"));
        }
        map.end()
    }
}

#[test]
fn semantic_hash_preserves_custom_serializer_completion_and_errors() {
    for fail in [false, true] {
        let value = OrderedMap { fail };
        assert_eq!(canonical_hash(&value), oracle::reference(&value));
    }
    assert_eq!(
        canonical_hash(&OrderedMap { fail: false }),
        canonical_hash(&json!({"z":1,"a":null,"42":"numeric key"}))
    );
    assert_eq!(
        canonical_hash(&OrderedMap { fail: true }).unwrap_err(),
        "serializer failure wins"
    );
}

#[test]
fn semantic_hash_ignores_insertion_order_without_mutating_input() {
    let forward = oracle::nested_objects(8, false);
    let reverse = oracle::nested_objects(8, true);
    let before = serde_json::to_vec(&reverse).unwrap();
    assert_eq!(canonical_hash(&forward), canonical_hash(&reverse));
    assert_eq!(serde_json::to_vec(&reverse).unwrap(), before);
    assert_ne!(
        canonical_hash(&Value::String("1".into())),
        canonical_hash(&json!(1))
    );
}

#[test]
fn misplaced_last_key_preserves_nested_values_and_duplicate_error_order() {
    struct Entries<'a>(&'a [(&'a str, Value)]);
    impl Serialize for Entries<'_> {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut map = serializer.serialize_map(Some(self.0.len()))?;
            for (key, value) in self.0 {
                map.serialize_entry(key, value)?;
            }
            map.end()
        }
    }

    #[derive(Serialize)]
    struct Parent<'a> {
        first: bool,
        third: Entries<'a>,
        second: Entries<'a>,
    }

    let prefix = [
        ("b", json!([1, 2])),
        ("d", json!("λ")),
        ("雪", json!(false)),
    ];
    // Exercise every unique insertion point, including a long value moved
    // across nested siblings. Count and offsets must also hold in a parent.
    for key in ["", "a", "c", "e", "雲", "🪐"] {
        let mut entries = prefix.to_vec();
        entries.push((key, oracle::nested_objects(3, true)));
        let nested = Parent {
            first: true,
            third: Entries(&entries),
            second: Entries(&entries),
        };
        assert_eq!(canonical_hash(&nested), oracle::reference(&nested));
    }
    let mut unsafe_tail = prefix.to_vec();
    unsafe_tail.push(("c", json!(u64::MAX)));
    let input = Entries(&unsafe_tail);
    assert!(canonical_hash(&input).is_err());
    assert_eq!(canonical_hash(&input), oracle::reference(&input));

    for (index, (key, _)) in prefix.iter().enumerate() {
        for unsafe_last in [false, true] {
            let mut entries = prefix.to_vec();
            if !unsafe_last {
                entries[index].1 = json!(u64::MAX);
            }
            entries.push((
                key,
                if unsafe_last {
                    json!(u64::MAX)
                } else {
                    json!(null)
                },
            ));
            let input = Entries(&entries);
            let expected = oracle::reference(&input);
            assert_eq!(expected.is_err(), unsafe_last);
            assert_eq!(canonical_hash(&input), expected);
        }
    }
}
