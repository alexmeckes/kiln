#[path = "../../engine_runtime/examples/support/native_player.rs"]
#[allow(dead_code)]
mod fixture;
fn main() {
    engine_desktop::native::main_entry(Some(fixture::application));
}

#[cfg(test)]
mod tests {
    use super::fixture;
    use engine_desktop::{SaveStore, SlotRevisionGuard, StorageRequest, native::PlayerRuntime};
    use engine_runtime::Simulation;
    use serde_json::{Value, json};

    #[test]
    fn missing_and_corrupt_slots_preserve_the_live_runtime() {
        let root = tempfile::tempdir().unwrap();
        let app = "com.engine.native-fixture";
        let store = SaveStore::open(&root.path().canonicalize().unwrap(), app).unwrap();
        let mut runtime = PlayerRuntime::Scene(Box::new(
            Simulation::from_builder(
                fixture::application().unwrap(),
                fixture::scene(&"a".repeat(64)),
                1,
            )
            .unwrap(),
        ));
        runtime.step(Default::default()).unwrap();
        let before = runtime.observation().unwrap();
        assert!(runtime.restore_slot(&store, app).unwrap().is_none());
        assert!(runtime.read_slot(&store, app).is_err());
        assert_eq!(runtime.observation().unwrap(), before);
        runtime.write_slot(&store, app).unwrap();
        let restored = runtime.restore_slot(&store, app).unwrap().unwrap();
        assert_eq!(restored.observation().unwrap(), before);

        let mut item = store
            .execute(StorageRequest::Get {
                id: format!(
                    "desktop:{app}:{}:quick",
                    runtime.engine().world().scene_id()
                ),
            })
            .unwrap();
        let mut save: Value = serde_json::from_str(item["json"].as_str().unwrap()).unwrap();
        save["checksum"] = json!("0".repeat(64));
        item["json"] = json!(serde_json::to_string(&save).unwrap());
        // The storage layer validates envelope metadata; the simulation owns
        // checksum/solver validation. Rejection must leave the live state intact.
        item.as_object_mut().unwrap().remove("revision");
        store
            .execute(StorageRequest::Put {
                item,
                expected_revision: SlotRevisionGuard::Unchecked,
            })
            .unwrap();
        assert!(runtime.restore_slot(&store, app).is_err());
        assert!(runtime.read_slot(&store, app).is_err());
        assert_eq!(runtime.observation().unwrap(), before);
    }
}
