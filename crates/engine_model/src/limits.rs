//! Configurable, bounded resource budgets and target-aware presets (`web`, `desktop`, `high`).
//!
//! Keeps hardware/ABI limits separate from authoring and memory budgets so projects can
//! scale texture caches, mesh budgets, animation clips/joints, and entity counts via
//! `engine.toml`'s `[limits]` section without editing engine constants.

use serde::{Deserialize, Serialize};

/// High OOM safety ceilings enforced regardless of project preset or override.
pub const HARD_MAX_TEXTURE_CACHE_MB: u32 = 4096;
pub const HARD_MAX_MESH_CACHE_MB: u32 = 4096;
pub const HARD_MAX_TEXTURE_DIMENSION: u32 = 8192;
pub const HARD_MAX_DECODED_TEXTURE_MB: u32 = 256;
pub const HARD_MAX_MATERIAL_BINDINGS: u32 = 16_384;
pub const HARD_MAX_MESH_PARTS: u32 = 65_536;
pub const HARD_MAX_RIG_CLIPS: u32 = 256;
pub const HARD_MAX_RIG_JOINTS: u32 = 256;
pub const HARD_MAX_RIG_KEYS: u32 = 1_048_576;
pub const HARD_MAX_ENTITIES: u32 = 65_536;
pub const HARD_MAX_GLB_MB: u32 = 512;
pub const HARD_MAX_EXPORT_MB: u32 = 4096;

/// Target-aware resource budget preset.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LimitsPreset {
    /// Conservative WebGL2 / browser tab defaults.
    #[default]
    Web,
    /// Generous native desktop (Metal / DX12 / Vulkan) defaults.
    Desktop,
    /// Large worlds and high-resolution 4K+ authoring budgets.
    High,
}

impl LimitsPreset {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Web => "web",
            Self::Desktop => "desktop",
            Self::High => "high",
        }
    }

    pub fn parse_name(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "web" => Ok(Self::Web),
            "desktop" => Ok(Self::Desktop),
            "high" => Ok(Self::High),
            other => Err(format!(
                "Unknown limits preset '{other}'; expected one of: web, desktop, high"
            )),
        }
    }
}

/// Concrete resolved resource budgets consumed by the renderer, asset pipeline, and CLI.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct ResourceLimits {
    pub preset: LimitsPreset,
    /// GPU texture cache budget in MiB (`16..=4096`).
    pub texture_cache_mb: u32,
    /// GPU/CPU resident mesh + source GLB cache budget in MiB (`16..=4096`).
    pub mesh_cache_mb: u32,
    /// Maximum single texture width/height (`256..=8192`, further clamped to GPU adapter limit).
    pub max_texture_dimension: u32,
    /// Maximum uncompressed RGBA8 decoded size for a single texture in MiB (`4..=256`).
    pub max_decoded_texture_mb: u32,
    /// Maximum concurrent material/texture bind groups (`256..=16384`).
    pub max_material_bindings: u32,
    /// Maximum resident mesh primitive parts (`1024..=65536`).
    pub max_mesh_parts: u32,
    /// Automatically evict least-recently-used inactive external textures when cache fills.
    pub lru_evict_textures: bool,
    /// Maximum named clips per `engine.rig@1` (`1..=256`).
    pub max_rig_clips: u32,
    /// Maximum joints per `engine.rig@1` (`1..=256`, matching the 256-joint GPU skinning UBO).
    pub max_rig_joints: u32,
    /// Maximum total keyframes across a rig clip bank (`1024..=1048576`).
    pub max_rig_keys: u32,
    /// Maximum entities per scene (`64..=65536`).
    pub max_entities: u32,
    /// Maximum GLB asset source bytes in MiB (`4..=512`).
    pub max_glb_mb: u32,
    /// Maximum export bundle size in MiB (`16..=4096`).
    pub max_export_mb: u32,
}

impl Default for ResourceLimits {
    fn default() -> Self {
        #[cfg(target_arch = "wasm32")]
        {
            Self::for_preset(LimitsPreset::Web)
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            Self::for_preset(LimitsPreset::Desktop)
        }
    }
}

impl ResourceLimits {
    pub const fn for_preset(preset: LimitsPreset) -> Self {
        match preset {
            LimitsPreset::Web => Self {
                preset,
                texture_cache_mb: 256,
                mesh_cache_mb: 256,
                max_texture_dimension: 4096,
                max_decoded_texture_mb: 64,
                max_material_bindings: 4096,
                max_mesh_parts: 16_384,
                lru_evict_textures: true,
                max_rig_clips: 128,
                max_rig_joints: 256,
                max_rig_keys: 524_288,
                max_entities: 4096,
                max_glb_mb: 64,
                max_export_mb: 256,
            },
            LimitsPreset::Desktop => Self {
                preset,
                texture_cache_mb: 512,
                mesh_cache_mb: 512,
                max_texture_dimension: 4096,
                max_decoded_texture_mb: 64,
                max_material_bindings: 4096,
                max_mesh_parts: 16_384,
                lru_evict_textures: true,
                max_rig_clips: 256,
                max_rig_joints: 256,
                max_rig_keys: 1_048_576,
                max_entities: 16_384,
                max_glb_mb: 128,
                max_export_mb: 1024,
            },
            LimitsPreset::High => Self {
                preset,
                texture_cache_mb: 1024,
                mesh_cache_mb: 1024,
                max_texture_dimension: 8192,
                max_decoded_texture_mb: 256,
                max_material_bindings: 8192,
                max_mesh_parts: 32_768,
                lru_evict_textures: true,
                max_rig_clips: 256,
                max_rig_joints: 256,
                max_rig_keys: 1_048_576,
                max_entities: 32_768,
                max_glb_mb: 256,
                max_export_mb: 2048,
            },
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        let check = |field: &str, value: u32, min: u32, max: u32| -> Result<(), String> {
            if !(min..=max).contains(&value) {
                return Err(format!(
                    "[limits].{field} must be in {min}..={max} (got {value})"
                ));
            }
            Ok(())
        };
        check(
            "texture_cache_mb",
            self.texture_cache_mb,
            16,
            HARD_MAX_TEXTURE_CACHE_MB,
        )?;
        check(
            "mesh_cache_mb",
            self.mesh_cache_mb,
            16,
            HARD_MAX_MESH_CACHE_MB,
        )?;
        check(
            "max_texture_dimension",
            self.max_texture_dimension,
            256,
            HARD_MAX_TEXTURE_DIMENSION,
        )?;
        check(
            "max_decoded_texture_mb",
            self.max_decoded_texture_mb,
            4,
            HARD_MAX_DECODED_TEXTURE_MB,
        )?;
        check(
            "max_material_bindings",
            self.max_material_bindings,
            256,
            HARD_MAX_MATERIAL_BINDINGS,
        )?;
        check(
            "max_mesh_parts",
            self.max_mesh_parts,
            1024,
            HARD_MAX_MESH_PARTS,
        )?;
        check("max_rig_clips", self.max_rig_clips, 1, HARD_MAX_RIG_CLIPS)?;
        check(
            "max_rig_joints",
            self.max_rig_joints,
            1,
            HARD_MAX_RIG_JOINTS,
        )?;
        check("max_rig_keys", self.max_rig_keys, 1024, HARD_MAX_RIG_KEYS)?;
        check("max_entities", self.max_entities, 64, HARD_MAX_ENTITIES)?;
        check("max_glb_mb", self.max_glb_mb, 4, HARD_MAX_GLB_MB)?;
        check("max_export_mb", self.max_export_mb, 16, HARD_MAX_EXPORT_MB)?;
        Ok(())
    }

    #[inline]
    pub const fn texture_cache_bytes(&self) -> usize {
        (self.texture_cache_mb as usize).saturating_mul(1024 * 1024)
    }

    #[inline]
    pub const fn mesh_cache_bytes(&self) -> usize {
        (self.mesh_cache_mb as usize).saturating_mul(1024 * 1024)
    }

    #[inline]
    pub const fn max_decoded_texture_bytes(&self) -> usize {
        (self.max_decoded_texture_mb as usize).saturating_mul(1024 * 1024)
    }

    #[inline]
    pub const fn max_glb_bytes(&self) -> usize {
        (self.max_glb_mb as usize).saturating_mul(1024 * 1024)
    }

    #[inline]
    pub const fn max_export_bytes(&self) -> usize {
        (self.max_export_mb as usize).saturating_mul(1024 * 1024)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_validate_and_scale_monotonically() {
        let web = ResourceLimits::for_preset(LimitsPreset::Web);
        let desktop = ResourceLimits::for_preset(LimitsPreset::Desktop);
        let high = ResourceLimits::for_preset(LimitsPreset::High);

        assert!(web.validate().is_ok());
        assert!(desktop.validate().is_ok());
        assert!(high.validate().is_ok());

        assert!(web.texture_cache_mb <= desktop.texture_cache_mb);
        assert!(desktop.texture_cache_mb <= high.texture_cache_mb);
        assert!(web.mesh_cache_mb <= desktop.mesh_cache_mb);
        assert!(desktop.mesh_cache_mb <= high.mesh_cache_mb);
        assert!(web.max_entities <= desktop.max_entities);
        assert!(desktop.max_entities <= high.max_entities);
        // 4096x4096 RGBA8 = 64 MiB must fit cleanly under Web & Desktop decoded limits.
        assert!(web.max_decoded_texture_bytes() >= 4096 * 4096 * 4);
    }

    #[test]
    fn limits_validation_rejects_out_of_range_values() {
        let mut bad = ResourceLimits::for_preset(LimitsPreset::Desktop);
        bad.texture_cache_mb = HARD_MAX_TEXTURE_CACHE_MB + 1;
        assert!(bad.validate().unwrap_err().contains("texture_cache_mb"));

        let mut bad_dim = ResourceLimits::for_preset(LimitsPreset::Desktop);
        bad_dim.max_texture_dimension = 128;
        assert!(
            bad_dim
                .validate()
                .unwrap_err()
                .contains("max_texture_dimension")
        );

        let mut bad_joints = ResourceLimits::for_preset(LimitsPreset::Desktop);
        bad_joints.max_rig_joints = 512;
        assert!(
            bad_joints
                .validate()
                .unwrap_err()
                .contains("max_rig_joints")
        );
    }

    #[test]
    fn preset_parsing_is_case_insensitive_and_actionable() {
        assert_eq!(LimitsPreset::parse_name("web").unwrap(), LimitsPreset::Web);
        assert_eq!(
            LimitsPreset::parse_name("Desktop").unwrap(),
            LimitsPreset::Desktop
        );
        assert_eq!(
            LimitsPreset::parse_name("HIGH").unwrap(),
            LimitsPreset::High
        );
        let err = LimitsPreset::parse_name("ultra").unwrap_err();
        assert!(err.contains("web, desktop, high"));
    }
}
