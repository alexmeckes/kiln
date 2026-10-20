//! Compare complete reference validation with collecting and sorting its output.
use engine_model::{AssetKind, AssetPathSegment, AssetReferenceDeclaration, ComponentRegistry};
use serde_json::json;
use std::time::Instant;

fn main() -> Result<(), String> {
    let name = "fixture.assets@1";
    let mut registry = ComponentRegistry::new();
    registry.register_raw(name, json!({}), |_, _| vec![])?;
    registry.register_component_asset_references(
        name,
        vec![AssetReferenceDeclaration::new(
            AssetKind::Texture,
            vec![
                AssetPathSegment::field("items"),
                AssetPathSegment::array_items(4096),
            ],
        )],
    )?;
    let mut cases = Vec::new();
    for count in [1, 32, 512] {
        let value = json!({"items":vec!["a".repeat(64);count]});
        let mut samples = [Vec::new(), Vec::new()];
        for pass in 0..12 {
            for mode in if pass % 2 == 0 { [0, 1] } else { [1, 0] } {
                let start = Instant::now();
                for _ in 0..1000 {
                    let value = std::hint::black_box(&value);
                    if mode == 0 {
                        let references = registry
                            .component_asset_references(name, value)
                            .map_err(|e| format!("{e:?}"))?;
                        if references.len() != count {
                            return Err("Incomplete reference list".into());
                        }
                        std::hint::black_box(references);
                    } else if !registry.validate_component(name, value).is_empty() {
                        return Err("Validation failed".into());
                    }
                }
                samples[mode].push(start.elapsed().as_secs_f64() * 1e6 / 1000.);
            }
        }
        for times in &mut samples {
            times.sort_by(f64::total_cmp);
        }
        cases.push(json!({"references":count,"collect_median_us":samples[0][6],"validate_median_us":samples[1][6]}));
    }
    println!(
        "{}",
        json!({"scope":"Same-process alternating complete typed reference traversal; collection versus validation-only; no whole-frame or GPU claim","samples":12,"calls_per_sample":1000,"cases":cases})
    );
    Ok(())
}
