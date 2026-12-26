//! Unified multi-dispatch conformance runner for all 13 `engine_features` CI conformance demos.
//!
//! Native usage:
//!   conformance_runner --demo <name> [--bundles]
//!   conformance_runner --list
//!
//! Wasm exports:
//!   - `run_demo(name)` multi-dispatch entry point
//!   - Individual `run_<demo>()` exports matching each original demo binary

#![allow(clippy::duplicate_mod)]

#[path = "conformance_demos/animation_blend_demo.rs"]
mod animation_blend_demo;
#[path = "conformance_demos/audio_mixer_demo.rs"]
mod audio_mixer_demo;
#[path = "conformance_demos/controller_conformance_demo.rs"]
mod controller_conformance_demo;
#[path = "conformance_demos/feature_demo.rs"]
mod feature_demo;
#[path = "conformance_demos/ik_demo.rs"]
mod ik_demo;
#[path = "conformance_demos/interaction_patterns.rs"]
mod interaction_patterns;
#[path = "conformance_demos/navigation_demo.rs"]
mod navigation_demo;
#[path = "conformance_demos/particles_demo.rs"]
mod particles_demo;
#[path = "conformance_demos/prefab_composition_demo.rs"]
mod prefab_composition_demo;
#[path = "conformance_demos/rig_camera_demo.rs"]
mod rig_camera_demo;
#[path = "conformance_demos/root_motion_demo.rs"]
mod root_motion_demo;
#[path = "conformance_demos/sequence_demo.rs"]
mod sequence_demo;
#[path = "conformance_demos/sprite_animation_demo.rs"]
mod sprite_animation_demo;

#[cfg(not(target_arch = "wasm32"))]
const DEMOS: &[&str] = &[
    "feature_demo",
    "interaction_patterns",
    "navigation_demo",
    "particles_demo",
    "sprite_animation_demo",
    "audio_mixer_demo",
    "sequence_demo",
    "prefab_composition_demo",
    "rig_camera_demo",
    "animation_blend_demo",
    "controller_conformance_demo",
    "root_motion_demo",
    "ik_demo",
];

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_feature_demo() -> String {
    feature_demo::run()
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_interaction_patterns() -> String {
    interaction_patterns::run()
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_navigation_demo() -> String {
    navigation_demo::run()
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_particles_demo() -> String {
    particles_demo::run()
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_sprite_animation_demo() -> String {
    sprite_animation_demo::run()
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_audio_mixer_demo() -> String {
    audio_mixer_demo::run()
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_audio_bundles() -> String {
    audio_mixer_demo::run_bundles()
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_sequence_demo() -> String {
    sequence_demo::run()
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_prefab_composition_demo() -> String {
    prefab_composition_demo::run()
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_rig_camera_demo() -> String {
    rig_camera_demo::run()
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_animation_blend_demo() -> String {
    animation_blend_demo::run()
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_controller_conformance() -> String {
    controller_conformance_demo::run()
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_root_motion_demo() -> String {
    root_motion_demo::run()
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_ik_demo() -> String {
    ik_demo::run()
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_demo(name: &str) -> String {
    match name {
        "feature_demo" => run_feature_demo(),
        "interaction_patterns" => run_interaction_patterns(),
        "navigation_demo" => run_navigation_demo(),
        "particles_demo" => run_particles_demo(),
        "sprite_animation_demo" => run_sprite_animation_demo(),
        "audio_mixer_demo" => run_audio_mixer_demo(),
        "audio_bundles" => run_audio_bundles(),
        "sequence_demo" => run_sequence_demo(),
        "prefab_composition_demo" => run_prefab_composition_demo(),
        "rig_camera_demo" => run_rig_camera_demo(),
        "animation_blend_demo" => run_animation_blend_demo(),
        "controller_conformance_demo" => run_controller_conformance(),
        "root_motion_demo" => run_root_motion_demo(),
        "ik_demo" => run_ik_demo(),
        other => serde_json::json!({
            "ok": false,
            "error": format!("Unknown engine_features conformance demo: {other}"),
        })
        .to_string(),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    let mut args = std::env::args().skip(1);
    let mut demo: Option<String> = None;
    let mut bundles = false;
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
            "--bundles" => {
                bundles = true;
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
        eprintln!("Usage: conformance_runner --demo <name> [--bundles] | --list");
        std::process::exit(2);
    };
    let dispatch = if name == "audio_mixer_demo" && bundles {
        "audio_bundles"
    } else {
        name.as_str()
    };
    if dispatch != "audio_bundles" && !DEMOS.contains(&dispatch) {
        eprintln!(
            "Unknown engine_features conformance demo: {name}\nAvailable: {}",
            DEMOS.join(", ")
        );
        std::process::exit(2);
    }
    println!("{}", run_demo(dispatch));
}

#[cfg(target_arch = "wasm32")]
fn main() {}
