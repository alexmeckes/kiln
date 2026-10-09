#[path = "../examples/support/progress.rs"]
mod fixture;
use engine_core::progress::{ProgressContract, ProgressResources, ProgressSave};
use engine_core::{EngineBuilder, EngineWorld, SystemDescriptor};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicU32, Ordering};

fn resign(save: &mut ProgressSave) {
    save.checksum = save.digest().unwrap();
}

#[test]
fn migration_is_read_only_and_seeds_are_visible_before_fresh_startup() {
    static STARTS: AtomicU32 = AtomicU32::new(0);
    let mut builder = fixture::builder().unwrap();
    builder
        .add_startup_system(SystemDescriptor::new("count_startup"), |_, _| {
            STARTS.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .unwrap();
    let save = fixture::old_save();
    let prepared = builder.prepare_progress(&save).unwrap();
    assert_eq!(STARTS.load(Ordering::SeqCst), 0);
    assert_eq!(prepared.steps.len(), 2);
    assert_eq!(prepared.data, json!({"score":17,"unlocked":["gate"]}));
    assert_eq!(
        prepared,
        builder
            .guarded_progress(&save, &prepared.preparation_hash)
            .unwrap()
    );
    let engine = builder
        .build_with_resources(
            fixture::scene(),
            u64::from(save.seed),
            prepared.resource_seeds,
        )
        .unwrap();
    assert_eq!(STARTS.load(Ordering::SeqCst), 1);
    assert_eq!(engine.tick(), 0);
    assert_eq!(engine.seed(), 41);
    let observed = engine
        .world()
        .resource::<fixture::StartupObservation>()
        .unwrap();
    assert_eq!(observed.score, 17);
    assert_eq!(observed.starts, 1);
    let captured = engine.capture_progress("Current").unwrap();
    assert_eq!(captured.schema_version, 3);
    assert_ne!(captured.provenance, save.provenance);
    let current = fixture::builder()
        .unwrap()
        .prepare_progress(&captured)
        .unwrap();
    assert!(current.steps.is_empty());
    assert_eq!(
        ProgressSave::from_json(&serde_json::to_string(&captured).unwrap()).unwrap(),
        captured
    );
}

#[test]
fn corrupt_foreign_future_duplicate_and_unbounded_sources_fail_closed() {
    let builder = fixture::builder().unwrap();
    let mut save = fixture::old_save();
    save.data["coins"] = json!(18);
    assert_eq!(
        builder.prepare_progress(&save).unwrap_err().code,
        "progress_checksum"
    );
    resign(&mut save);
    save.game_id = "games.other".into();
    resign(&mut save);
    assert_eq!(
        builder.prepare_progress(&save).unwrap_err().code,
        "progress_game_mismatch"
    );
    save = fixture::old_save();
    save.schema_version = 4;
    resign(&mut save);
    assert_eq!(
        builder.prepare_progress(&save).unwrap_err().code,
        "progress_future_version"
    );
    let source = serde_json::to_string(&fixture::old_save())
        .unwrap()
        .replacen("{", "{\"version\":1,", 1);
    assert_eq!(
        ProgressSave::from_json(&source).unwrap_err().code,
        "progress_json"
    );
    assert_eq!(
        ProgressSave::from_json(&" ".repeat(1024 * 1024 + 1))
            .unwrap_err()
            .code,
        "progress_json"
    );
    save = fixture::old_save();
    save.data = json!({"coins":9_007_199_254_740_992_u64});
    assert_eq!(save.digest().unwrap_err().code, "progress_numeric");
}

fn empty_contract() -> ProgressContract {
    ProgressContract::new::<fixture::Campaign>(
        "games.progress-demo",
        3,
        json!({}),
        fixture::validate,
        fixture::capture,
        fixture::resume,
    )
    .unwrap()
}

#[test]
fn missing_duplicate_and_invalid_intermediate_migrations_are_rejected() {
    let mut builder = EngineBuilder::new();
    builder.register_progress(empty_contract()).unwrap();
    assert_eq!(
        builder
            .prepare_progress(&fixture::old_save())
            .unwrap_err()
            .code,
        "progress_migration_missing"
    );
    let mut contract = empty_contract();
    contract
        .add_migration(1, json!({}), fixture::validate_v1, |_| {
            Ok(json!({"score":101}))
        })
        .unwrap();
    assert!(
        contract
            .add_migration(1, json!({}), fixture::validate_v1, Ok)
            .is_err()
    );
    assert!(
        contract
            .add_migration(3, json!({}), fixture::validate_v1, Ok)
            .is_err()
    );
    contract
        .add_migration(2, json!({}), fixture::validate_v2, |_| {
            Ok(json!({"score":1,"unlocked":[]}))
        })
        .unwrap();
    let mut builder = EngineBuilder::new();
    builder.register_progress(contract).unwrap();
    assert_eq!(
        builder
            .prepare_progress(&fixture::old_save())
            .unwrap_err()
            .code,
        "progress_data_invalid"
    );
}

#[test]
fn repeated_migration_output_must_be_identical() {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let mut contract = empty_contract();
    contract
        .add_migration(1, json!({}), fixture::validate_v1, |_| {
            Ok(json!({"score":COUNT.fetch_add(1,Ordering::SeqCst)}))
        })
        .unwrap();
    contract
        .add_migration(2, json!({}), fixture::validate_v2, |value| {
            Ok(json!({"score":value["score"],"unlocked":[]}))
        })
        .unwrap();
    let mut builder = EngineBuilder::new();
    builder.register_progress(contract).unwrap();
    assert_eq!(
        builder
            .prepare_progress(&fixture::old_save())
            .unwrap_err()
            .code,
        "progress_migration_nondeterministic"
    );
}

fn resource_contract(resume: fn(&Value) -> Result<ProgressResources, String>) -> ProgressContract {
    ProgressContract::new::<Value>(
        "games.progress-demo",
        1,
        json!({}),
        |_| Ok(()),
        |_: &EngineWorld| Ok(json!({})),
        resume,
    )
    .unwrap()
}

#[test]
fn resume_resources_require_registered_types_valid_values_and_game_ownership() {
    type Resume = fn(&Value) -> Result<ProgressResources, String>;
    let cases: [(Resume, &str); 4] = [
        (
            |_| {
                let mut r = ProgressResources::new();
                r.insert("engine.session_context@1", 0_u32)?;
                Ok(r)
            },
            "progress_resource_reserved",
        ),
        (
            |_| {
                let mut r = ProgressResources::new();
                r.insert("demo.missing@1", 0_u32)?;
                Ok(r)
            },
            "progress_resource_unknown",
        ),
        (
            |_| {
                let mut r = ProgressResources::new();
                r.insert("demo.test@1", 0_i32)?;
                Ok(r)
            },
            "progress_resource_type",
        ),
        (
            |_| {
                let mut r = ProgressResources::new();
                r.insert("demo.test@1", 101_u32)?;
                Ok(r)
            },
            "progress_resource_invalid",
        ),
    ];
    for (resume, code) in cases {
        let mut builder = EngineBuilder::new();
        builder
            .register_resource("demo.test@1", 0_u32, |n| {
                if *n <= 100 {
                    Ok(())
                } else {
                    Err("Too large".into())
                }
            })
            .unwrap();
        builder
            .register_progress(resource_contract(resume))
            .unwrap();
        assert_eq!(
            builder
                .prepare_progress(&fixture::old_save())
                .unwrap_err()
                .code,
            code
        );
    }
}

#[test]
fn preview_receipt_binds_source_and_destination_without_weakening_checkpoints() {
    let builder = fixture::builder().unwrap();
    let save = fixture::old_save();
    let prepared = builder.prepare_progress(&save).unwrap();
    let mut changed = builder.clone();
    changed.set_application_identity(&"c".repeat(64)).unwrap();
    assert_eq!(
        changed
            .guarded_progress(&save, &prepared.preparation_hash)
            .unwrap_err()
            .code,
        "progress_preparation_conflict"
    );
    let mut other = save.clone();
    other.data["coins"] = json!(18);
    resign(&mut other);
    assert_eq!(
        builder
            .guarded_progress(&other, &prepared.preparation_hash)
            .unwrap_err()
            .code,
        "progress_preparation_conflict"
    );
    let original = builder.build(fixture::scene(), 41).unwrap();
    let mut destination = changed.build(fixture::scene(), 41).unwrap();
    let before = destination.snapshot().unwrap();
    assert!(destination.restore(original.checkpoint().unwrap()).is_err());
    assert_eq!(destination.snapshot().unwrap(), before);
}
