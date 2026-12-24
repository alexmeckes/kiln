//! Pure terrain admission shared by preparation, drawing and host tests.
use engine_core::RenderEntity;
use engine_model::{MAX_TERRAIN_SAMPLES, MAX_TERRAINS, TerrainDefinition};
use std::collections::BTreeMap;

/// Source hashes of recently presented terrain. Hashing serializes every sample, which
/// costs milliseconds; an unchanged source only has to compare equal.
#[derive(Default)]
pub(super) struct SourceHashes(Vec<(TerrainDefinition, String)>);

/// Equality of everything the source hash covers, including the sign of zero.
fn same_source(a: &TerrainDefinition, b: &TerrainDefinition) -> bool {
    fn bits<const N: usize>(a: &[f32; N], b: &[f32; N]) -> bool {
        a.iter().zip(b).all(|(a, b)| a.to_bits() == b.to_bits())
    }
    a == b
        && a.heights
            .iter()
            .zip(&b.heights)
            .all(|(a, b)| a.to_bits() == b.to_bits())
        && a.weights.iter().zip(&b.weights).all(|(a, b)| bits(a, b))
        && a.layers
            .iter()
            .zip(&b.layers)
            .all(|(a, b)| bits(&a.color, &b.color) && a.metallic.to_bits() == b.metallic.to_bits())
        && a.lod_transition.to_bits() == b.lod_transition.to_bits()
}

impl SourceHashes {
    fn position(&self, source: &TerrainDefinition) -> Option<usize> {
        self.0
            .iter()
            .position(|(known, _)| same_source(known, source))
    }
    /// The hash of a source that was already validated and hashed.
    pub(super) fn get(&self, source: &TerrainDefinition) -> Option<&str> {
        Some(self.0[self.position(source)?].1.as_str())
    }
    fn admit(&mut self, source: &TerrainDefinition) -> Result<String, String> {
        if let Some(index) = self.position(source) {
            // Most recently used last, so trimming never drops a source in use.
            self.0[index..].rotate_left(1);
            return Ok(self.0[self.0.len() - 1].1.clone());
        }
        // Validates before hashing.
        let hash = source.source_hash()?;
        self.0.push((source.clone(), hash.clone()));
        Ok(hash)
    }
    /// Keep the presented scene and at most one speculative candidate.
    fn trim(&mut self) {
        let excess = self.0.len().saturating_sub(2 * MAX_TERRAINS);
        self.0.drain(..excess);
    }
}

pub(super) fn sources<'a>(
    entities: &'a [RenderEntity],
    hashes: &mut SourceHashes,
) -> Result<BTreeMap<String, &'a TerrainDefinition>, String> {
    let result = admit(entities, hashes);
    hashes.trim();
    result
}

fn admit<'a>(
    entities: &'a [RenderEntity],
    hashes: &mut SourceHashes,
) -> Result<BTreeMap<String, &'a TerrainDefinition>, String> {
    let mut sources = BTreeMap::new();
    let mut count = 0;
    let mut samples = 0;
    for e in entities {
        if let Some(t) = &e.terrain {
            count += 1;
            samples += t.heights.len();
            if count > MAX_TERRAINS || samples > MAX_TERRAIN_SAMPLES {
                return Err(format!(
                    "Terrain exceeds {MAX_TERRAINS} owners or {MAX_TERRAIN_SAMPLES} source samples"
                ));
            }
            let hash = hashes.admit(t)?;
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
            sources.insert(hash, t.as_ref());
        }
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
    fn sources(entities: &[RenderEntity]) -> Result<BTreeMap<String, &TerrainDefinition>, String> {
        super::sources(entities, &mut SourceHashes::default())
    }
    #[test]
    fn unchanged_sources_reuse_their_hash_and_any_change_replaces_it() {
        let mut hashes = SourceHashes::default();
        let e = entity();
        let first = super::sources(std::slice::from_ref(&e), &mut hashes)
            .unwrap()
            .into_keys()
            .next()
            .unwrap();
        let source = e.terrain.as_ref().unwrap();
        assert_eq!(first, source.source_hash().unwrap());
        assert_eq!(hashes.get(source), Some(first.as_str()));
        // Zero and negative zero are equal floats with different serialized sources.
        let mut edited = e.clone();
        edited.terrain.as_mut().unwrap().heights[0] = -0.;
        assert_eq!(hashes.get(edited.terrain.as_ref().unwrap()), None);
        // An edited terrain never pushes out the unchanged one beside it.
        for step in 0..100 {
            edited.terrain.as_mut().unwrap().heights[4] = step as f32;
            let expected = edited.terrain.as_ref().unwrap().source_hash().unwrap();
            let pair = [e.clone(), edited.clone()];
            let found = super::sources(&pair, &mut hashes).unwrap();
            assert!(found.contains_key(&expected));
            assert_eq!(hashes.get(source), Some(first.as_str()));
            assert!(hashes.0.len() <= 2 * MAX_TERRAINS);
        }
        edited.terrain.as_mut().unwrap().heights[4] = f32::NAN;
        assert!(super::sources(&[edited], &mut hashes).is_err());
    }
    #[test]
    fn every_owner_may_use_its_full_resolution() {
        let mut e = entity();
        let t = e.terrain.as_mut().unwrap();
        t.samples = [129, 129];
        t.heights = vec![0.; 129 * 129];
        assert!(sources(&vec![e.clone(); 16]).is_ok());
        assert!(sources(&vec![e; 17]).is_err());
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
