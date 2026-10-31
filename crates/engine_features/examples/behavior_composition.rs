#[allow(dead_code)]
#[path = "support/behavior_hierarchy.rs"]
mod hierarchy;
#[path = "support/behavior_regions.rs"]
mod regions;
#[allow(dead_code)]
#[path = "support/behavior_tree.rs"]
mod tree;
use engine_core::InputState;
use serde_json::{Value, json};
fn run() -> Result<Value, String> {
    let mut cases = Vec::new();
    for kind in ["hierarchy", "tree_complete", "tree_cancel", "tree_timeout"] {
        let mut e = if kind == "hierarchy" {
            hierarchy::builder().build(hierarchy::scene(), 17)?
        } else {
            tree::builder().build(tree::scene(tree::tree()), 17)?
        };
        e.step(if kind == "hierarchy" {
            hierarchy::input("chase")
        } else {
            tree::input("go")
        })?;
        let checkpoint = e.checkpoint()?;
        let parsed =
            serde_json::from_str(&serde_json::to_string(&checkpoint).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
        let mut restored = e.restored_candidate(parsed)?;
        let mut frames = Vec::new();
        for tick in 0..30 {
            let action = if kind == "hierarchy" {
                match tick {
                    0 => "patrol",
                    6 => "restart",
                    8 => "chase",
                    10 => "die",
                    _ => "",
                }
            } else {
                match tick {
                    2 => "pause",
                    5 => "resume",
                    7 if kind == "tree_complete" => "done",
                    7 if kind == "tree_cancel" => "cancel",
                    _ => "",
                }
            };
            let input = if action.is_empty() {
                InputState::default()
            } else if kind == "hierarchy" {
                hierarchy::input(action)
            } else {
                tree::input(action)
            };
            e.step(input.clone())?;
            restored.step(input)?;
            if e.checkpoint()? != restored.checkpoint()? {
                return Err("Composition saved continuation differs".into());
            }
            frames.push(e.snapshot()?);
        }
        let resumed = e.dormant_candidate(e.world().tick() + 40)?;
        let restored = resumed.restored_candidate(resumed.checkpoint()?)?;
        if resumed.checkpoint()? != restored.checkpoint()? {
            return Err("Dormant composition differs".into());
        }
        cases.push(json!({"kind":kind,"initial_save":checkpoint,"frames":frames,"final":e.checkpoint()?,"dormant":resumed.checkpoint()?}));
    }
    Ok(json!({"cases":cases,"regions":regions::run()?}))
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_behavior_composition() -> String {
    serde_json::to_string(&run().expect("composition proof")).unwrap()
}
fn main() {
    println!("{}", run_behavior_composition());
}
