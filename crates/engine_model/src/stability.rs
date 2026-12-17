//! Pixel-presentation stability (docs/pixel-presentation.md, "Stability"):
//! entity and group pixel snapping, the dither fade on the Bayer lane and the
//! authored stable shadow box. All three are presentation-only; simulation
//! transforms are never touched.
use crate::{ComponentRegistry, Diagnostic, TRANSFORM};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::json;
use uuid::Uuid;

pub const PIXEL_SNAP: &str = "engine.pixel_snap@1";
pub const DITHER_FADE: &str = "engine.dither_fade@1";
/// Directional shadow map sizes an authored box may request.
pub const SHADOW_MAP_SIZES: [u32; 3] = [512, 1024, 2048];
/// Largest `bounds.center` component, metres.
pub const SHADOW_CENTER_LIMIT: f64 = 10_000.;
/// Allowed `bounds.radius`, metres.
pub const SHADOW_RADIUS_RANGE: (f64, f64) = (0.1, 1_000.);

/// Reference spelling must survive checkpoints and captures unchanged, so only
/// the canonical lowercase hyphenated form is accepted.
fn canonical_uuid<'de, D: Deserializer<'de>>(de: D) -> Result<Option<Uuid>, D::Error> {
    let Some(text) = Option::<String>::deserialize(de)? else {
        return Ok(None);
    };
    match Uuid::parse_str(&text) {
        Ok(uuid) if uuid.hyphenated().to_string() == text => Ok(Some(uuid)),
        _ => Err(serde::de::Error::custom(
            "group must be a lowercase, hyphenated UUID string or null",
        )),
    }
}

/// Snap this entity's world translation, or the group root's, to the view-plane
/// pixel grid at draw time. `group` names the root whose translation decides
/// one delta for every member; the field survives deletion of the root (the
/// renderer then draws members unsnapped).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PixelSnap {
    #[serde(default, deserialize_with = "canonical_uuid")]
    pub group: Option<Uuid>,
}

/// Drives the existing mesh-LOD Bayer lane in every pass. Coverage is
/// `1 - |fade|`; a negative fade uses the complementary pattern.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct DitherFade {
    pub fade: f32,
}
impl DitherFade {
    pub fn validate(&self) -> Result<(), String> {
        if !self.fade.is_finite() || !(-1. ..=1.).contains(&self.fade) {
            return Err("Dither fade requires a finite fade within -1..1".into());
        }
        Ok(())
    }
    /// The value for the lane `Instance.normal[0][3]`, or `None` when nothing is
    /// drawn (coverage 0 through the negative complementary pattern, where the
    /// lane value would be -0 and keep everything).
    ///
    /// The lane keeps Bayer thresholds >= g for g > 0 and thresholds < |g| for
    /// g < 0, so an entity at `f` and another at `-(1 - f)` cover each pixel once.
    pub fn lane(&self) -> Option<f32> {
        if self.fade >= 0. {
            Some(self.fade)
        } else if self.fade <= -1. {
            None
        } else {
            Some(-(1. + self.fade))
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ShadowBounds {
    pub center: [f64; 3],
    pub radius: f64,
}

/// A fixed light-space shadow box. Without it the renderer refits to the scene.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ShadowSettings {
    pub bounds: ShadowBounds,
    pub map_size: u32,
    #[serde(default = "default_snap")]
    pub snap: bool,
    /// Soft 3D PCF filter radius in shadow-map texels (`0..=4`, default `1.0`).
    #[serde(
        default = "default_pcf_radius",
        skip_serializing_if = "is_default_pcf_radius"
    )]
    pub pcf_radius: f32,
    /// Number of directional shadow cascades (`1..=2`, default `1`).
    #[serde(
        default = "default_cascades",
        skip_serializing_if = "is_default_cascades"
    )]
    pub cascades: u32,
    /// Fraction of the shadow radius covered by the high-density near cascade (`0.1..=0.9`, default `0.35`).
    #[serde(
        default = "default_cascade_split",
        skip_serializing_if = "is_default_cascade_split"
    )]
    pub cascade_split: f32,
    /// Smooth transition band near the near-cascade boundary (`0.0..=0.5`, default `0.1`).
    #[serde(
        default = "default_cascade_blend",
        skip_serializing_if = "is_default_cascade_blend"
    )]
    pub cascade_blend: f32,
}
fn default_snap() -> bool {
    true
}
fn default_pcf_radius() -> f32 {
    1.0
}
fn is_default_pcf_radius(value: &f32) -> bool {
    *value == 1.0
}
fn default_cascades() -> u32 {
    1
}
fn is_default_cascades(value: &u32) -> bool {
    *value == 1
}
fn default_cascade_split() -> f32 {
    0.35
}
fn is_default_cascade_split(value: &f32) -> bool {
    *value == 0.35
}
fn default_cascade_blend() -> f32 {
    0.1
}
fn is_default_cascade_blend(value: &f32) -> bool {
    *value == 0.1
}
impl ShadowSettings {
    pub fn validate(&self) -> Result<(), String> {
        let (low, high) = SHADOW_RADIUS_RANGE;
        if self
            .bounds
            .center
            .iter()
            .any(|v| !v.is_finite() || v.abs() > SHADOW_CENTER_LIMIT)
            || !self.bounds.radius.is_finite()
            || !(low..=high).contains(&self.bounds.radius)
            || !SHADOW_MAP_SIZES.contains(&self.map_size)
            || !self.pcf_radius.is_finite()
            || !(0.0..=4.0).contains(&self.pcf_radius)
            || !(1..=2).contains(&self.cascades)
            || !self.cascade_split.is_finite()
            || !(0.1..=0.9).contains(&self.cascade_split)
            || !self.cascade_blend.is_finite()
            || !(0.0..=0.5).contains(&self.cascade_blend)
        {
            return Err(format!(
                "Shadow requires bounds.center within +-{SHADOW_CENTER_LIMIT}, bounds.radius {low}..{high}, map_size 512, 1024 or 2048, pcf_radius 0..4, cascades 1..=2, cascade_split 0.1..0.9, and cascade_blend 0..0.5"
            ));
        }
        Ok(())
    }
    /// Metres per shadow texel of the light box (it spans `2 * radius`).
    pub fn texel(&self) -> f64 {
        2. * self.bounds.radius / f64::from(self.map_size)
    }
}

pub(crate) fn register(registry: &mut ComponentRegistry) {
    registry
        .register::<PixelSnap>(
            PIXEL_SNAP,
            json!({
                "requires":[TRANSFORM],
                "entity_references":["/group"],
                "retain_entity_references_on_delete":true,
                "description":"Presentation-only pixel snap. At draw time the entity's world translation, or with group the group root's, moves to the nearest view-plane grid point of an orthographic primary view in pixel mode, and every member of a group gets the same delta. Picking and bounds use snapped geometry; simulation transforms are untouched. Ignored outside pixel mode and for perspective cameras. Deleting the group root leaves group unchanged and members draw unsnapped while it is missing.",
                "fields":{"group":{"type":"string_or_null","format":"uuid","default":null,"description":"entity whose world translation decides the shared delta"}}
            }),
            |_| Ok(()),
        )
        .expect("unique pixel snap contract");
    registry
        .register::<DitherFade>(
            DITHER_FADE,
            json!({
                "requires":[TRANSFORM],
                "description":"Drives the Bayer dither lane in the shadow, depth and lit passes (dissolves, rising or fading props). Coverage is 1-|fade| quantized to 1/16 by the 4x4 pattern; a negative fade uses the complementary pattern, so fade f and -(1-f) cover each pixel exactly once; fade -1 draws nothing. Rejected beside engine.mesh_lod@1.",
                "fields":{"fade":{"type":"number","minimum":-1,"maximum":1}}
            }),
            DitherFade::validate,
        )
        .expect("unique dither fade contract");
    registry
        .register_scene_validator("engine.dither_fade.mesh_lod@1", |scene| {
            scene
                .entities
                .iter()
                .filter(|(_, entity)| {
                    entity.components.contains_key(DITHER_FADE)
                        && entity.components.contains_key("engine.mesh_lod@1")
                })
                .map(|(id, _)| {
                    Diagnostic::new(
                        "dither_fade_mesh_lod",
                        format!("/entities/{id}/components/{DITHER_FADE}"),
                        "Dither fade and mesh LOD both drive the dither lane; use one per entity",
                    )
                })
                .collect()
        })
        .expect("unique dither fade owner validator");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EntityDef, Scene};
    use std::collections::BTreeMap;

    const ROOT: &str = "af000000-0000-4000-8000-000000000001";

    #[test]
    fn pixel_snap_group_is_canonical_or_null() {
        let snap: PixelSnap = serde_json::from_value(json!({})).unwrap();
        assert_eq!(snap.group, None);
        let snap: PixelSnap = serde_json::from_value(json!({"group":ROOT})).unwrap();
        assert_eq!(serde_json::to_value(&snap).unwrap(), json!({"group":ROOT}));
        for bad in [
            json!({"group":ROOT.to_uppercase()}),
            json!({"group":ROOT.replace('-', "")}),
            json!({"group":7}),
            json!({"group":ROOT,"extra":1}),
        ] {
            assert!(serde_json::from_value::<PixelSnap>(bad).is_err());
        }
    }

    #[test]
    fn dither_fade_lane_follows_the_complementary_contract() {
        let lane = |fade| DitherFade { fade }.lane();
        assert_eq!(lane(0.), Some(0.));
        assert_eq!(lane(0.5), Some(0.5));
        assert_eq!(lane(1.), Some(1.));
        assert_eq!(lane(-0.75), Some(-0.25));
        assert_eq!(lane(-1.), None);
        // f and -(1-f) must be exact complements on the shader's lane.
        let (a, b) = (lane(0.25).unwrap(), lane(-0.75).unwrap());
        assert_eq!(a, -b);
        assert!(DitherFade { fade: 1.01 }.validate().is_err());
        assert!(DitherFade { fade: f32::NAN }.validate().is_err());
        assert!(DitherFade { fade: -1. }.validate().is_ok());
    }

    #[test]
    fn shadow_settings_are_bounded_and_snap_defaults_on() {
        let parse = |value| serde_json::from_value::<ShadowSettings>(value).unwrap();
        let shadow = parse(json!({"bounds":{"center":[0,0,0],"radius":9},"map_size":1024}));
        assert!(shadow.snap && shadow.validate().is_ok());
        assert_eq!(shadow.cascades, 1);
        assert_eq!(shadow.cascade_split, 0.35);
        assert_eq!(shadow.cascade_blend, 0.1);
        assert_eq!(shadow.texel(), 18. / 1024.);
        let serialized = serde_json::to_value(shadow).unwrap();
        assert!(serialized.get("cascades").is_none());
        assert!(serialized.get("cascade_split").is_none());
        assert!(serialized.get("cascade_blend").is_none());
        let two_cascade = parse(json!({
            "bounds":{"center":[0,0,0],"radius":20},
            "map_size":1024,
            "cascades":2,
            "cascade_split":0.4,
            "cascade_blend":0.15
        }));
        assert!(two_cascade.validate().is_ok());
        assert_eq!(two_cascade.cascades, 2);
        assert_eq!(two_cascade.cascade_split, 0.4);
        assert_eq!(two_cascade.cascade_blend, 0.15);
        for bad in [
            json!({"bounds":{"center":[0,0,0],"radius":0.05},"map_size":1024}),
            json!({"bounds":{"center":[0,0,0],"radius":1000.5},"map_size":1024}),
            json!({"bounds":{"center":[10001,0,0],"radius":9},"map_size":1024}),
            json!({"bounds":{"center":[0,0,0],"radius":9},"map_size":4096}),
            json!({"bounds":{"center":[0,0,0],"radius":9},"map_size":1000}),
            json!({"bounds":{"center":[0,0,0],"radius":9},"map_size":1024,"cascades":0}),
            json!({"bounds":{"center":[0,0,0],"radius":9},"map_size":1024,"cascades":3}),
            json!({"bounds":{"center":[0,0,0],"radius":9},"map_size":1024,"cascade_split":0.05}),
            json!({"bounds":{"center":[0,0,0],"radius":9},"map_size":1024,"cascade_split":0.95}),
            json!({"bounds":{"center":[0,0,0],"radius":9},"map_size":1024,"cascade_blend":-0.01}),
            json!({"bounds":{"center":[0,0,0],"radius":9},"map_size":1024,"cascade_blend":0.6}),
        ] {
            assert!(parse(bad).validate().is_err());
        }
        assert!(
            serde_json::from_value::<ShadowSettings>(
                json!({"bounds":{"center":[0,0,0],"radius":9},"map_size":512,"extra":1})
            )
            .is_err()
        );
    }

    #[test]
    fn pipeline_environment_carries_and_validates_the_shadow_block() {
        let pipeline = |shadow| json!({"environment":{"shadow":shadow}});
        let good = json!({"bounds":{"center":[1,0,-2],"radius":9},"map_size":1024,"snap":false});
        let parsed = crate::RenderPipeline::parse_value(pipeline(good.clone())).unwrap();
        let shadow = parsed.environment.unwrap().shadow.unwrap();
        assert!(!shadow.snap && shadow.map_size == 1024);
        for bad in [
            json!({"bounds":{"center":[0,0,0],"radius":0},"map_size":1024}),
            json!({"bounds":{"center":[0,0,1e9],"radius":9},"map_size":1024}),
            json!({"bounds":{"center":[0,0,0],"radius":9},"map_size":256}),
        ] {
            assert!(crate::RenderPipeline::parse_value(pipeline(bad)).is_err());
        }
        // Absent block serializes exactly as before this contract.
        let plain = crate::RenderPipeline::parse_value(json!({"environment":{}})).unwrap();
        assert!(
            !serde_json::to_string(&plain.environment)
                .unwrap()
                .contains("shadow\":")
        );
    }

    #[test]
    fn registered_pixel_snap_declares_its_retained_reference() {
        let registry = crate::builtin_registry();
        let entity = EntityDef {
            label: "Wheel".into(),
            parent: None,
            components: BTreeMap::from([(PIXEL_SNAP.into(), json!({"group":ROOT}))]),
        };
        let references = registry.entity_references(&entity).unwrap();
        assert_eq!(references.len(), 1);
        assert_eq!(references[0].pointer, "/group");
        assert!(registry.retain_entity_reference_on_delete(&references[0]));
    }

    #[test]
    fn dither_fade_beside_mesh_lod_is_a_scene_diagnostic() {
        let registry = crate::builtin_registry();
        let id = "af000000-0000-4000-8000-000000000002";
        let entity = |components: &[&str]| EntityDef {
            label: "Prop".into(),
            parent: None,
            components: components
                .iter()
                .map(|name| ((*name).to_owned(), json!({})))
                .collect(),
        };
        let scene = |components: &[&str]| Scene {
            schema_version: 1,
            id: "af000000-0000-4000-8000-0000000000ff".into(),
            label: "Scene".into(),
            entities: BTreeMap::from([(id.into(), entity(components))]),
        };
        let run = |scene: &Scene| {
            scene
                .validate_with_registry(&registry)
                .into_iter()
                .filter(|d| d.code == "dither_fade_mesh_lod")
                .collect::<Vec<_>>()
        };
        assert_eq!(run(&scene(&[DITHER_FADE])).len(), 0);
        let rejected = run(&scene(&[DITHER_FADE, "engine.mesh_lod@1"]));
        assert_eq!(rejected.len(), 1);
        assert!(rejected[0].path.ends_with(DITHER_FADE));
    }
}
