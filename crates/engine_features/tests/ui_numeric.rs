use engine_core::numeric::BigNum;
use engine_features::{UiBinding, UiElement, resolve_ui_text, validate_ui};
use serde_json::{Value, json};

fn element(format: &str) -> UiElement {
    UiElement {
        binding: Some(UiBinding {
            resource: "test.wallet@1".into(),
            pointer: "/gold".into(),
            format: format.into(),
        }),
        ..Default::default()
    }
}

fn text(format: &str, gold: Value) -> Result<String, String> {
    resolve_ui_text(&element(format), Some(&json!({ "gold": gold })))
}

#[test]
fn big_tokens_format_the_documented_examples() {
    let max = BigNum::MAX.to_canonical();
    let table = [
        (json!("1500"), "{value:big}", "1.5K"),
        (json!(1500), "{value:big}", "1.5K"),
        (json!(999.99), "{value:big}", "999"),
        (json!(0.5), "{value:big}", "0.5"),
        (json!("1e-7"), "{value:big}", "0"),
        (json!("123456"), "{value:big.1}", "123K"),
        (json!("1e36"), "{value:big}", "1aa"),
        (json!("1.23456e2061"), "{value:big.2}", "1.2zz"),
        (json!("1.23456e2064"), "{value:big}", "1.23e2064"),
        (json!("1.23456e45"), "{value:sci.3}", "1.23e45"),
        (json!("1.23456e46"), "{value:eng.3}", "12.3e45"),
        (json!("1500"), "{value:letters.3}", "1.5aa"),
        (json!(max), "{value:big}", "9.99e9007199254740991"),
    ];
    for (gold, format, expected) in table {
        assert_eq!(
            text(format, gold.clone()).unwrap(),
            expected,
            "{gold} {format}"
        );
    }
}

#[test]
fn malformed_big_tokens_are_rejected_by_validation() {
    for format in [
        "{value:sci}",
        "{value:eng}",
        "{value:letters}",
        "{value:big.}",
        "{value:big.0}",
        "{value:big.7}",
        "{value:big.12}",
        "{value:sci.0}",
        "{value:bigx}",
        "{value:Big}",
    ] {
        assert!(validate_ui(&element(format)).is_err(), "{format}");
    }
    for format in [
        "{value:big}",
        "{value:big.6}",
        "{value:sci.1}",
        "{value:eng.2}",
        "{value:letters.4}",
    ] {
        validate_ui(&element(format)).unwrap();
    }
}

#[test]
fn inputs_that_are_not_big_numbers_fail_like_precision_tokens() {
    for gold in [
        json!(-1),
        json!(-0.5),
        Value::Null,
        json!(true),
        json!("1.50e1"),
        json!("abc"),
        json!([1]),
        json!({"a": 1}),
    ] {
        assert!(text("{value:big}", gold.clone()).is_err(), "{gold}");
    }
}

#[test]
fn big_and_plain_tokens_mix_in_one_format() {
    assert_eq!(
        text("{value:.2} = {value:big} ({value})", json!(1500)).unwrap(),
        "1500.00 = 1.5K (1500)"
    );
}
