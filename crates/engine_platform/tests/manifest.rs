//! Manifest validation: worst-case facts, the `engine_` refusal, patterns and counts.
mod support;
use engine_platform::manifest::*;
use engine_platform::wire::{AdFormat, ConfigSource, Envelope, RemoteConfigSnapshot};
use support::lanes::{Shape, fixture_manifest, shaped_manifest};

/// A manifest shaped like HK-00 section 10.1, with generic names.
fn hk_shape() -> Shape {
    Shape {
        products: 30,
        placements: 9,
        config_keys: 46,
        experiments: 3,
        events: 45,
        params: 25,
        properties: 12,
        channels: 4,
        urls: 3,
    }
}

type Edit = Box<dyn Fn(&mut PlatformManifest)>;
type KeyEdit = Box<dyn Fn(&mut PlatformManifest, String)>;

fn registers(manifest: PlatformManifest) -> Result<(), String> {
    let mut builder = engine_core::EngineBuilder::new();
    engine_platform::install(&mut builder, manifest)
}

#[test]
fn worst_case_facts_fit_envelope() {
    let hk = shaped_manifest(hk_shape());
    for (fact, size) in hk.worst_case_fact_sizes() {
        assert!(size <= 16 * 1024, "{fact} worst case {size}");
        assert!(size > 100, "{fact} worst case {size} looks unmeasured");
    }
    // The measurement is the real encoding: one more product only grows it.
    let more = shaped_manifest(Shape {
        products: 31,
        ..hk_shape()
    });
    for ((_, small), (_, large)) in hk
        .worst_case_fact_sizes()
        .iter()
        .zip(more.worst_case_fact_sizes())
    {
        assert!(large >= *small);
    }

    // 64 products with 48-byte keys cannot be delivered as one entitlements fact.
    let mut huge = fixture_manifest();
    huge.products = (0..64)
        .map(|n| Product {
            key: format!("{:0>46}", n).replacen('0', "p", 1),
            kind: ProductKind::NonConsumable,
            max_quantity: 1,
        })
        .collect();
    let error = registers(huge).unwrap_err();
    assert!(
        error.contains("purchases.entitlements") || error.contains("purchases.catalog"),
        "{error}"
    );
    assert!(error.contains("bytes"), "{error}");

    // 128 config keys with maximal text overflow the snapshot, and the error names it.
    let mut config = fixture_manifest();
    config.remote_config = (0..128)
        .map(|n| ConfigKey {
            key: format!("text_{n:03}"),
            ty: ConfigType::Text {
                max_len: 256,
                allowed: None,
            },
            default: ConfigValue::Text(String::new()),
        })
        .collect();
    let error = registers(config).unwrap_err();
    assert!(error.contains("remote_config.snapshot"), "{error}");
}

/// EI-327: an experiment's worst variant is the one with the longest JSON encoding, not the
/// most bytes. 47 quotes encode to 96 bytes; 48 letters encode to 50.
#[test]
fn worst_case_snapshot_counts_escaped_variants() {
    let quoted = "\"".repeat(47);
    let mut manifest = fixture_manifest();
    manifest.remote_config.clear();
    manifest.experiments = vec![Experiment {
        key: "quoted".into(),
        variants: vec!["a".repeat(48), quoted.clone()],
        default: "a".repeat(48),
    }];
    manifest
        .validate()
        .expect("quoted variants are in the declared space");

    // The largest snapshot a host can send using only declared values.
    let snapshot = RemoteConfigSnapshot {
        revision: "\"".repeat(64),
        fetched_utc_ms: (1 << 53) - 1,
        source: ConfigSource::Network,
        values: Default::default(),
        experiments: [("quoted".to_owned(), quoted)].into(),
    };
    let envelope = Envelope {
        v: 1,
        session: uuid::Uuid::nil(),
        kind: "remote_config.snapshot".into(),
        instance: None,
        seq: None,
        data: serde_json::to_value(snapshot).unwrap(),
    };
    let encoded = serde_json::to_vec(&envelope).unwrap().len();
    let (fact, worst) = manifest.worst_case_fact_sizes()[0];
    assert_eq!(fact, "remote_config.snapshot");
    assert!(
        worst >= encoded,
        "worst case {worst} < in-space snapshot {encoded}"
    );
}

#[test]
fn engine_prefix_refused() {
    let cases: Vec<(&str, Edit)> = vec![
        (
            "product",
            Box::new(|m| m.products[0].key = "engine_remove".into()),
        ),
        (
            "placement",
            Box::new(|m| m.placements[0].key = "engine_feast".into()),
        ),
        (
            "config",
            Box::new(|m| m.remote_config[0].key = "engine_min_build".into()),
        ),
        (
            "experiment",
            Box::new(|m| m.experiments[0].key = "engine_exp".into()),
        ),
        (
            "event",
            Box::new(|m| m.analytics[0].name = "engine_platform_receipt".into()),
        ),
        (
            "param",
            Box::new(|m| m.analytics[0].params[0].name = "engine_x".into()),
        ),
        (
            "property",
            Box::new(|m| m.user_properties[0].name = "engine_tier".into()),
        ),
        (
            "channel",
            Box::new(|m| m.notification_channels[0].key = "engine_main".into()),
        ),
        (
            "url",
            Box::new(|m| m.urls[0] = UrlKey("engine_terms".into())),
        ),
    ];
    assert!(registers(fixture_manifest()).is_ok());
    for (what, edit) in cases {
        let mut manifest = fixture_manifest();
        edit(&mut manifest);
        let error = registers(manifest).expect_err(what);
        assert!(error.contains("reserved for the engine"), "{what}: {error}");
    }
}

#[test]
fn name_patterns_and_counts() {
    // An HK-shaped manifest registers, and so does a manifest at every count bound.
    registers(shaped_manifest(hk_shape())).expect("HK-shaped manifest registers");

    let name = |len: usize| format!("a{}", "b".repeat(len - 1));
    let key_cases: Vec<(&str, KeyEdit, usize)> = vec![
        ("product", Box::new(|m, k| m.products[0].key = k), 48),
        ("placement", Box::new(|m, k| m.placements[0].key = k), 48),
        ("config", Box::new(|m, k| m.remote_config[0].key = k), 48),
        ("experiment", Box::new(|m, k| m.experiments[0].key = k), 48),
        ("event", Box::new(|m, k| m.analytics[0].name = k), 40),
        (
            "param",
            Box::new(|m, k| m.analytics[0].params[0].name = k),
            40,
        ),
        (
            "property",
            Box::new(|m, k| m.user_properties[0].name = k),
            24,
        ),
        (
            "channel",
            Box::new(|m, k| m.notification_channels[0].key = k),
            48,
        ),
        ("url", Box::new(|m, k| m.urls[0] = UrlKey(k)), 48),
    ];
    for (what, set, max) in &key_cases {
        let mut at_limit = fixture_manifest();
        set(&mut at_limit, name(*max));
        registers(at_limit).unwrap_or_else(|e| panic!("{what} at {max} bytes: {e}"));
        for bad in [
            name(max + 1),
            "Upper".into(),
            "9lives".into(),
            "has-dash".into(),
            String::new(),
            "tab\tkey".into(),
        ] {
            let mut manifest = fixture_manifest();
            set(&mut manifest, bad.clone());
            assert!(registers(manifest).is_err(), "{what} accepted {bad:?}");
        }
    }

    // Each count at its bound registers; one past it does not.
    let base = Shape {
        products: 1,
        placements: 1,
        config_keys: 1,
        experiments: 1,
        events: 1,
        params: 1,
        properties: 1,
        channels: 1,
        urls: 1,
    };
    let at_bound = [
        Shape {
            placements: 32,
            ..base
        },
        Shape {
            config_keys: 128,
            ..base
        },
        Shape {
            experiments: 16,
            ..base
        },
        Shape { events: 64, ..base },
        Shape { params: 25, ..base },
        Shape {
            properties: 16,
            ..base
        },
        Shape {
            channels: 8,
            ..base
        },
        Shape { urls: 8, ..base },
        Shape {
            products: 30,
            placements: 32,
            config_keys: 128,
            experiments: 16,
            events: 20,
            params: 25,
            properties: 16,
            channels: 8,
            urls: 8,
        },
    ];
    for shape in at_bound {
        registers(shaped_manifest(shape)).unwrap_or_else(|e| panic!("{shape:?}: {e}"));
    }
    let over = [
        Shape {
            products: 65,
            ..base
        },
        Shape {
            placements: 33,
            ..base
        },
        Shape {
            config_keys: 129,
            ..base
        },
        Shape {
            experiments: 17,
            ..base
        },
        Shape { events: 65, ..base },
        Shape { params: 26, ..base },
        Shape {
            properties: 17,
            ..base
        },
        Shape {
            channels: 9,
            ..base
        },
        Shape { urls: 9, ..base },
    ];
    for shape in over {
        let error = registers(shaped_manifest(shape)).expect_err(&format!("{shape:?}"));
        assert!(error.contains("exceeds the bound"), "{shape:?}: {error}");
    }
    // 64 products are within the count bound but their catalog cannot always be delivered:
    // the worst-case rule, not the count, refuses them.
    let error = registers(shaped_manifest(Shape {
        products: 64,
        ..base
    }))
    .unwrap_err();
    assert!(error.contains("worst-case"), "{error}");

    // Duplicates, quantities, variants and types.
    let mut manifest = fixture_manifest();
    manifest.products[1].key = manifest.products[0].key.clone();
    assert!(registers(manifest).is_err());
    for quantity in [0, 11] {
        let mut manifest = fixture_manifest();
        manifest.products[0].max_quantity = quantity;
        assert!(registers(manifest).is_err());
    }
    let mut manifest = fixture_manifest();
    manifest.experiments[0].variants = vec!["only".into()];
    manifest.experiments[0].default = "only".into();
    assert!(registers(manifest).is_err());
    let mut manifest = fixture_manifest();
    manifest.experiments[0].default = "missing".into();
    assert!(registers(manifest).is_err());
    let mut manifest = fixture_manifest();
    manifest.remote_config[0].default = ConfigValue::Bool(true);
    assert!(registers(manifest).is_err());
    let mut manifest = fixture_manifest();
    manifest.remote_config[0].ty = ConfigType::Int { min: 5, max: 1 };
    assert!(registers(manifest).is_err());
    let mut manifest = fixture_manifest();
    manifest.analytics[0].params[1].ty =
        ParamType::Enum((0..17).map(|n| format!("v{n}")).collect());
    assert!(registers(manifest).is_err());
    let mut manifest = fixture_manifest();
    manifest.placements[0].format = AdFormat::AppOpen;
    assert!(registers(manifest).is_ok());
}

/// EI-328: `Int` bounds are range-checked without `i64::abs`, so `i64::MIN` is refused
/// instead of panicking (debug) or wrapping into acceptance (release).
#[test]
fn config_int_bounds_refuse_i64_min() {
    let int_key = |min: i64, max: i64, default: i64| {
        let mut manifest = fixture_manifest();
        manifest.remote_config = vec![ConfigKey {
            key: "wide".into(),
            ty: ConfigType::Int { min, max },
            default: ConfigValue::Int(default),
        }];
        manifest
    };
    let limit = 9_007_199_254_740_991_i64;
    assert!(int_key(i64::MIN, 0, 0).validate().is_err());
    assert!(int_key(0, i64::MAX, 0).validate().is_err());
    assert!(int_key(-limit - 1, 0, 0).validate().is_err());
    assert!(int_key(-limit, limit, 0).validate().is_ok());
}
