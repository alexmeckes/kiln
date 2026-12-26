//! Unified multi-dispatch conformance runner for all 3 `engine_physics` CI conformance demos.
//!
//! Native usage:
//!   physics_conformance_runner --demo <name>
//!   physics_conformance_runner --list
//!
//! Wasm exports:
//!   - `run_demo(name)` multi-dispatch entry point
//!   - Individual `run_<demo>()` exports matching each original demo binary

#![allow(clippy::duplicate_mod)]

#[path = "conformance_demos/character_motion_demo.rs"]
mod character_motion_demo;
#[path = "conformance_demos/navigation_character_demo.rs"]
mod navigation_character_demo;
#[path = "conformance_demos/root_motion_character_demo.rs"]
mod root_motion_character_demo;

#[cfg(not(target_arch = "wasm32"))]
const DEMOS: &[&str] = &[
    "character_motion_demo",
    "navigation_character_demo",
    "root_motion_character_demo",
];

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_character_motion_demo() -> String {
    character_motion_demo::run()
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_navigation_character_demo() -> String {
    navigation_character_demo::run()
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_root_motion_character_demo() -> String {
    root_motion_character_demo::run()
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_demo(name: &str) -> String {
    match name {
        "character_motion_demo" => run_character_motion_demo(),
        "navigation_character_demo" => run_navigation_character_demo(),
        "root_motion_character_demo" => run_root_motion_character_demo(),
        other => serde_json::json!({
            "ok": false,
            "error": format!("Unknown engine_physics conformance demo: {other}"),
        })
        .to_string(),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    let mut args = std::env::args().skip(1);
    let mut demo: Option<String> = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--list" => {
                for name in DEMOS {
                    println!("{name}");
                }
                return;
            }
            "--demo" => {
                let Some(value) = args.next() else {
                    eprintln!("Missing value for --demo");
                    std::process::exit(2);
                };
                demo = Some(value);
            }
            other if demo.is_none() && !other.starts_with('-') => {
                demo = Some(other.to_string());
            }
            other => {
                eprintln!("Unknown argument: {other}");
                std::process::exit(2);
            }
        }
    }
    let Some(name) = demo else {
        eprintln!("Usage: physics_conformance_runner --demo <name> | --list");
        std::process::exit(2);
    };
    if !DEMOS.contains(&name.as_str()) {
        eprintln!(
            "Unknown engine_physics conformance demo: {name}\nAvailable: {}",
            DEMOS.join(", ")
        );
        std::process::exit(2);
    }
    println!("{}", run_demo(&name));
}

#[cfg(target_arch = "wasm32")]
fn main() {}
