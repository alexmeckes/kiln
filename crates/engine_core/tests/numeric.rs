use engine_core::numeric::{BIGNUM_TYPE, BigNum};
use engine_core::{EngineBuilder, InputState, SystemDescriptor};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Wallet {
    gold: BigNum,
}

// BigNum has no Default (EI-042), so state structs spell it out.
impl Default for Wallet {
    fn default() -> Self {
        Wallet {
            gold: BigNum::parse_lenient("1e300").unwrap(),
        }
    }
}

fn scene() -> engine_model::Scene {
    let mut scene = engine_legacy::sample_scene();
    scene.entities.clear();
    scene
}

fn builder() -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    builder
        .register_resource("test.wallet@1", Wallet::default(), |_| Ok(()))
        .unwrap();
    builder
        .add_system(SystemDescriptor::new("test.grow"), |world, _| {
            let wallet = world.resource_mut::<Wallet>().unwrap();
            wallet.gold = wallet.gold.mul_f64(1.5).map_err(|e| e.to_string())?;
            Ok(())
        })
        .unwrap();
    builder
}

#[test]
fn catalog_lists_the_type_only_after_enable_and_changes_the_hash() {
    let plain = builder();
    assert!(plain.catalog().get("numeric_types").is_none());
    let mut enabled = builder();
    enabled.enable_big_numbers().enable_big_numbers();
    let entry = &enabled.catalog()["numeric_types"][BIGNUM_TYPE];
    assert_eq!(
        entry["schema"],
        serde_json::from_str::<Value>(BigNum::JSON_SCHEMA).unwrap()
    );
    assert_eq!(
        entry["assertion"],
        json!({"numeric":"big","ops":["eq","lt","lte","gt","gte"]})
    );
    assert_eq!(entry["ui_tokens"].as_array().unwrap().len(), 5);
    let plain = plain.build(scene(), 1).unwrap();
    let enabled = enabled.build(scene(), 1).unwrap();
    assert_ne!(plain.catalog_hash(), enabled.catalog_hash());
}

#[test]
fn stored_bignum_snapshots_as_canonical_text_and_survives_a_checkpoint() {
    let mut application = builder();
    application.enable_big_numbers();
    let mut engine = application.clone().build(scene(), 1).unwrap();
    for _ in 0..4 {
        engine.step(InputState::default()).unwrap();
    }
    // 1e300 * 1.5^4, exactly: wire validation passed because the value is a string.
    let snapshot = engine.snapshot().unwrap();
    assert_eq!(
        snapshot.resources["test.wallet@1"],
        json!({"gold":"5.0625e300"})
    );
    let wire = serde_json::to_string(&engine.checkpoint().unwrap()).unwrap();
    let restored = application
        .restore_checkpoint(scene(), serde_json::from_str(&wire).unwrap())
        .unwrap();
    assert_eq!(restored.snapshot().unwrap().state_hash, snapshot.state_hash);
}

#[test]
fn non_canonical_stored_text_is_rejected_on_restore() {
    let mut application = builder();
    application.enable_big_numbers();
    let engine = application.clone().build(scene(), 1).unwrap();
    let mut checkpoint = engine.checkpoint().unwrap();
    checkpoint
        .resources
        .insert("test.wallet@1".into(), json!({"gold":"1.50e1"}));
    checkpoint.checksum = engine_core::canonical_hash(&(
        checkpoint.format,
        &checkpoint.engine,
        &checkpoint.catalog_hash,
        &checkpoint.scene_revision,
        checkpoint.tick,
        checkpoint.seed,
        &checkpoint.scene,
        &checkpoint.resources,
        &checkpoint.events,
    ))
    .unwrap();
    let error = application
        .restore_checkpoint(scene(), checkpoint)
        .err()
        .unwrap();
    assert!(error.contains("not canonical"), "{error}");
}
