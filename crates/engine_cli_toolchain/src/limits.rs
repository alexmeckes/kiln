//! Configurable `[limits]` section for `engine.toml` with target-aware presets (`web`,
//! `desktop`, `high`) and per-field overrides.
//!
//! Kept dependency-light in `engine_cli_toolchain` (zero dependency on `engine_model`) so
//! `engine_cli_toolchain` continues compiling in parallel with the core engine crates.

use crate::CliError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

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

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LimitsPreset {
    #[default]
    Web,
    Desktop,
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
                "engine.toml [limits].preset '{other}' is unknown; expected web, desktop, or high"
            )),
        }
    }
}

/// Optional `[limits]` section in `engine.toml`. Omitted fields inherit from `preset`
/// (or platform default when `preset` itself is omitted).
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct LimitsSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<LimitsPreset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture_cache_mb: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh_cache_mb: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_texture_dimension: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_decoded_texture_mb: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_material_bindings: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_mesh_parts: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lru_evict_textures: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_rig_clips: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_rig_joints: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_rig_keys: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_entities: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_glb_mb: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_export_mb: Option<u32>,
}

/// Fully resolved resource limits computed from `LimitsSettings`.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ResolvedLimits {
    pub preset: LimitsPreset,
    pub texture_cache_mb: u32,
    pub mesh_cache_mb: u32,
    pub max_texture_dimension: u32,
    pub max_decoded_texture_mb: u32,
    pub max_material_bindings: u32,
    pub max_mesh_parts: u32,
    pub lru_evict_textures: bool,
    pub max_rig_clips: u32,
    pub max_rig_joints: u32,
    pub max_rig_keys: u32,
    pub max_entities: u32,
    pub max_glb_mb: u32,
    pub max_export_mb: u32,
}

impl ResolvedLimits {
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

    pub fn to_json(self) -> Value {
        json!({
            "preset": self.preset.as_str(),
            "texture_cache_mb": self.texture_cache_mb,
            "mesh_cache_mb": self.mesh_cache_mb,
            "max_texture_dimension": self.max_texture_dimension,
            "max_decoded_texture_mb": self.max_decoded_texture_mb,
            "max_material_bindings": self.max_material_bindings,
            "max_mesh_parts": self.max_mesh_parts,
            "lru_evict_textures": self.lru_evict_textures,
            "max_rig_clips": self.max_rig_clips,
            "max_rig_joints": self.max_rig_joints,
            "max_rig_keys": self.max_rig_keys,
            "max_entities": self.max_entities,
            "max_glb_mb": self.max_glb_mb,
            "max_export_mb": self.max_export_mb,
        })
    }

    #[inline]
    pub const fn max_export_bytes(self) -> usize {
        (self.max_export_mb as usize).saturating_mul(1024 * 1024)
    }
}

impl LimitsSettings {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Resolve effective limits using `preset` (defaulting to `Desktop` on native hosts).
    pub fn resolve(self) -> ResolvedLimits {
        let base = ResolvedLimits::for_preset(self.preset.unwrap_or(LimitsPreset::Desktop));
        ResolvedLimits {
            preset: base.preset,
            texture_cache_mb: self.texture_cache_mb.unwrap_or(base.texture_cache_mb),
            mesh_cache_mb: self.mesh_cache_mb.unwrap_or(base.mesh_cache_mb),
            max_texture_dimension: self
                .max_texture_dimension
                .unwrap_or(base.max_texture_dimension),
            max_decoded_texture_mb: self
                .max_decoded_texture_mb
                .unwrap_or(base.max_decoded_texture_mb),
            max_material_bindings: self
                .max_material_bindings
                .unwrap_or(base.max_material_bindings),
            max_mesh_parts: self.max_mesh_parts.unwrap_or(base.max_mesh_parts),
            lru_evict_textures: self.lru_evict_textures.unwrap_or(base.lru_evict_textures),
            max_rig_clips: self.max_rig_clips.unwrap_or(base.max_rig_clips),
            max_rig_joints: self.max_rig_joints.unwrap_or(base.max_rig_joints),
            max_rig_keys: self.max_rig_keys.unwrap_or(base.max_rig_keys),
            max_entities: self.max_entities.unwrap_or(base.max_entities),
            max_glb_mb: self.max_glb_mb.unwrap_or(base.max_glb_mb),
            max_export_mb: self.max_export_mb.unwrap_or(base.max_export_mb),
        }
    }

    pub fn validate(self) -> Result<(), CliError> {
        let resolved = self.resolve();
        let check = |field: &str, value: u32, min: u32, max: u32| -> Result<(), CliError> {
            if !(min..=max).contains(&value) {
                return Err(CliError::new(
                    "invalid_manifest",
                    format!("engine.toml [limits].{field} must be in {min}..={max} (got {value})"),
                    json!({
                        "path": "engine.toml",
                        "field": format!("limits.{field}"),
                        "actual": value,
                        "minimum": min,
                        "maximum": max,
                    }),
                ));
            }
            Ok(())
        };
        check(
            "texture_cache_mb",
            resolved.texture_cache_mb,
            16,
            HARD_MAX_TEXTURE_CACHE_MB,
        )?;
        check(
            "mesh_cache_mb",
            resolved.mesh_cache_mb,
            16,
            HARD_MAX_MESH_CACHE_MB,
        )?;
        check(
            "max_texture_dimension",
            resolved.max_texture_dimension,
            256,
            HARD_MAX_TEXTURE_DIMENSION,
        )?;
        check(
            "max_decoded_texture_mb",
            resolved.max_decoded_texture_mb,
            4,
            HARD_MAX_DECODED_TEXTURE_MB,
        )?;
        check(
            "max_material_bindings",
            resolved.max_material_bindings,
            256,
            HARD_MAX_MATERIAL_BINDINGS,
        )?;
        check(
            "max_mesh_parts",
            resolved.max_mesh_parts,
            1024,
            HARD_MAX_MESH_PARTS,
        )?;
        check(
            "max_rig_clips",
            resolved.max_rig_clips,
            1,
            HARD_MAX_RIG_CLIPS,
        )?;
        check(
            "max_rig_joints",
            resolved.max_rig_joints,
            1,
            HARD_MAX_RIG_JOINTS,
        )?;
        check(
            "max_rig_keys",
            resolved.max_rig_keys,
            1024,
            HARD_MAX_RIG_KEYS,
        )?;
        check("max_entities", resolved.max_entities, 64, HARD_MAX_ENTITIES)?;
        check("max_glb_mb", resolved.max_glb_mb, 4, HARD_MAX_GLB_MB)?;
        check(
            "max_export_mb",
            resolved.max_export_mb,
            16,
            HARD_MAX_EXPORT_MB,
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_settings_defaults_omitted_and_presets_override_cleanly() {
        let def = LimitsSettings::default();
        assert!(def.is_default());
        assert!(def.validate().is_ok());

        let custom = LimitsSettings {
            preset: Some(LimitsPreset::High),
            texture_cache_mb: Some(2048),
            lru_evict_textures: Some(false),
            ..Default::default()
        };
        assert!(!custom.is_default());
        assert!(custom.validate().is_ok());
        let resolved = custom.resolve();
        assert_eq!(resolved.preset, LimitsPreset::High);
        assert_eq!(resolved.texture_cache_mb, 2048);
        assert_eq!(resolved.mesh_cache_mb, 1024);
        assert!(!resolved.lru_evict_textures);
    }

    #[test]
    fn limits_settings_rejects_out_of_bounds_values() {
        let bad = LimitsSettings {
            texture_cache_mb: Some(8192),
            ..Default::default()
        };
        let err = bad.validate().unwrap_err();
        assert_eq!(err.code, "invalid_manifest");
        assert!(err.message.contains("texture_cache_mb"));
    }
}
