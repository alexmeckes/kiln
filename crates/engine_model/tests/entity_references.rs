use engine_model::{ComponentRegistry, EntityDef, EntityReference};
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

#[test]
fn retain_on_delete_is_explicit_and_never_removes_declared_edges() {
    for policy in [
        None,
        Some(json!(false)),
        Some(json!("true")),
        Some(json!(1)),
        Some(Value::Null),
        Some(json!({"enabled":true})),
        Some(json!(true)),
    ] {
        let allowed = policy.as_ref() == Some(&json!(true));
        let mut descriptor = json!({"entity_references":["/bindings/*/target"]});
        if let Some(policy) = policy {
            descriptor["retain_entity_references_on_delete"] = policy;
        }
        let mut registry = ComponentRegistry::new();
        registry
            .register_raw("test.refs@1", descriptor, |_, _| vec![])
            .unwrap();
        let entity = EntityDef {
            label: "Retained binding".into(),
            parent: None,
            components: BTreeMap::from([(
                "test.refs@1".into(),
                json!({"bindings":[{"target":"A"},{"target":"B"}]}),
            )]),
        };
        let references = registry.entity_references(&entity).unwrap();
        assert_eq!(
            references.len(),
            2,
            "Deletion policy must preserve wildcard reference enumeration/remapping"
        );
        assert_eq!(references[0].pointer, "/bindings/0/target");
        assert_eq!(references[1].entity_id, "B");
        for reference in references {
            assert_eq!(
                registry.retain_entity_reference_on_delete(&reference),
                allowed
            );
        }
        assert!(
            !registry.retain_entity_reference_on_delete(&EntityReference {
                component: "test.unregistered@1".into(),
                pointer: "/target".into(),
                entity_id: "A".into(),
            })
        );
    }
}
