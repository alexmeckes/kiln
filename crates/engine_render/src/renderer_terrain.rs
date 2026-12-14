//! Pure terrain admission shared by preparation, drawing and host tests.
use engine_core::RenderEntity;
use engine_model::{MAX_TERRAIN_SAMPLES, MAX_TERRAINS, TerrainDefinition};
use std::collections::BTreeMap;

pub(super) fn sources(
    entities: &[RenderEntity],
) -> Result<BTreeMap<String, &TerrainDefinition>, String> {
    let mut sources = BTreeMap::new();
    let mut count = 0;
    let mut samples = 0;
    for e in entities {
        if let Some(t) = &e.terrain {
            count += 1;
            samples += t.heights.len();
            t.validate()?;
            if e.mesh_id.is_some()
                || e.kind != "none"
                || e.skin.is_some()
                || e.morph_weights.is_some()
                || e.lod.is_some()
                || e.sprite.is_some()
                || e.tilemap.is_some()
            {
                return Err(
                    "Terrain cannot share another geometry, skin, morph or LOD owner".into(),
                );
            }
            let m = super::transform::entity_matrix(e);
            if !m.is_finite() || !m.inverse().is_finite() || m.determinant().abs() < 1e-12 {
                return Err("Terrain requires a finite nonsingular composed transform".into());
            }
            if e.surface.is_some() && t.layers.iter().any(|l| l.texture.is_some()) {
                return Err("Textured terrain cannot share a custom surface program".into());
            }
            // UV1 carries numeric PBR attributes on unskinned generated terrain.
            if e.material_features.as_ref().is_some_and(|f| {
                [
                    f.texture_transforms.color,
                    f.texture_transforms.normal,
                    f.texture_transforms.metallic_roughness,
                    f.texture_transforms.emissive,
                    f.texture_transforms.occlusion,
                ]
                .iter()
                .any(|t| t.tex_coord == 1)
            }) {
                return Err("Terrain materials may select UV0 only".into());
            }
            sources.insert(t.source_hash()?, t.as_ref());
        }
    }
    if count > MAX_TERRAINS || samples > MAX_TERRAIN_SAMPLES {
        return Err("Terrain exceeds 16 owners or 65536 source samples".into());
    }
    Ok(sources)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn entity() -> RenderEntity {
        serde_json::from_value(json!({"id":"e7400000-0000-4000-8000-000000000001","label":"terrain","kind":"none","translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1],"color":[1,1,1],"role":"object","active":true,"terrain":{"samples":[3,3],"size":[2,2],"heights":[0,0,0,0,1,0,0,0,0],"layers":[{"color":[0,1,0],"roughness":0.8,"metallic":0}]}})).unwrap()
    }
    #[test]
    fn raw_admission_bounds_inactive_sources_and_rejects_conflicting_geometry() {
        let e = entity();
        assert_eq!(sources(std::slice::from_ref(&e)).unwrap().len(), 1);
        let mut bad = e.clone();
        bad.active = false;
        bad.terrain.as_mut().unwrap().heights.clear();
        assert!(sources(&[bad]).is_err());
        let mut bad = e.clone();
        bad.kind = "box".into();
        assert!(sources(&[bad]).is_err());
        let mut bad = e.clone();
        bad.scale = [0.; 3];
        assert!(sources(&[bad]).is_err());
        assert!(sources(&vec![e; 17]).is_err());
    }
}
