//! Shared asset validation; GPU-specific texture mip generation stays in this adapter.
use super::{Vertex, material, texture};
use glam::{Mat4, Vec3};
use std::collections::BTreeMap;
#[cfg(feature = "gltf-3d")]
#[path = "renderer_gltf_legacy.rs"]
mod legacy;

pub(super) struct ImportedPrimitive {
    pub node: usize,
    pub morph_targets: Vec<engine_assets::MorphTarget>,
    pub morph_weights: Vec<f32>,
    pub source_world: Mat4,
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    pub color: [f32; 3],
    pub roughness: f32,
    pub metallic: f32,
    pub color_texture: Option<usize>,
    pub normal_texture: Option<usize>,
    pub metallic_roughness_texture: Option<usize>,
    pub emissive_texture: Option<usize>,
    pub occlusion_texture: Option<usize>,
    pub features: material::Values,
    pub material_name: Option<String>,
    pub has_uv: bool,
    pub has_uv1: bool,
    pub double_sided: bool,
}
pub(super) struct ImportedTexture {
    pub image: usize,
    pub sampler: texture::Sampler,
}
pub(super) struct ImportedAsset {
    pub primitives: Vec<ImportedPrimitive>,
    pub nodes: Vec<engine_assets::AssetNode>,
    pub skins: Vec<engine_assets::AssetSkin>,
    pub animated: bool,
    pub min: Vec3,
    pub max: Vec3,
    pub warnings: Vec<String>,
    pub textures: BTreeMap<usize, ImportedTexture>,
    pub images: BTreeMap<usize, texture::Image>,
    pub compressed_images: BTreeMap<usize, engine_assets::moldpack::Ktx2Texture>,
}

#[cfg(feature = "gltf-3d")]
#[cold]
#[inline(never)]
fn format_diagnostics(diagnostics: Vec<engine_assets::Diagnostic>) -> String {
    diagnostics
        .into_iter()
        .map(|d| format!("{} at {}: {}", d.code, d.path, d.message))
        .collect::<Vec<_>>()
        .join("; ")
}

#[cfg(not(feature = "gltf-3d"))]
pub(super) fn parse(_bytes: &[u8]) -> Result<ImportedAsset, String> {
    Err("glTF 3D mesh loading is disabled in this build (enable the gltf-3d feature)".into())
}

#[cfg(feature = "gltf-3d")]
pub(super) fn parse(bytes: &[u8]) -> Result<ImportedAsset, String> {
    let asset = match engine_assets::CharacterAsset::parse(bytes) {
        Ok(asset) => asset,
        Err(diagnostics) => {
            // Existing static imports accepted reflected/sheared node matrices. Preserve
            // that baked, no-selector path; never bypass character/animation or
            // morph validation. Even zero/default weights carry source meaning.
            let legacy_transform = diagnostics.iter().all(|diagnostic| {
                matches!(
                    diagnostic.code.as_str(),
                    "node_transform" | "unsupported_local_shear"
                )
            });
            let static_only = if legacy_transform {
                gltf::Gltf::from_slice(bytes).is_ok_and(|g| {
                    g.skins().next().is_none()
                        && g.animations().next().is_none()
                        && g.nodes().all(|node| node.weights().is_none())
                        && g.meshes().all(|mesh| {
                            mesh.weights().is_none()
                                && mesh
                                    .primitives()
                                    .all(|primitive| primitive.morph_targets().next().is_none())
                        })
                })
            } else {
                false
            };
            if static_only {
                return legacy::parse(bytes).map(from_legacy);
            }
            return Err(format_diagnostics(diagnostics));
        }
    };
    let wrap = |v| match v {
        engine_assets::Wrap::Repeat => texture::Wrap::Repeat,
        engine_assets::Wrap::Mirror => texture::Wrap::Mirror,
        engine_assets::Wrap::Clamp => texture::Wrap::Clamp,
    };
    #[cfg(not(target_arch = "wasm32"))]
    let images: BTreeMap<usize, texture::Image> = asset
        .images
        .into_iter()
        .map(|(id, i)| (id, texture::from_rgba_base_only(i.width, i.height, i.rgba)))
        .collect();
    #[cfg(target_arch = "wasm32")]
    let images: BTreeMap<usize, texture::Image> = if asset.images.len() >= 2
        && crate::parallel::worker_count() > 1
    {
        let mut work: Vec<(usize, Option<engine_assets::Image>, Option<texture::Image>)> = asset
            .images
            .into_iter()
            .map(|(id, image)| (id, Some(image), None))
            .collect();
        crate::parallel::for_each_chunk_mut(&mut work, 1, |_, chunk| {
            for (_, raw, built) in chunk.iter_mut() {
                if let Some(image) = raw.take() {
                    *built = Some(texture::from_rgba(image.width, image.height, image.rgba));
                }
            }
        });
        work.into_iter()
            .map(|(id, _, built)| (id, built.expect("mip pyramid generated")))
            .collect()
    } else {
        asset
            .images
            .into_iter()
            .map(|(id, i)| (id, texture::from_rgba(i.width, i.height, i.rgba)))
            .collect()
    };
    Ok(ImportedAsset {
        min: asset.rest_bounds.min.into(),
        max: asset.rest_bounds.max.into(),
        animated: !asset.clips.is_empty(),
        primitives: asset
            .primitives
            .into_iter()
            .map(|p| ImportedPrimitive {
                node: p.node,
                morph_targets: p.morph_targets,
                morph_weights: p.morph_weights,
                source_world: Mat4::from_cols_array_2d(&asset.nodes[p.node].world_matrix),
                vertices: p
                    .vertices
                    .into_iter()
                    .map(|v| Vertex {
                        position: v.position,
                        normal: v.normal,
                        uv: v.uv,
                        uv1: v.uv1,
                        joints: v.joints,
                        color: super::pack_vertex_color(v.color),
                        weights: v.weights,
                        tangent: v.tangent,
                    })
                    .collect(),
                indices: p.indices,
                color: p.material.color,
                roughness: p.material.roughness,
                metallic: p.material.metallic,
                color_texture: p.material.color_texture,
                normal_texture: p.material.normal_texture,
                metallic_roughness_texture: p.material.metallic_roughness_texture,
                emissive_texture: p.material.emissive_texture,
                occlusion_texture: p.material.occlusion_texture,
                features: material::Values::imported(&p.material),
                material_name: p.material.name.clone(),
                double_sided: p.material.double_sided,
                has_uv: p.has_uv,
                has_uv1: p.has_uv1,
            })
            .collect(),
        textures: asset
            .textures
            .into_iter()
            .map(|(id, t)| {
                (
                    id,
                    ImportedTexture {
                        image: t.image,
                        sampler: texture::Sampler {
                            u: wrap(t.sampler.u),
                            v: wrap(t.sampler.v),
                            mag_linear: t.sampler.mag_linear,
                            min_linear: t.sampler.min_linear,
                            mip_linear: t.sampler.mip_linear,
                            mipmaps: t.sampler.mipmaps,
                        },
                    },
                )
            })
            .collect(),
        images,
        compressed_images: asset.compressed_images,
        warnings: asset
            .warnings
            .into_iter()
            .map(|d| format!("{}: {}", d.code, d.message))
            .collect(),
        nodes: asset.nodes,
        skins: asset.skins,
    })
}

#[cfg(feature = "gltf-3d")]
fn from_legacy(asset: legacy::ImportedAsset) -> ImportedAsset {
    ImportedAsset {
        primitives: asset.primitives.into_iter().map(|p| ImportedPrimitive {
            node:0,morph_targets:Vec::new(),morph_weights:Vec::new(),source_world:Mat4::IDENTITY,vertices:p.vertices,indices:p.indices,
            color:p.color,roughness:p.roughness,metallic:p.metallic,color_texture:p.color_texture,
            has_uv:p.has_uv,has_uv1:false,double_sided:true,
            normal_texture:None,metallic_roughness_texture:None,emissive_texture:None,occlusion_texture:None,
            features:material::Values { double_sided:true,..Default::default() },
            material_name:None,
        }).collect(),
        nodes:Vec::new(),skins:Vec::new(),animated:false,min:asset.min,max:asset.max,
        warnings:asset.warnings.into_iter().chain(["Legacy static node transforms are baked; node selection and character preparation require the shared character contract".into()]).collect(),
        textures:asset.textures.into_iter().map(|(i,t)| (i,ImportedTexture { image:t.image,sampler:t.sampler })).collect(),
        images:asset.images,
        compressed_images:BTreeMap::new(),
    }
}
