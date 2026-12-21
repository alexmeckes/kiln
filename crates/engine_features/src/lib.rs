//! Reusable deterministic animation, UI, audio transport, input mapping and prefabs.
//! Browser device APIs remain in the host; checkpointed intent lives in the kernel.
//! Domain modules implement mechanisms; `composition/` installs the default bundle.
#![forbid(unsafe_code)]
pub mod animation;
pub mod animation_blend;
pub mod animation_controller;
pub mod animation_machine;
pub mod audio;
pub mod audio_mixer;
pub mod behavior;
pub mod behavior_animation;
pub mod camera;
pub mod camera_composition;
pub mod camera_composition_obstruction;
pub mod camera_shake2d;
pub mod camera_shake3d;
pub mod chunked_tiles;
mod composition;
pub use chunked_tiles::*;
mod dormancy;
pub mod foot_plant;
pub mod full_body_ik;
pub mod gpu_particles;
pub mod grid;
pub mod ik;
pub use full_body_ik::*;
pub mod input;
pub mod interaction;
pub mod morph_animation;
pub mod navigation;
pub mod navigation2d;
mod navigation_links;
mod navigation_mesh_prepare;
pub mod pose_constraints;
pub use navigation_links::{
    MAX_NAVIGATION_LINKS, NavigationLink, NavigationLinkKind, NavigationTraversalCapabilities,
    navigation_link_flight,
};
pub use navigation_mesh_prepare::{
    NavigationMeshBlocker, NavigationTriangleRecipe, PreparedTriangleNavigation,
    prepare_triangle_navigation,
};
pub mod motion_warp;
pub mod navigation_prepare;
pub mod parallel;
pub mod particles;
pub mod paths;
pub mod perception;
pub use perception::*;
pub mod prefab;
pub mod presentation_activity;
pub mod rig;
pub mod root_motion;
pub mod rules;
pub use motion_warp::*;
pub mod background;
pub mod runtime_tweens;
mod runtime_validation;
pub mod scene_layers;
pub mod script_vm;
pub mod sequence;
pub mod sequence_preview;
pub mod sequence_targets;
pub mod spatial_hash2d;
pub mod spatial_hash3d;
pub mod sprite_animation;
pub mod terrain;
pub mod tile_animation;
pub mod tiles;
pub mod trails;
pub mod transform_constraints;
pub mod ui;
pub mod ui_bitmap_font;
pub mod ui_control;
pub mod ui_drag;
pub mod ui_focus;
pub mod ui_grid;
pub mod ui_layout;
pub mod ui_locale;
pub mod ui_mask;
pub mod ui_motion;
mod ui_numeric;
pub mod ui_popup;
pub mod ui_progress;
pub mod ui_shaping;
mod ui_source;
pub mod ui_text;
pub mod ui_viewport;
pub mod ui_visual;
pub mod ui_world_anchor;
pub use ui_shaping::*;
pub mod ui_collection;
mod ui_collection_events;
pub use ui_collection_events::*;
mod ui_collection_presentation;
pub use ui_collection_presentation::*;
pub mod ui_widgets;
pub mod visual_preview;
pub mod world;
pub mod world_archive;
pub mod world_layer_archive;
pub use animation::*;
pub use animation_blend::*;
pub use animation_controller::*;
pub use animation_machine::*;
pub use audio::*;
pub use audio_mixer::*;
pub use behavior::*;
pub use behavior_animation::*;
pub use camera::*;
pub use camera_composition::*;
pub use camera_composition_obstruction::*;
pub use camera_shake2d::*;
pub use camera_shake3d::*;
pub use foot_plant::*;
pub use grid::*;
pub use ik::*;
pub use input::*;
pub use interaction::*;
pub use morph_animation::*;
pub use navigation::*;
pub use navigation_prepare::*;
pub use navigation2d::*;
pub use particles::*;
pub use paths::*;
pub use pose_constraints::*;
pub use prefab::*;
pub use rig::*;
pub use root_motion::*;
pub use rules::*;
pub use runtime_tweens::*;
pub use scene_layers::*;
pub use script_vm::*;
pub use sequence::*;
pub use spatial_hash2d::*;
pub use spatial_hash3d::*;
pub use sprite_animation::*;
pub use tile_animation::*;
pub use tiles::*;
pub use trails::*;
pub use transform_constraints::*;
pub use ui::*;
pub use ui_bitmap_font::*;
pub use ui_collection::*;
pub use ui_control::*;
pub use ui_drag::*;
pub use ui_focus::*;
pub use ui_grid::*;
pub use ui_layout::*;
pub use ui_locale::*;
pub use ui_mask::*;
pub use ui_motion::*;
pub use ui_popup::*;
pub use ui_progress::*;
pub use ui_text::*;
pub use ui_viewport::*;
pub use ui_visual::*;
pub use ui_widgets::*;
pub use ui_world_anchor::*;
pub use world::*;
pub use world_archive::{WORLD_ARCHIVE, WorldArchive};
pub use world_layer_archive::{WORLD_LAYER_ARCHIVE, WorldLayerArchive};
pub const ANIMATION: &str = "engine.animation@1";
pub const ANIMATION_STATE: &str = "engine.animation_state@1";
pub const UI: &str = "engine.ui@1";
pub const UI_STATE: &str = "engine.ui_state@1";
pub const AUDIO_SOURCE: &str = "engine.audio_source@1";
pub const AUDIO_STATE: &str = "engine.audio_state@1";
pub const INPUT_MAP: &str = "engine.input_map@1";
pub(crate) fn asset_id(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
struct ByteCounter(usize);
impl std::io::Write for ByteCounter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
pub(crate) fn json_byte_len<T: serde::Serialize>(value: &T) -> Result<usize, String> {
    let mut counter = ByteCounter(0);
    serde_json::to_writer(&mut counter, value).map_err(|e| e.to_string())?;
    Ok(counter.0)
}
/// Bounded process-local LRU cache for pure canonical source hashes.
/// Never checkpointed or registered as a world resource; exact typed source
/// equality guards every reuse.
type SourceHashEntry<K> = (Box<K>, String);

pub(crate) struct SourceHashCache<K> {
    entries: std::sync::OnceLock<std::sync::Mutex<Vec<SourceHashEntry<K>>>>,
}
impl<K> SourceHashCache<K> {
    pub(crate) const fn new() -> Self {
        Self {
            entries: std::sync::OnceLock::new(),
        }
    }
    pub(crate) fn get_or_compute<Q: ?Sized>(
        &self,
        key: &Q,
        matches: impl Fn(&K, &Q) -> bool,
        to_owned: impl FnOnce(&Q) -> K,
        compute: impl FnOnce(&Q) -> Result<String, String>,
    ) -> Result<String, String> {
        const CAPACITY: usize = 64;
        let cache = self
            .entries
            .get_or_init(|| std::sync::Mutex::new(Vec::new()));
        {
            let mut entries = cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(pos) = entries.iter().position(|(k, _)| matches(k.as_ref(), key)) {
                let last = entries.len() - 1;
                if pos != last {
                    let entry = entries.remove(pos);
                    entries.push(entry);
                }
                return Ok(entries[last].1.clone());
            }
        }
        let hash = compute(key)?;
        let owned = Box::new(to_owned(key));
        let mut entries = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = entries.iter().position(|(k, _)| matches(k.as_ref(), key)) {
            let last = entries.len() - 1;
            if pos != last {
                let entry = entries.remove(pos);
                entries.push(entry);
            }
            return Ok(entries[last].1.clone());
        }
        if entries.len() == CAPACITY {
            entries.remove(0);
        }
        entries.push((owned, hash.clone()));
        Ok(hash)
    }
    pub(crate) fn matches_hash<Q: ?Sized>(
        &self,
        key: &Q,
        expected: &str,
        matches: impl Fn(&K, &Q) -> bool,
        to_owned: impl FnOnce(&Q) -> K,
        compute: impl FnOnce(&Q) -> Result<String, String>,
    ) -> Result<bool, String> {
        const CAPACITY: usize = 64;
        let cache = self
            .entries
            .get_or_init(|| std::sync::Mutex::new(Vec::new()));
        {
            let mut entries = cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(pos) = entries.iter().position(|(k, _)| matches(k.as_ref(), key)) {
                let last = entries.len() - 1;
                if pos != last {
                    let entry = entries.remove(pos);
                    entries.push(entry);
                }
                return Ok(entries[last].1 == expected);
            }
        }
        let hash = compute(key)?;
        let eq = hash == expected;
        let owned = Box::new(to_owned(key));
        let mut entries = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = entries.iter().position(|(k, _)| matches(k.as_ref(), key)) {
            let last = entries.len() - 1;
            if pos != last {
                let entry = entries.remove(pos);
                entries.push(entry);
            }
            return Ok(entries[last].1 == expected);
        }
        if entries.len() == CAPACITY {
            entries.remove(0);
        }
        entries.push((owned, hash));
        Ok(eq)
    }
}
/// Default schema/validator bundle. It registers domain types without installing
/// their ticking systems. Assembly lives in `composition/types.rs`.
pub struct FeaturesTypesPlugin;

/// Default composed feature schedule. This convenience bundle is not a primitive;
/// its registration and reconciliation order live in `composition/runtime.rs`.
pub struct FeaturesPlugin;

/// UI declarations/validators for authoring without ticking systems. Does not
/// install input maps, animation, audio, navigation or physics. Use `UiPlugin`
/// instead for runtime ownership; do not combine with the full feature bundle.
pub struct UiTypesPlugin;

/// UI layout, controls, collections and locale runtime, including reconciliation
/// and save validation. Installs `UiTypesPlugin`. Actions and bound resources must
/// be supplied by the application before world admission.
pub struct UiPlugin;

/// Physical input-map declarations for authoring. Logical actions remain owned
/// by the application; use `InputPlugin` for runtime wiring validation.
pub struct InputTypesPlugin;

/// Input maps plus action checks at startup, reconciliation and restoration.
/// Hosts map samples with `map_inputs`; no per-tick device system is installed.
/// Input contexts and controller feedback remain separate opt-in plugins.
pub struct InputPlugin;

/// Register the shared typed property adapters without installing their component
/// owners, sequence playback or tween state. Preserves a previously installed
/// custom `SequenceTargetRegistry`; install custom adapters first.
pub struct PropertyTargetsPlugin;

/// Runtime property interpolation without sequence playback or other feature
/// domains. Requires `PropertyTargetsPlugin` (or a custom target registry) first.
/// Target component owners, clocks and ownership scopes are explicit choices.
pub struct TweenPlugin;

/// Audio source/mixer/environment declarations and validators without playback.
/// Does not install devices, physics, UI or other feature domains.
pub struct AudioTypesPlugin;

/// Shared source transport, cue mixing and music runtime with reconciliation and
/// save validation. Includes AudioTypesPlugin; hosts supply assets and devices.
pub struct AudioPlugin;

/// Authored transform and material clips, playback state and target validation.
pub struct AnimationTypesPlugin;

/// Tick-based clip playback with entity reconciliation, marker events and checkpoint validation.
pub struct AnimationPlugin;

/// Anchored prefab instance and composition metadata with their ownership checks.
/// Register the component owners used in each template separately.
pub struct PrefabTypesPlugin;
