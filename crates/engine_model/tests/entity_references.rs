use engine_model::{ComponentRegistry, EntityDef};
use serde_json::{Value, json};
use std::collections::BTreeMap;
#[test]
fn wildcard_and_pointer_selectors_resolve_once_without_guessing_strings() {
    let mut r = ComponentRegistry::new();
    r.register_raw("test.refs@1",json!({"entity_references":["/bindings/*/id","/bindings/0/id","/map/*","/a~1b/~0key","/array","/missing"]}),|_,_|vec![]).unwrap();
    let e = EntityDef {
        label: "References".into(),
        parent: None,
        components: BTreeMap::from([(
            "test.refs@1".into(),
            json!({"bindings":[{"id":"A"},{"id":null}],"map":{"x":"B","y":null},"a/b":{"~key":"C"},"array":["D","E"],"history":"F"}),
        )]),
    };
    let refs = r.entity_references(&e).unwrap();
    assert_eq!(refs.len(), 5);
    assert_eq!(
        refs.iter()
            .map(|r| r.entity_id.as_str())
            .collect::<Vec<_>>(),
        vec!["D", "E", "C", "A", "B"]
    );
    assert_eq!(refs[2].pointer, "/a~1b/~0key");
    let mut invalid = e;
    invalid.components.get_mut("test.refs@1").unwrap()["bindings"] = json!(42);
    assert!(r.entity_references(&invalid).is_err());
}

#[test]
fn oversized_or_malformed_selectors_fail_with_bounded_diagnostics() {
    for selector in [json!(42), json!("not-a-pointer"), json!("/x".repeat(34))] {
        let mut r = ComponentRegistry::new();
        r.register_raw(
            "test.refs@1",
            json!({"entity_references":[selector]}),
            |_, _| vec![],
        )
        .unwrap();
        let e = EntityDef {
            label: "Refs".into(),
            parent: None,
            components: BTreeMap::from([("test.refs@1".into(), json!({"x":null}))]),
        };
        assert!(r.entity_references(&e).is_err());
    }
    let mut r = ComponentRegistry::new();
    r.register_raw(
        "test.refs@1",
        json!({"entity_references":["/x/*"]}),
        |_, _| vec![],
    )
    .unwrap();
    let e = EntityDef {
        label: "Refs".into(),
        parent: None,
        components: BTreeMap::from([("test.refs@1".into(), json!({"x":vec![Value::Null;65537]}))]),
    };
    assert!(r.entity_references(&e).is_err());
}
