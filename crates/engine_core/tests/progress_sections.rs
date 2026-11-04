//! Engine durable sections and progress envelope version 2.
#[path = "../examples/support/progress.rs"]
mod fixture;
use engine_core::progress::{
    DurableSection, MAX_DURABLE_SECTIONS, MAX_SECTION_BYTES, ProgressContract, ProgressResources,
    ProgressSave, ProgressSummary, SectionEnvelope,
};
use engine_core::{Engine, EngineBuilder, EngineWorld};
use engine_numeric::BigNum;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};

const SECTION: &str = "engine.test_section@1";

/// The engine-owned resource the test section seeds. `session` is transient: only
/// `seed` may give it a value, which proves reconstruction rebuilds it.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Gems {
    gems: u32,
    session: u32,
}

fn validate_gems(value: &Gems) -> Result<(), String> {
    if value.gems <= 1000 {
        Ok(())
    } else {
        Err("Too many gems".into())
    }
}

type Migration = fn(Value) -> Result<Value, String>;

fn capture(world: &EngineWorld) -> Result<Value, String> {
    Ok(json!({"gems":world.resource::<Gems>().ok_or("Missing gems")?.gems}))
}
/// Version 1 may carry the historical `coins` name; version 2 and later `gems`.
fn validate(version: u32, data: &Value) -> Result<(), String> {
    let keys: Vec<_> = data.as_object().ok_or("Not an object")?.keys().collect();
    let key = match (version, keys.as_slice()) {
        (1, [key]) if *key == "coins" || *key == "gems" => key,
        (2, [key]) if *key == "gems" => key,
        _ => return Err(format!("Invalid version {version} section")),
    };
    if data[key.as_str()].as_u64().is_some_and(|n| n <= 1000) {
        Ok(())
    } else {
        Err("Section value out of range".into())
    }
}
fn seed(data: &Value) -> Result<Value, String> {
    Ok(json!({"gems":data["gems"],"session":0}))
}
fn section_named(name: &str, resource: &str) -> DurableSection {
    DurableSection {
        name: name.into(),
        resource: resource.into(),
        version: 1,
        max_bytes: 1024,
        capture,
        validate,
        migrations: BTreeMap::new(),
        seed,
    }
}
fn section() -> DurableSection {
    section_named(SECTION, SECTION)
}
fn section_v2(migration: Option<Migration>) -> DurableSection {
    DurableSection {
        version: 2,
        migrations: migration.map(|m| (1, m)).into_iter().collect(),
        ..section()
    }
}
fn migrate_coins(data: Value) -> Result<Value, String> {
    Ok(json!({"gems":data["coins"]}))
}
static CALLS: AtomicU32 = AtomicU32::new(0);
/// Returns a different value on every call, so the second run disagrees.
fn migrate_unstable(data: Value) -> Result<Value, String> {
    let call = CALLS.fetch_add(1, Ordering::SeqCst);
    Ok(json!({"gems":data["coins"].as_u64().unwrap() + u64::from(call)}))
}

fn summary_hook(world: &EngineWorld) -> Result<ProgressSummary, String> {
    let gems = world.resource::<Gems>().ok_or("Missing gems")?.gems;
    Ok(ProgressSummary {
        progress_key: BigNum::from_u64(u64::from(gems)),
        caption: format!("{gems} gems"),
    })
}

/// The shared game contract plus the engine-owned resource, with the section and
/// summary hook the test asks for.
fn make(section: Option<DurableSection>, summary: bool) -> EngineBuilder {
    let mut contract = fixture::contract().unwrap();
    if summary {
        contract = contract.with_summary(summary_hook);
    }
    let mut builder = fixture::builder_with(contract).unwrap();
    builder
        .register_resource(SECTION, Gems::default(), validate_gems)
        .unwrap();
    if let Some(section) = section {
        builder.register_durable_section(section).unwrap();
    }
    builder
}
fn engine_with(builder: EngineBuilder, gems: u32) -> Engine {
    let seeds = BTreeMap::from([(SECTION.to_string(), json!({"gems":gems,"session":9}))]);
    builder
        .build_with_resources(fixture::scene(), 41, seeds)
        .unwrap()
}
fn resign(save: &mut ProgressSave) {
    save.checksum = save.digest().unwrap();
}
fn code<T: std::fmt::Debug>(result: Result<T, engine_core::progress::ProgressError>) -> String {
    result.unwrap_err().code
}

#[test]
fn v2_roundtrip_with_section() {
    assert!(!EngineBuilder::new().has_progress_contract());
    let engine = engine_with(make(Some(section()), false), 7);
    assert!(engine.world().has_progress_contract());
    let save = engine.capture_progress("Section").unwrap();
    assert_eq!(save.version, 2);
    assert_eq!(save.summary, None);
    assert_eq!(
        save.engine,
        BTreeMap::from([(
            SECTION.to_string(),
            SectionEnvelope {
                version: 1,
                data: json!({"gems":7})
            }
        )])
    );
    let text = serde_json::to_string(&save).unwrap();
    assert!(text.contains(r#""engine":{"engine.test_section@1":{"version":1,"data":{"gems":7}}}"#));
    assert!(!text.contains("summary"));
    assert_eq!(ProgressSave::from_json(&text).unwrap(), save);

    // A summary hook adds `summary`; a hook alone still writes version 2.
    let both = engine_with(make(Some(section()), true), 7)
        .capture_progress("Both")
        .unwrap();
    assert_eq!(both.version, 2);
    assert_eq!(
        both.summary,
        Some(ProgressSummary {
            progress_key: BigNum::from_u64(7),
            caption: "7 gems".into()
        })
    );
    let both_text = serde_json::to_string(&both).unwrap();
    assert!(both_text.contains(r#""summary":{"progress_key":"7","caption":"7 gems"}"#));
    assert_eq!(ProgressSave::from_json(&both_text).unwrap(), both);
    let summary_only = engine_with(make(None, true), 7)
        .capture_progress("Summary")
        .unwrap();
    assert_eq!(summary_only.version, 2);
    assert!(summary_only.engine.is_empty() && summary_only.summary.is_some());
    ProgressSave::from_json(&serde_json::to_string(&summary_only).unwrap()).unwrap();

    // The version 2 checksum covers both new members.
    let mut tampered = both.clone();
    tampered.engine.get_mut(SECTION).unwrap().data = json!({"gems":8});
    assert_eq!(code(tampered.validate()), "progress_checksum");
    let mut tampered = both.clone();
    tampered.summary.as_mut().unwrap().caption = "8 gems".into();
    assert_eq!(code(tampered.validate()), "progress_checksum");
    let mut long = both.clone();
    long.summary.as_mut().unwrap().caption = "x".repeat(65);
    resign(&mut long);
    assert_eq!(code(long.validate()), "progress_format");

    // Prepare seeds the section's resource, and a fresh startup captures the same save.
    let prepared = make(Some(section()), true).prepare_progress(&both).unwrap();
    assert!(prepared.steps.is_empty());
    assert_eq!(
        prepared.resource_seeds[SECTION],
        json!({"gems":7,"session":0})
    );
    let restarted = make(Some(section()), true)
        .build_with_resources(
            fixture::scene(),
            u64::from(both.seed),
            prepared.resource_seeds,
        )
        .unwrap();
    assert_eq!(
        restarted.world().resource::<Gems>(),
        Some(&Gems {
            gems: 7,
            session: 0
        })
    );
    assert_eq!(restarted.capture_progress("Both").unwrap(), both);

    // A save without the section leaves the resource at its registered default.
    let prepared = make(Some(section()), false)
        .prepare_progress(&fixture::old_save())
        .unwrap();
    assert!(!prepared.resource_seeds.contains_key(SECTION));
    let engine = make(Some(section()), false)
        .build_with_resources(fixture::scene(), 41, prepared.resource_seeds)
        .unwrap();
    assert_eq!(engine.world().resource::<Gems>(), Some(&Gems::default()));
}

#[test]
fn unsupported_section_fails() {
    let save = engine_with(make(Some(section()), false), 7)
        .capture_progress("Section")
        .unwrap();
    // A build with no sections, and one with another section, cannot read it.
    assert_eq!(
        code(make(None, false).prepare_progress(&save)),
        "progress_section_unsupported"
    );
    let mut other = make(None, false);
    other
        .register_resource("engine.other@1", 0_u8, |_| Ok(()))
        .unwrap();
    other
        .register_durable_section(section_named("engine.other@1", "engine.other@1"))
        .unwrap();
    assert_eq!(
        code(other.prepare_progress(&save)),
        "progress_section_unsupported"
    );
    // Sections never make a game without a progress contract capturable.
    let mut bare = EngineBuilder::new();
    bare.register_resource(SECTION, Gems::default(), validate_gems)
        .unwrap();
    bare.register_durable_section(section()).unwrap();
    assert!(!bare.has_progress_contract());
    let engine = bare.build(fixture::scene(), 1).unwrap();
    assert_eq!(
        code(engine.capture_progress("Bare")),
        "progress_unsupported"
    );
}

#[test]
fn future_section_version_fails() {
    let mut save = engine_with(make(Some(section()), false), 7)
        .capture_progress("Section")
        .unwrap();
    save.engine.get_mut(SECTION).unwrap().version = 2;
    resign(&mut save);
    assert_eq!(
        code(make(Some(section()), false).prepare_progress(&save)),
        "progress_section_future_version"
    );
    save.engine.get_mut(SECTION).unwrap().version = 0;
    resign(&mut save);
    assert_eq!(code(save.validate()), "progress_format");
}

#[test]
fn section_migrations_run_twice_and_agree() {
    let mut save = engine_with(make(Some(section()), false), 7)
        .capture_progress("Old section")
        .unwrap();
    save.engine.insert(
        SECTION.into(),
        SectionEnvelope {
            version: 1,
            data: json!({"coins":5}),
        },
    );
    resign(&mut save);
    let builder = make(Some(section_v2(Some(migrate_coins))), false);
    let prepared = builder.prepare_progress(&save).unwrap();
    assert_eq!(
        prepared.resource_seeds[SECTION],
        json!({"gems":5,"session":0})
    );
    let [step] = prepared.steps.as_slice() else {
        panic!("one section step expected: {:?}", prepared.steps)
    };
    assert_eq!(
        (step.section.as_deref(), step.from_version, step.to_version),
        (Some(SECTION), 1, 2)
    );
    assert_ne!(step.before_hash, step.after_hash);
    assert_eq!(builder.prepare_progress(&save).unwrap(), prepared);
    // The step joins the preparation hash: changing the section data changes it.
    let mut changed = save.clone();
    changed.engine.get_mut(SECTION).unwrap().data = json!({"coins":6});
    resign(&mut changed);
    assert_ne!(
        builder.prepare_progress(&changed).unwrap().preparation_hash,
        prepared.preparation_hash
    );
    assert_eq!(
        code(make(Some(section_v2(Some(migrate_unstable))), false).prepare_progress(&save)),
        "progress_migration_nondeterministic"
    );
    assert_eq!(
        code(make(Some(section_v2(None)), false).prepare_progress(&save)),
        "progress_migration_missing"
    );
}

#[test]
fn aggregate_section_bound_enforced() {
    let sized = |name: &str, max_bytes: usize| DurableSection {
        max_bytes,
        ..section_named(name, name)
    };
    let mut builder = EngineBuilder::new();
    builder
        .register_resource("engine.a@1", 0_u8, |_| Ok(()))
        .unwrap();
    builder
        .register_resource("engine.b@1", 0_u16, |_| Ok(()))
        .unwrap();
    builder
        .register_resource("engine.c@1", 0_u32, |_| Ok(()))
        .unwrap();
    builder
        .register_resource("engine.d@1", 0_u64, |_| Ok(()))
        .unwrap();
    builder
        .register_durable_section(sized("engine.a@1", 100 * 1024))
        .unwrap();
    builder
        .register_durable_section(sized("engine.b@1", 100 * 1024))
        .unwrap();
    assert!(
        builder
            .register_durable_section(sized("engine.c@1", 100 * 1024))
            .is_err()
    );
    // A refused section reserves nothing: exactly the remaining 56 KiB still fits.
    builder
        .register_durable_section(sized("engine.c@1", 56 * 1024))
        .unwrap();
    assert!(
        builder
            .register_durable_section(sized("engine.d@1", 1))
            .is_err()
    );

    // A saved envelope obeys the same limits: 256 KiB each and together, four sections.
    let big = |bytes: usize| SectionEnvelope {
        version: 1,
        data: json!("x".repeat(bytes)),
    };
    let envelope = |sections: Vec<SectionEnvelope>| {
        let mut save = fixture::old_save();
        save.version = 2;
        save.engine = sections
            .into_iter()
            .enumerate()
            .map(|(index, section)| (format!("engine.s{index}@1"), section))
            .collect();
        resign(&mut save);
        save
    };
    envelope(vec![big(120 * 1024), big(120 * 1024)])
        .validate()
        .unwrap();
    assert_eq!(
        code(envelope(vec![big(130 * 1024), big(130 * 1024)]).validate()),
        "progress_section_oversize"
    );
    assert_eq!(
        code(envelope(vec![big(MAX_SECTION_BYTES)]).validate()),
        "progress_section_oversize"
    );
    let tiny = || SectionEnvelope {
        version: 1,
        data: json!(1),
    };
    envelope((0..MAX_DURABLE_SECTIONS).map(|_| tiny()).collect())
        .validate()
        .unwrap();
    assert_eq!(
        code(envelope((0..=MAX_DURABLE_SECTIONS).map(|_| tiny()).collect()).validate()),
        "progress_format"
    );
}

fn refuse(builder: &mut EngineBuilder, section: DurableSection) {
    assert!(builder.register_durable_section(section).is_err());
}

#[test]
fn registration_bounds() {
    let mut builder = EngineBuilder::new();
    builder
        .register_resource("engine.a@1", 0_u8, |_| Ok(()))
        .unwrap();
    builder
        .register_resource("engine.b@1", 0_u16, |_| Ok(()))
        .unwrap();
    builder
        .register_resource("engine.c@1", 0_u32, |_| Ok(()))
        .unwrap();
    builder
        .register_resource("engine.d@1", 0_u64, |_| Ok(()))
        .unwrap();
    builder
        .register_resource("engine.e@1", 0_i32, |_| Ok(()))
        .unwrap();
    builder
        .register_resource("demo.game@1", 0_i64, |_| Ok(()))
        .unwrap();
    assert!(builder.catalog().get("durable_sections").is_none());
    let with = |name: &str, resource: &str, edit: &dyn Fn(&mut DurableSection)| {
        let mut section = section_named(name, resource);
        edit(&mut section);
        section
    };
    let plain = |_: &mut DurableSection| {};
    // Names: the host-channel pattern, at most 64 bytes.
    let long = format!("engine.{}@1", "a".repeat(60));
    for bad in [
        "",
        "platform@1",
        "engine.A@1",
        "engine.a",
        "engine.a@0",
        "engine.a@12345",
        "engine.@1",
        "engine.1a@1",
        long.as_str(),
    ] {
        refuse(&mut builder, with(bad, "engine.a@1", &plain));
    }
    // Versions, sizes and resources.
    refuse(
        &mut builder,
        with("engine.a@1", "engine.a@1", &|s| s.version = 0),
    );
    refuse(
        &mut builder,
        with("engine.a@1", "engine.a@1", &|s| s.version = 33),
    );
    refuse(
        &mut builder,
        with("engine.a@1", "engine.a@1", &|s| s.max_bytes = 0),
    );
    refuse(
        &mut builder,
        with("engine.a@1", "engine.a@1", &|s| {
            s.max_bytes = MAX_SECTION_BYTES + 1
        }),
    );
    refuse(&mut builder, with("engine.a@1", "demo.game@1", &plain));
    refuse(&mut builder, with("engine.a@1", "engine.missing@1", &plain));
    // Migrations: adjacent steps ending below `version`, no gap, no key at or above it.
    let steps = |version: u32, from: &[u32]| {
        let from = from.to_vec();
        move |s: &mut DurableSection| {
            s.version = version;
            s.migrations = from
                .iter()
                .map(|k| (*k, migrate_coins as Migration))
                .collect();
        }
    };
    refuse(
        &mut builder,
        with("engine.a@1", "engine.a@1", &steps(3, &[1])),
    );
    refuse(
        &mut builder,
        with("engine.a@1", "engine.a@1", &steps(2, &[2])),
    );
    refuse(
        &mut builder,
        with("engine.a@1", "engine.a@1", &steps(4, &[1, 3])),
    );
    refuse(
        &mut builder,
        with("engine.a@1", "engine.a@1", &steps(2, &[0])),
    );
    builder
        .register_durable_section(with("engine.a@1", "engine.a@1", &steps(3, &[1, 2])))
        .unwrap();
    builder
        .register_durable_section(with("engine.b@1", "engine.b@1", &steps(3, &[2])))
        .unwrap();
    builder
        .register_durable_section(with("engine.c@1", "engine.c@1", &steps(1, &[])))
        .unwrap();
    // Duplicates, then the fifth section.
    refuse(&mut builder, with("engine.a@1", "engine.d@1", &plain));
    refuse(&mut builder, with("engine.d@1", "engine.a@1", &plain));
    builder
        .register_durable_section(with("engine.d@1", "engine.d@1", &plain))
        .unwrap();
    refuse(&mut builder, with("engine.e@1", "engine.e@1", &plain));
    // Registration is catalog identity; refused sections left no trace.
    let catalog = builder.catalog()["durable_sections"].clone();
    assert_eq!(
        catalog.as_object().unwrap().keys().collect::<Vec<_>>(),
        ["engine.a@1", "engine.b@1", "engine.c@1", "engine.d@1"]
    );
    assert_eq!(catalog["engine.a@1"]["migrations"], json!([1, 2]));
}

#[test]
fn section_seeds_only_own_resource() {
    // Game progress still cannot seed an `engine.*` resource, even a section's own.
    let contract = ProgressContract::new::<Value>(
        "games.progress-demo",
        1,
        json!({}),
        |_| Ok(()),
        |_: &EngineWorld| Ok(json!({})),
        |_| {
            let mut seeds = ProgressResources::new();
            seeds.insert(SECTION, Gems::default())?;
            Ok(seeds)
        },
    )
    .unwrap();
    let mut builder = EngineBuilder::new();
    builder
        .register_resource(SECTION, Gems::default(), validate_gems)
        .unwrap();
    builder.register_durable_section(section()).unwrap();
    builder.register_progress(contract).unwrap();
    assert_eq!(
        code(builder.prepare_progress(&fixture::old_save())),
        "progress_resource_reserved"
    );

    // A section's seed lands in its own resource and no other; the game keeps its own.
    let mut save = engine_with(make(Some(section()), false), 7)
        .capture_progress("Section")
        .unwrap();
    let mut builder = make(Some(section()), false);
    builder
        .register_resource("engine.other@1", 0_u8, |_| Ok(()))
        .unwrap();
    let prepared = builder.prepare_progress(&save).unwrap();
    assert_eq!(
        prepared.resource_seeds.keys().collect::<Vec<_>>(),
        [fixture::PROGRESS, SECTION]
    );

    // The seed is checked against the section's own resource registration.
    fn extra_field(_: &Value) -> Result<Value, String> {
        Ok(json!({"gems":1,"session":0,"other":1}))
    }
    fn invalid_value(_: &Value) -> Result<Value, String> {
        Ok(json!({"gems":5000,"session":0}))
    }
    for seed in [
        extra_field as fn(&Value) -> Result<Value, String>,
        invalid_value,
    ] {
        let section = DurableSection { seed, ..section() };
        assert_eq!(
            code(make(Some(section), false).prepare_progress(&save)),
            "progress_resource_invalid"
        );
    }
    // Only registered sections are read: a name that is merely a registered resource is not one.
    let envelope = save.engine.remove(SECTION).unwrap();
    save.engine.insert("engine.other@1".into(), envelope);
    resign(&mut save);
    assert_eq!(
        code(builder.prepare_progress(&save)),
        "progress_section_unsupported"
    );
}

#[test]
fn oversize_section_fails_capture() {
    // `{"gems":7}` serializes to exactly 10 bytes.
    let sized = |max_bytes| DurableSection {
        max_bytes,
        ..section()
    };
    engine_with(make(Some(sized(10)), true), 7)
        .capture_progress("Fits")
        .unwrap();
    let error = engine_with(make(Some(sized(9)), true), 7)
        .capture_progress("Oversize")
        .unwrap_err();
    assert_eq!(error.code, "progress_section_oversize");
    assert_eq!(error.details["section"], SECTION);
}

// Recorded from `main` (tree 38e4d6c) before this feature, compiled as this very test target
// (the catalog hash covers the fixture's Rust type paths). With the `fixture::builder()` game
// contract, no section and no summary hook means no change to a single byte.
const GOLDEN_OLD_SAVE: &str = r#"{"format":"engine-progress-save","version":1,"game_id":"games.progress-demo","schema_version":1,"label":"Legacy campaign","data":{"coins":17},"provenance":{"application_identity":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","catalog_hash":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},"seed":41,"checksum":"2f12bc7aefe5ba4eb0ecf998cc99ea5c1c49d52ebbd6e2100d77b4a8e2f1bd96"}"#;
const GOLDEN_PREPARATION_HASH: &str =
    "cabee6060a21aa2be2ddb3574a50aad1eb6eb94c140a0f0c0a9611bd4ae33d34";
const GOLDEN_CAPTURE: &str = r#"{"format":"engine-progress-save","version":1,"game_id":"games.progress-demo","schema_version":3,"label":"Golden","data":{"score":17,"unlocked":["gate"]},"provenance":{"application_identity":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","catalog_hash":"73d97c533fc191004e326c73c147cd5cfdd3dd15cb04e366ccc5296b495b4c7f"},"seed":41,"checksum":"7e21b4620a44fb784c9e1dfdca22ac0e979e0f1706a71f45078a0e65055f4d44"}"#;

#[test]
fn v1_bytes_unchanged_without_sections() {
    let builder = fixture::builder().unwrap();
    let save = fixture::old_save();
    assert_eq!(serde_json::to_string(&save).unwrap(), GOLDEN_OLD_SAVE);
    // A saved version 1 file still prepares to the same receipt.
    let prepared = builder
        .prepare_progress(&ProgressSave::from_json(GOLDEN_OLD_SAVE).unwrap())
        .unwrap();
    let golden_capture = ProgressSave::from_json(GOLDEN_CAPTURE).unwrap();
    // Instance primitives deliberately extend catalog identity; compare the
    // historical progress format after projecting only that metadata change.
    let mut legacy_prepared = prepared.clone();
    legacy_prepared.target_catalog_hash = golden_capture.provenance.catalog_hash.clone();
    legacy_prepared.preparation_hash.clear();
    assert_eq!(
        engine_core::canonical_hash(&legacy_prepared).unwrap(),
        GOLDEN_PREPARATION_HASH
    );
    let engine = builder
        .build_with_resources(
            fixture::scene(),
            u64::from(save.seed),
            prepared.resource_seeds,
        )
        .unwrap();
    let mut captured = engine.capture_progress("Golden").unwrap();
    let mut legacy_catalog = engine.catalog();
    // Only newly added schema metadata is projected for the historical oracle.
    for (component, path, field) in [
        ("engine.material@1", "/fields", "shading"),
        ("engine.material@1", "/fields", "toon"),
        ("engine.material@1", "/fields", "outline"),
        ("engine.render_pipeline@1", "/fields/post", "tone_mapping"),
    ] {
        assert!(
            legacy_catalog["components"][component]
                .pointer_mut(path)
                .unwrap()
                .as_object_mut()
                .unwrap()
                .remove(field)
                .is_some()
        );
    }
    // Preserve the pinned old-build oracle despite additive presentation
    // metadata; never remove resolution data from an actual save or runtime.
    assert!(
        legacy_catalog["components"]["engine.render_pipeline@1"]["fields"]
            .as_object_mut()
            .unwrap()
            .remove("resolution")
            .is_some()
    );
    // Later additive render metadata (post effects, PX-7 LUT, PX-6a pixel mode) and their
    // declared asset edges were absent from the pinned catalog. Descriptions that only grew
    // to document those additions are restored to their pinned text.
    let pipeline = &mut legacy_catalog["components"]["engine.render_pipeline@1"];
    for (path, field) in [
        ("/fields/post", "effects"),
        ("/fields/post", "lut"),
        ("/fields", "pixel"),
    ] {
        assert!(
            pipeline
                .pointer_mut(path)
                .unwrap()
                .as_object_mut()
                .unwrap()
                .remove(field)
                .is_some()
        );
    }
    let edges = pipeline["asset_references"].as_array_mut().unwrap();
    assert_eq!(edges.len(), 3);
    edges.retain(|edge| edge["path"][0]["name"] != "post");
    assert!(edges.is_empty());
    for (pointer, pinned) in [
        (
            "/components/engine.render_pipeline@1/fields/views",
            "up to4 {id:ASCII identifier,size:[16..2048,16..2048],camera:{target,yaw,pitch,distance,ortho_height,projection,fov_y,near,far},rect:normalized xywh,order:+/-1024 default0,opacity:0..1 default1}",
        ),
        (
            "/components/engine.surface@1/description",
            "Portable authored material asset with typed scalar/vec2/vec3/vec4 overrides. Optional bounded vertex hooks support static meshes/primitives; fragments also support sprites/tiles. Program-specific names and types validate with the immutable asset. Simulation and collision remain unchanged.",
        ),
    ] {
        *legacy_catalog.pointer_mut(pointer).unwrap() = json!(pinned);
    }
    // The dormant palette edge is additive metadata, not saved gameplay state.
    let references = legacy_catalog["components"]["engine.material@1"]["asset_references"]
        .as_array_mut()
        .unwrap();
    let count = references.len();
    references.retain(|reference| reference["path"][0]["name"] != "toon");
    assert_eq!(references.len(), count - 1);
    // PX-10 stability metadata: two presentation components, their scene validator and the
    // authored stable shadow box (the environment description grew to document it).
    for name in [
        "engine.instance_set@1",
        "engine.instance_burst@1",
        "engine.pixel_snap@1",
        "engine.dither_fade@1",
    ] {
        assert!(
            legacy_catalog["components"]
                .as_object_mut()
                .unwrap()
                .remove(name)
                .is_some()
        );
    }
    let environment =
        legacy_catalog["components"]["engine.render_pipeline@1"]["fields"]["environment"]
            .as_str()
            .unwrap()
            .to_owned();
    let (head, tail) = environment.split_once(",shadow:optional {").unwrap();
    let (_, tail) = tail
        .split_once("per-frame scene refit and the 2048 map")
        .unwrap();
    legacy_catalog["components"]["engine.render_pipeline@1"]["fields"]["environment"] =
        json!(format!("{head}{tail}"));
    let validators = legacy_catalog["scene_validators"].as_array_mut().unwrap();
    let count = validators.len();
    validators
        .retain(|v| v != "engine.instances.scene_limits@1" && v != "engine.dither_fade.mesh_lod@1");
    assert_eq!(validators.len(), count - 2);
    assert_eq!(
        engine_core::canonical_hash(&legacy_catalog).unwrap(),
        golden_capture.provenance.catalog_hash
    );
    captured.provenance.catalog_hash = golden_capture.provenance.catalog_hash;
    captured.checksum = captured.digest().unwrap();
    assert_eq!(captured.version, 1);
    assert_eq!(serde_json::to_string(&captured).unwrap(), GOLDEN_CAPTURE);
    let reread = ProgressSave::from_json(GOLDEN_CAPTURE).unwrap();
    assert_eq!(serde_json::to_string(&reread).unwrap(), GOLDEN_CAPTURE);
    assert_eq!(reread, captured);

    // Version 1 carries neither new member.
    let mut with_section = reread.clone();
    with_section.engine.insert(
        SECTION.into(),
        SectionEnvelope {
            version: 1,
            data: json!({}),
        },
    );
    resign(&mut with_section);
    assert_eq!(code(with_section.validate()), "progress_format");
    let mut with_summary = reread.clone();
    with_summary.summary = Some(ProgressSummary {
        progress_key: BigNum::ZERO,
        caption: String::new(),
    });
    resign(&mut with_summary);
    assert_eq!(code(with_summary.validate()), "progress_format");
    let mut unknown = reread;
    unknown.version = 3;
    resign(&mut unknown);
    assert_eq!(code(unknown.validate()), "progress_format");
}

#[test]
fn preparation_enforces_registered_section_bound() {
    let save = engine_with(make(Some(section()), false), 42)
        .capture_progress("Bound")
        .unwrap();
    let mut small = section();
    small.max_bytes = 1;
    assert_eq!(
        code(make(Some(small), false).prepare_progress(&save)),
        "progress_section_oversize"
    );
}

#[test]
fn preparation_rejects_nondeterministic_section_seed() {
    static SEED_CALLS: AtomicU32 = AtomicU32::new(0);
    fn unstable_seed(data: &Value) -> Result<Value, String> {
        Ok(json!({"gems":data["gems"], "session":SEED_CALLS.fetch_add(1, Ordering::SeqCst)}))
    }
    let save = engine_with(make(Some(section()), false), 42)
        .capture_progress("Seed")
        .unwrap();
    let mut unstable = section();
    unstable.seed = unstable_seed;
    assert_eq!(
        code(make(Some(unstable), false).prepare_progress(&save)),
        "progress_resume_nondeterministic"
    );
}
