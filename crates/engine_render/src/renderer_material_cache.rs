//! Recycle only bindings absent from the complete current view's material set.
//! A live key keeps its own uniforms; no slot is shared by distinct current keys.
use super::{MaterialKey, TextureKey, material_gpu};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Resources {
    textures: [TextureKey; 5],
    program: Option<String>,
    program_textures: [TextureKey; 4],
    program_data: [bool; 4],
    environment_texture: TextureKey,
    lightmap_texture: TextureKey,
    toon_palette: TextureKey,
    /// The colour map is bound through its undecoded view for `row_index`.
    toon_row_index: bool,
}
impl From<&MaterialKey> for Resources {
    fn from(key: &MaterialKey) -> Self {
        Self {
            textures: key.textures.clone(),
            program: key.program.clone(),
            program_textures: key.program_textures.clone(),
            program_data: key.program_data,
            environment_texture: key.environment_texture.clone(),
            lightmap_texture: key.lightmap_texture.clone(),
            toon_palette: key.toon_palette.clone(),
            toon_row_index: super::toon::row_index_view(&key.parameters, &key.toon_parameters),
        }
    }
}
pub(super) type Pool = BTreeMap<Resources, Vec<(MaterialKey, material_gpu::Binding)>>;
pub(super) fn retire_unused(
    cache: &mut BTreeMap<MaterialKey, material_gpu::Binding>,
    used: &BTreeSet<MaterialKey>,
) -> Pool {
    let mut pool = Pool::new();
    for (key, binding) in cache.extract_if(.., |key, _| !used.contains(key)) {
        pool.entry(Resources::from(&key))
            .or_default()
            .push((key, binding));
    }
    pool
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn uniforms_can_change_but_every_bound_resource_identity_must_match() {
        let base = MaterialKey::new(std::array::from_fn(|_| TextureKey::White), [0; 52]);
        let mut changed = base.clone();
        changed.parameters[0] = 1;
        changed.program_parameters[1] = 2;
        changed.environment_parameters[2] = 3;
        changed.toon_parameters[3] = 4;
        assert!(Resources::from(&base) == Resources::from(&changed));
        let mutations: [fn(&mut MaterialKey); 8] = [
            |k| k.textures[0] = TextureKey::External("a".repeat(64)),
            |k| k.program = Some("b".repeat(64)),
            |k| k.program_textures[0] = TextureKey::External("c".repeat(64)),
            |k| k.program_data[0] = true,
            |k| k.environment_texture = TextureKey::External("d".repeat(64)),
            |k| k.lightmap_texture = TextureKey::External("e".repeat(64)),
            |k| k.toon_palette = TextureKey::External("f".repeat(64)),
            |k| {
                k.parameters[super::super::toon::SHADING_LANE] = 2f32.to_bits();
                k.toon_parameters[super::super::toon::TEXTURE_MODE_LANE] = 2f32.to_bits();
            },
        ];
        for change in mutations {
            let mut key = base.clone();
            change(&mut key);
            assert!(Resources::from(&base) != Resources::from(&key));
        }
        // A dormant row_index on a PBR material binds the same (sRGB) views.
        let mut dormant = base.clone();
        dormant.toon_parameters[super::super::toon::TEXTURE_MODE_LANE] = 2f32.to_bits();
        assert!(Resources::from(&base) == Resources::from(&dormant));
    }
}
