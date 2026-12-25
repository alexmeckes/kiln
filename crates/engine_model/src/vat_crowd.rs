//! Declarative scene component for GPU Vertex Animation Texture (VAT) instanced crowds.
use serde::{Deserialize, Serialize};

pub const VAT_CROWD: &str = "engine.vat_crowd@1";
pub const MAX_VAT_CROWD_INSTANCES: usize = 16_384;
pub const MAX_VAT_CROWD_ENTITIES: usize = 32;
pub const MAX_VAT_SCENE_INSTANCES: usize = 65_536;

fn default_rotation() -> [f32; 4] {
    [0.0, 0.0, 0.0, 1.0]
}

fn default_scale() -> [f32; 3] {
    [1.0, 1.0, 1.0]
}

fn default_speed() -> f32 {
    1.0
}

fn default_tint() -> [f32; 4] {
    [1.0, 1.0, 1.0, 1.0]
}

fn default_visible() -> bool {
    true
}

#[inline]
fn translation_valid(v: &[f32; 3]) -> bool {
    v.iter().all(|x| x.is_finite() && x.abs() <= 100_000.0)
}

#[inline]
fn scale_valid(v: &[f32; 3]) -> bool {
    v.iter().all(|x| x.is_finite() && *x > 0.0 && *x <= 1_000.0)
}

#[inline]
fn rotation_unit_valid(rotation: &[f32; 4]) -> bool {
    if !rotation.iter().all(|x| x.is_finite()) {
        return false;
    }
    let norm_sq = f64::from(rotation[0]) * f64::from(rotation[0])
        + f64::from(rotation[1]) * f64::from(rotation[1])
        + f64::from(rotation[2]) * f64::from(rotation[2])
        + f64::from(rotation[3]) * f64::from(rotation[3]);
    if (0.999_800_02..=1.000_199_98).contains(&norm_sq) {
        return true;
    }
    let norm = libm::sqrt(norm_sq);
    norm.is_finite() && (norm - 1.0).abs() <= 1e-4
}

#[inline]
fn tint_valid(tint: &[f32; 4]) -> bool {
    tint[0].is_finite()
        && (0.0..=16.0).contains(&tint[0])
        && tint[1].is_finite()
        && (0.0..=16.0).contains(&tint[1])
        && tint[2].is_finite()
        && (0.0..=16.0).contains(&tint[2])
        && tint[3].is_finite()
        && (0.0..=1.0).contains(&tint[3])
}

/// Per-instance authoring record inside [`VatCrowd`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VatCrowdEntry {
    pub translation: [f32; 3],
    #[serde(default = "default_rotation")]
    pub rotation: [f32; 4],
    #[serde(default = "default_scale")]
    pub scale: [f32; 3],
    #[serde(default)]
    pub clip_index: u16,
    #[serde(default)]
    pub phase: f32,
    #[serde(default = "default_speed")]
    pub speed: f32,
    #[serde(default = "default_tint")]
    pub tint: [f32; 4],
    #[serde(default = "default_visible")]
    pub visible: bool,
}

impl Default for VatCrowdEntry {
    fn default() -> Self {
        Self {
            translation: [0.0, 0.0, 0.0],
            rotation: default_rotation(),
            scale: default_scale(),
            clip_index: 0,
            phase: 0.0,
            speed: default_speed(),
            tint: default_tint(),
            visible: default_visible(),
        }
    }
}

impl VatCrowdEntry {
    pub fn validate(&self) -> Result<(), String> {
        if !translation_valid(&self.translation) {
            return Err("VAT crowd entry translation must be finite within +/-100000".into());
        }
        if !rotation_unit_valid(&self.rotation) {
            return Err("VAT crowd entry rotation must be a finite unit quaternion".into());
        }
        if !scale_valid(&self.scale) {
            return Err("VAT crowd entry scale must be finite and within (0, 1000]".into());
        }
        if !self.phase.is_finite() || self.phase.abs() > 10_000.0 {
            return Err("VAT crowd entry phase must be finite within +/-10000".into());
        }
        if !self.speed.is_finite() || self.speed.abs() > 100.0 {
            return Err("VAT crowd entry speed must be finite within +/-100".into());
        }
        if !tint_valid(&self.tint) {
            return Err(
                "VAT crowd entry tint RGB must be within [0, 16] and alpha within [0, 1]".into(),
            );
        }
        Ok(())
    }
}

/// Declarative GPU VAT instanced crowd component (`engine.vat_crowd@1`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VatCrowd {
    pub atlas_asset: String,
    #[serde(default)]
    pub instances: Vec<VatCrowdEntry>,
    #[serde(default = "default_visible")]
    pub cast_shadows: bool,
}

impl VatCrowd {
    pub fn validate(&self) -> Result<(), String> {
        if !crate::is_lowercase_sha256(&self.atlas_asset) {
            return Err(
                "VAT crowd atlas_asset must be a 64-character lowercase SHA-256 content ID".into(),
            );
        }
        if self.instances.len() > MAX_VAT_CROWD_INSTANCES {
            return Err(format!(
                "VAT crowd may contain at most {MAX_VAT_CROWD_INSTANCES} instances"
            ));
        }
        for (index, entry) in self.instances.iter().enumerate() {
            entry
                .validate()
                .map_err(|msg| format!("VAT crowd instance {index}: {msg}"))?;
        }
        Ok(())
    }
}

pub(crate) fn register(registry: &mut crate::ComponentRegistry) {
    use crate::{
        AssetKind, AssetPathSegment as Path, AssetReferenceDeclaration as Reference, Diagnostic,
    };
    registry
        .register::<VatCrowd>(
            VAT_CROWD,
            crate::parse_static_json(
                r#"{"requires":["engine.transform3d@1"],"fields":{"atlas_asset":{"type":"asset","kind":"vat_atlas"},"cast_shadows":{"type":"boolean","default":true},"instances":{"type":"array","max_items":16384,"items":{"translation":"finite float3 within +/-100000","rotation":"unit quaternion XYZW","scale":"positive finite float3 <= 1000","clip_index":"u16","phase":"finite f32 within +/-10000","speed":{"type":"number","range":[-100,100],"default":1.0},"tint":{"type":"array","length":4,"default":[1,1,1,1]},"visible":{"type":"boolean","default":true}}}},"limits":{"crowds":32,"instances_per_crowd":16384,"scene_instances":65536},"state_class":"A; KVAT1 atlas S; GPU instance buffers D"}"#,
            ),
            VatCrowd::validate,
        )
        .expect("unique vat_crowd");
    registry
        .register_component_asset_references(
            VAT_CROWD,
            vec![Reference::new(
                AssetKind::VatAtlas,
                [Path::field("atlas_asset")],
            )],
        )
        .expect("vat_crowd references");
    registry
        .register_scene_validator("engine.vat_crowd.scene_limits@1", |scene| {
            let mut crowds = 0usize;
            let mut total_instances = 0usize;
            for entity in scene.entities.values() {
                if let Some(crowd) = entity
                    .components
                    .get(VAT_CROWD)
                    .and_then(|v| VatCrowd::deserialize(v).ok())
                {
                    crowds += 1;
                    total_instances = total_instances.saturating_add(crowd.instances.len());
                }
            }
            if crowds > MAX_VAT_CROWD_ENTITIES || total_instances > MAX_VAT_SCENE_INSTANCES {
                vec![Diagnostic::new(
                    "vat_crowd_scene_limit",
                    "/entities",
                    format!(
                        "Scene exceeds {MAX_VAT_CROWD_ENTITIES} VAT crowd entities or {MAX_VAT_SCENE_INSTANCES} total VAT crowd instances"
                    ),
                )]
            } else {
                Vec::new()
            }
        })
        .expect("unique scene vat_crowd limits");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AssetKind, Scene};
    use serde_json::json;

    fn valid_hash() -> String {
        "a".repeat(64)
    }

    #[test]
    fn vat_crowd_defaults_and_validation() {
        let raw = json!({
            "atlas_asset": valid_hash(),
            "instances": [
                { "translation": [1.0, 0.0, -2.0] },
                {
                    "translation": [3.0, 0.5, 4.0],
                    "rotation": [0.0, 0.70710677, 0.0, 0.70710677],
                    "scale": [1.2, 1.2, 1.2],
                    "clip_index": 1,
                    "phase": 0.42,
                    "speed": 1.5,
                    "tint": [0.8, 0.9, 1.0, 1.0],
                    "visible": true
                }
            ]
        });
        let crowd: VatCrowd = serde_json::from_value(raw).unwrap();
        assert!(crowd.cast_shadows);
        assert_eq!(crowd.instances.len(), 2);
        assert_eq!(
            crowd.instances[0],
            VatCrowdEntry {
                translation: [1.0, 0.0, -2.0],
                ..VatCrowdEntry::default()
            }
        );
        crowd.validate().unwrap();
    }

    #[test]
    fn vat_crowd_rejects_invalid_fields() {
        let mut bad = VatCrowd {
            atlas_asset: "not-a-hash".into(),
            instances: vec![VatCrowdEntry::default()],
            cast_shadows: true,
        };
        assert!(bad.validate().is_err());

        bad.atlas_asset = valid_hash();
        bad.instances[0].rotation = [0.0, 0.0, 0.0, 0.0];
        assert!(bad.validate().is_err());

        bad.instances[0].rotation = [0.0, 0.0, 0.0, 1.0];
        bad.instances[0].scale = [1.0, 0.0, 1.0];
        assert!(bad.validate().is_err());

        bad.instances[0].scale = [1.0, -1.0, 1.0];
        assert!(bad.validate().is_err());

        bad.instances[0].scale = [1.0, 1.0, 1.0];
        bad.instances[0].phase = f32::NAN;
        assert!(bad.validate().is_err());

        bad.instances[0].phase = 0.25;
        bad.instances[0].speed = f32::INFINITY;
        assert!(bad.validate().is_err());

        bad.instances[0].speed = 1.0;
        bad.instances[0].tint = [1.0, 1.0, 1.0, 1.5];
        assert!(bad.validate().is_err());

        bad.instances[0].tint = [1.0, 1.0, 1.0, 1.0];
        bad.instances = vec![VatCrowdEntry::default(); MAX_VAT_CROWD_INSTANCES + 1];
        assert!(bad.validate().is_err());
    }

    #[test]
    fn vat_crowd_scene_validation_and_asset_references() {
        let hash = valid_hash();
        let scene_json = json!({
            "schema_version": 1,
            "id": "00000000-0000-4000-8000-000000000001",
            "label": "vat-test",
            "entities": {
                "00000000-0000-4000-8000-000000000002": {
                    "label": "crowd",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {
                            "translation": [0.0, 0.0, 0.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        },
                        "engine.vat_crowd@1": {
                            "atlas_asset": hash,
                            "instances": [
                                { "translation": [0.0, 0.0, 0.0], "clip_index": 0, "phase": 0.1 }
                            ]
                        }
                    }
                }
            }
        });
        let scene = Scene::from_json(&scene_json.to_string()).unwrap();
        let registry = crate::default_registry();
        let entity = scene.entities.values().next().unwrap();
        let refs = registry.entity_asset_references(entity).unwrap();
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].kind, AssetKind::VatAtlas);
        assert_eq!(refs[0].field, "/atlas_asset");
        assert_eq!(refs[0].asset_id, valid_hash());

        // Missing transform3d must be rejected.
        let mut no_transform = scene.clone();
        no_transform
            .entities
            .values_mut()
            .next()
            .unwrap()
            .components
            .remove(crate::TRANSFORM);
        assert!(!no_transform.validate().is_empty());
    }
}
