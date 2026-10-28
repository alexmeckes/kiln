//! Exact scalar instance table / analytic burst cross-target fixture; no renderer.
use engine_model::instances::{InstanceBurst, InstanceTable, burst_transform};
use serde_json::json;
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn instance_vectors() -> String {
    let mut source: InstanceBurst =
        serde_json::from_str(include_str!("../../../test-assets/instances/burst.json")).unwrap();
    let restored: InstanceBurst =
        serde_json::from_slice(&serde_json::to_vec(&source).unwrap()).unwrap();
    assert_eq!(source, restored);
    let mut vectors = Vec::new();
    for start_tick in [
        0,
        16_777_216,
        60_000_000,
        100_000_000,
        9_007_199_254_740_000,
    ] {
        source.bursts[0].start_tick = start_tick;
        for age in [0, 1, 19, 39, 40, 49, 59, 60, 79, 80, 600, 100_000_000] {
            for frac in [0., 0.25, 0.5, 1.] {
                for i in 0..source.bursts[0].count {
                    let absolute = start_tick + age;
                    let t = burst_transform(
                        &source.bursts[0],
                        &source.surface,
                        i,
                        absolute - source.bursts[0].start_tick,
                        frac,
                    )
                    .unwrap();
                    let bits: Vec<_> = t
                        .position
                        .into_iter()
                        .chain(t.rotation)
                        .chain([t.scale, t.fade])
                        .map(f32::to_bits)
                        .collect();
                    vectors.push(json!([start_tick, absolute, frac, i, bits]));
                }
            }
        }
    }
    let original = include_bytes!("../../../test-assets/instances/pile.instances");
    let table = InstanceTable::decode(original).unwrap();
    assert_eq!(&table.encode().unwrap(), original);
    json!({"table_records":table.records.len(),"vectors":vectors,"restore_equal":source.surface==restored.surface}).to_string()
}
fn main() {
    #[cfg(not(target_arch = "wasm32"))]
    println!("{}", instance_vectors());
}
