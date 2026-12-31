//! Exact snapshot digest without building a temporary scene. Scene fields,
//! entity UUIDs, entity component maps, resources, and events have known counts
//! and canonical order, streaming straight into SHA-256 without buffering maps.
use super::{CanonicalEncoder, CanonicalError, CanonicalSerializer, SAFE_INT_F64, WIRE_ERROR};
use crate::{
    AlphaMode, Body, CORE_VERSION, Camera2d, Component, ComponentBinding, Engine, EngineWorld,
    EntityMeta, GameEvent, Material, Mesh, Presentation, PreviousActions, Projection,
    ResourceBinding, RuntimeComponentEligibility, Scene, SceneCodecs, Shape, Sprite,
    SpriteBatches2d, Surface, Tilemap, Transform, entity_lifecycle, scene_projection,
};
use bevy_ecs::{change_detection::Tick, component::ComponentId, world::WorldId};
use engine_model::{SpriteAlpha, SpriteBlend, SpriteDepth, SpriteOrientation};
use serde::ser::{Serialize, SerializeTuple, Serializer};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::any::Any;
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone, Copy)]
pub(crate) struct ComponentWriter(
    fn(&mut CanonicalEncoder, &str, &dyn Any) -> Result<(), CanonicalError>,
);

impl ComponentWriter {
    fn f32_exact_json() -> bool {
        // A downstream crate can unify serde_json's arbitrary_precision feature,
        // which transports f32 values through decimal text instead of exact f64.
        // Fall back to hashing the wire value in that configuration.
        Value::from(0.1_f32).as_f64() == Some(f64::from(0.1_f32))
    }

    pub(crate) fn for_type<T: Component + Serialize>() -> Option<Self> {
        if !Self::f32_exact_json() {
            return None;
        }
        Some(Self(|encoder, name, borrowed| {
            let value = borrowed
                .downcast_ref::<T>()
                .ok_or_else(|| CanonicalError(format!("Digest type mismatch for {name}")))?;
            encoder.field(name, value)
        }))
    }

    /// Direct zero-`MapEncoder` lexical writer for built-in `Transform`:
    /// formats finite wire-safe transforms into a single 202-byte stack buffer
    /// and streams `rotation`, `scale`, `translation` directly into the digest.
    pub(crate) fn for_transform() -> Option<Self> {
        if !Self::f32_exact_json() {
            return None;
        }
        Some(Self(|encoder, name, borrowed| {
            let value = borrowed
                .downcast_ref::<Transform>()
                .ok_or_else(|| CanonicalError(format!("Digest type mismatch for {name}")))?;
            if name == engine_model::TRANSFORM
                && value
                    .rotation
                    .iter()
                    .chain(&value.scale)
                    .chain(&value.translation)
                    .all(|&v| v.is_finite() && f64::from(v).abs() <= SAFE_INT_F64)
            {
                const HEADER: [u8; 62] = [
                    0, 0, 0, 0, 0, 0, 0, 20, b'e', b'n', b'g', b'i', b'n', b'e', b'.', b't', b'r',
                    b'a', b'n', b's', b'f', b'o', b'r', b'm', b'3', b'd', b'@', b'1', b'o', 0, 0,
                    0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 8, b'r', b'o', b't', b'a', b't', b'i',
                    b'o', b'n', b'a', 0, 0, 0, 0, 0, 0, 0, 4,
                ];
                const SCALE_HDR: [u8; 22] = [
                    0, 0, 0, 0, 0, 0, 0, 5, b's', b'c', b'a', b'l', b'e', b'a', 0, 0, 0, 0, 0, 0,
                    0, 3,
                ];
                const TRANS_HDR: [u8; 28] = [
                    0, 0, 0, 0, 0, 0, 0, 11, b't', b'r', b'a', b'n', b's', b'l', b'a', b't', b'i',
                    b'o', b'n', b'a', 0, 0, 0, 0, 0, 0, 0, 3,
                ];
                #[inline]
                fn write_f32_slot(buf: &mut [u8], off: usize, v: f32) {
                    let f = f64::from(v);
                    let bits = if f == 0.0 { 0u64 } else { f.to_bits() };
                    buf[off] = b'n';
                    buf[off + 1..off + 9].copy_from_slice(&bits.to_be_bytes());
                }
                let mut buf = [0u8; 202];
                buf[0..62].copy_from_slice(&HEADER);
                for (i, &v) in value.rotation.iter().enumerate() {
                    write_f32_slot(&mut buf, 62 + i * 9, v);
                }
                buf[98..120].copy_from_slice(&SCALE_HDR);
                for (i, &v) in value.scale.iter().enumerate() {
                    write_f32_slot(&mut buf, 120 + i * 9, v);
                }
                buf[147..175].copy_from_slice(&TRANS_HDR);
                for (i, &v) in value.translation.iter().enumerate() {
                    write_f32_slot(&mut buf, 175 + i * 9, v);
                }
                encoder.write_bytes(&buf);
                return Ok(());
            }
            encoder.write_key(name);
            encoder.write_object_header(3);
            encoder.write_f32_array_field("rotation", &value.rotation);
            encoder.write_f32_array_field("scale", &value.scale);
            encoder.write_f32_array_field("translation", &value.translation);
            Ok(())
        }))
    }

    /// Direct zero-`MapEncoder` lexical writer for built-in `Sprite`, honoring
    /// every `#[serde(skip_serializing_if = ...)]` attribute identically to serde.
    pub(crate) fn for_sprite() -> Option<Self> {
        if !Self::f32_exact_json() {
            return None;
        }
        Some(Self(|encoder, name, borrowed| {
            let s = borrowed
                .downcast_ref::<Sprite>()
                .ok_or_else(|| CanonicalError(format!("Digest type mismatch for {name}")))?;
            let has_alpha = !s.alpha.is_default();
            let has_blend = !s.blend.is_default();
            let has_depth = !s.depth.is_default();
            let has_orientation = !s.orientation.is_default();
            let has_outline_ids = !s.outline_ids;
            let has_pixel_scale = s.pixel_scale;
            let field_count = 9
                + usize::from(has_alpha)
                + usize::from(has_blend)
                + usize::from(has_depth)
                + usize::from(has_orientation)
                + usize::from(has_outline_ids)
                + usize::from(has_pixel_scale);
            encoder.write_key(name);
            encoder.write_object_header(field_count);
            if has_alpha {
                let alpha = match s.alpha {
                    SpriteAlpha::Blend => "blend",
                    SpriteAlpha::Cutout => "cutout",
                };
                encoder.write_str_field("alpha", alpha);
            }
            encoder.write_f32_array_field("anchor", &s.anchor);
            if has_blend {
                let blend = match s.blend {
                    SpriteBlend::Alpha => "alpha",
                    SpriteBlend::Additive => "additive",
                };
                encoder.write_str_field("blend", blend);
            }
            if has_depth {
                let depth = match s.depth {
                    SpriteDepth::Quad => "quad",
                    SpriteDepth::Pivot => "pivot",
                };
                encoder.write_str_field("depth", depth);
            }
            encoder.write_str_field("filter", &s.filter);
            encoder.write_bool_field("flip_x", s.flip_x);
            encoder.write_bool_field("flip_y", s.flip_y);
            encoder.write_i32_field("layer", s.layer);
            if has_orientation {
                let orientation = match s.orientation {
                    SpriteOrientation::Xy => "xy",
                    SpriteOrientation::CameraPlane => "camera_plane",
                };
                encoder.write_str_field("orientation", orientation);
            }
            if has_outline_ids {
                encoder.write_bool_field("outline_ids", s.outline_ids);
            }
            if has_pixel_scale {
                encoder.write_bool_field("pixel_scale", s.pixel_scale);
            }
            encoder.write_f32_array_field("size", &s.size);
            encoder.write_str_field("texture", &s.texture);
            encoder.write_f32_array_field("tint", &s.tint);
            encoder.write_f32_array_field("uv_rect", &s.uv_rect);
            Ok(())
        }))
    }

    pub(crate) fn for_presentation() -> Option<Self> {
        if !Self::f32_exact_json() {
            return None;
        }
        Some(Self(|encoder, name, borrowed| {
            let p = borrowed
                .downcast_ref::<Presentation>()
                .ok_or_else(|| CanonicalError(format!("Digest type mismatch for {name}")))?;
            encoder.write_key(name);
            encoder.write_object_header(2);
            encoder.write_bool_field("active", p.active);
            encoder.write_str_field("role", &p.role);
            Ok(())
        }))
    }

    pub(crate) fn for_shape() -> Option<Self> {
        if !Self::f32_exact_json() {
            return None;
        }
        Some(Self(|encoder, name, borrowed| {
            let s = borrowed
                .downcast_ref::<Shape>()
                .ok_or_else(|| CanonicalError(format!("Digest type mismatch for {name}")))?;
            encoder.write_key(name);
            encoder.write_object_header(2);
            encoder.write_f32_array_field("color", &s.color);
            encoder.write_str_field("kind", &s.kind);
            Ok(())
        }))
    }

    pub(crate) fn for_body() -> Option<Self> {
        if !Self::f32_exact_json() {
            return None;
        }
        Some(Self(|encoder, name, borrowed| {
            let b = borrowed
                .downcast_ref::<Body>()
                .ok_or_else(|| CanonicalError(format!("Digest type mismatch for {name}")))?;
            encoder.write_key(name);
            encoder.write_object_header(2);
            encoder.write_str_field("kind", &b.kind);
            encoder.write_bool_field("solid", b.solid);
            Ok(())
        }))
    }

    pub(crate) fn for_mesh() -> Option<Self> {
        if !Self::f32_exact_json() {
            return None;
        }
        Some(Self(|encoder, name, borrowed| {
            let m = borrowed
                .downcast_ref::<Mesh>()
                .ok_or_else(|| CanonicalError(format!("Digest type mismatch for {name}")))?;
            encoder.write_key(name);
            encoder.write_object_header(1 + usize::from(m.node_index.is_some()));
            encoder.write_str_field("asset", &m.asset);
            if let Some(node_index) = m.node_index {
                encoder.write_u32_field("node_index", node_index);
            }
            Ok(())
        }))
    }

    pub(crate) fn for_camera2d() -> Option<Self> {
        if !Self::f32_exact_json() {
            return None;
        }
        Some(Self(|encoder, name, borrowed| {
            let c = borrowed
                .downcast_ref::<Camera2d>()
                .ok_or_else(|| CanonicalError(format!("Digest type mismatch for {name}")))?;
            let has_offset = c.offset[0] != 0. || c.offset[1] != 0.;
            encoder.write_key(name);
            encoder.write_object_header(3 + usize::from(has_offset));
            encoder.write_f32_field("height", c.height);
            encoder.write_f32_field("minimum_width", c.minimum_width);
            if has_offset {
                encoder.write_f32_array_field("offset", &c.offset);
            }
            encoder.write_f32_array_field("viewport_insets", &c.viewport_insets);
            Ok(())
        }))
    }

    pub(crate) fn for_tilemap() -> Option<Self> {
        if !Self::f32_exact_json() {
            return None;
        }
        Some(Self(|encoder, name, borrowed| {
            let t = borrowed
                .downcast_ref::<Tilemap>()
                .ok_or_else(|| CanonicalError(format!("Digest type mismatch for {name}")))?;
            encoder.write_key(name);
            encoder.write_object_header(9);
            encoder.write_u32_field("atlas_columns", t.atlas_columns);
            encoder.write_u32_field("atlas_rows", t.atlas_rows);
            encoder.write_u32_field("columns", t.columns);
            encoder.write_str_field("filter", &t.filter);
            encoder.write_i32_field("layer", t.layer);
            encoder.write_str_field("texture", &t.texture);
            encoder.write_f32_array_field("tile_size", &t.tile_size);
            encoder.write_key("tiles");
            encoder.write_tag_len(b'a', t.tiles.len());
            for &cell in &t.tiles {
                encoder.write_optional_u32(cell);
            }
            encoder.write_f32_array_field("tint", &t.tint);
            Ok(())
        }))
    }

    pub(crate) fn for_surface() -> Option<Self> {
        if !Self::f32_exact_json() {
            return None;
        }
        Some(Self(|encoder, name, borrowed| {
            let s = borrowed
                .downcast_ref::<Surface>()
                .ok_or_else(|| CanonicalError(format!("Digest type mismatch for {name}")))?;
            encoder.write_key(name);
            encoder.write_object_header(2);
            encoder.write_key("parameters");
            encoder.write_object_header(s.0.parameters.len());
            for (key, value) in &s.0.parameters {
                encoder.field(key, value)?;
            }
            encoder.write_str_field("program", &s.0.program);
            Ok(())
        }))
    }

    /// Direct zero-`MapEncoder` lexical writer for built-in `Material`, honoring
    /// every `#[serde(skip_serializing_if = ...)]` attribute identically to serde.
    pub(crate) fn for_material() -> Option<Self> {
        if !Self::f32_exact_json() {
            return None;
        }
        Some(Self(|encoder, name, borrowed| {
            let m = borrowed
                .downcast_ref::<Material>()
                .ok_or_else(|| CanonicalError(format!("Digest type mismatch for {name}")))?;
            if m.toon.is_some()
                || m.outline.is_some()
                || m.texture_transforms != engine_model::MaterialTextureTransforms::default()
            {
                return encoder.field(name, m);
            }
            let has_alpha_cutoff = m.alpha_cutoff != 0.5;
            let has_alpha_mode = m.alpha_mode != AlphaMode::Opaque;
            let has_clearcoat = m.clearcoat != 0.;
            let has_clearcoat_roughness = m.clearcoat_roughness != 0.;
            let has_color_texture = m.color_texture.is_some();
            let has_double_sided = m.double_sided;
            let has_emissive = m.emissive != [0.; 3];
            let has_emissive_texture = m.emissive_texture.is_some();
            let has_ior = m.ior != 1.5;
            let has_mr_texture = m.metallic_roughness_texture.is_some();
            let has_normal_scale = m.normal_scale != 1.;
            let has_normal_texture = m.normal_texture.is_some();
            let has_occlusion_strength = m.occlusion_strength != 1.;
            let has_occlusion_texture = m.occlusion_texture.is_some();
            let has_opacity = m.opacity != 1.;
            let has_rim = m.rim != 0.;
            let has_shading = !m.shading.is_pbr();
            let has_sheen = m.sheen != 0.;
            let has_sheen_roughness = m.sheen_roughness != 0.;
            let has_translucency = m.translucency != 0.;
            let has_transmission = m.transmission != 0.;
            let has_use_vertex_color = !m.use_vertex_color;
            let has_uv_scroll = m.uv_scroll != [0.; 2];
            let field_count = 3
                + usize::from(has_alpha_cutoff)
                + usize::from(has_alpha_mode)
                + usize::from(has_clearcoat)
                + usize::from(has_clearcoat_roughness)
                + usize::from(has_color_texture)
                + usize::from(has_double_sided)
                + usize::from(has_emissive)
                + usize::from(has_emissive_texture)
                + usize::from(has_ior)
                + usize::from(has_mr_texture)
                + usize::from(has_normal_scale)
                + usize::from(has_normal_texture)
                + usize::from(has_occlusion_strength)
                + usize::from(has_occlusion_texture)
                + usize::from(has_opacity)
                + usize::from(has_rim)
                + usize::from(has_shading)
                + usize::from(has_sheen)
                + usize::from(has_sheen_roughness)
                + usize::from(has_translucency)
                + usize::from(has_transmission)
                + usize::from(has_use_vertex_color)
                + usize::from(has_uv_scroll);
            encoder.write_key(name);
            encoder.write_object_header(field_count);
            if has_alpha_cutoff {
                encoder.write_f32_field("alpha_cutoff", m.alpha_cutoff);
            }
            if has_alpha_mode {
                let mode = match m.alpha_mode {
                    AlphaMode::Opaque => "opaque",
                    AlphaMode::Mask => "mask",
                    AlphaMode::Blend => "blend",
                };
                encoder.write_str_field("alpha_mode", mode);
            }
            if has_clearcoat {
                encoder.write_f32_field("clearcoat", m.clearcoat);
            }
            if has_clearcoat_roughness {
                encoder.write_f32_field("clearcoat_roughness", m.clearcoat_roughness);
            }
            encoder.write_f32_array_field("color", &m.color);
            if let Some(tex) = m.color_texture.as_deref() {
                encoder.write_str_field("color_texture", tex);
            }
            if has_double_sided {
                encoder.write_bool_field("double_sided", true);
            }
            if has_emissive {
                encoder.write_f32_array_field("emissive", &m.emissive);
            }
            if let Some(tex) = m.emissive_texture.as_deref() {
                encoder.write_str_field("emissive_texture", tex);
            }
            if has_ior {
                encoder.write_f32_field("ior", m.ior);
            }
            encoder.write_f32_field("metallic", m.metallic);
            if let Some(tex) = m.metallic_roughness_texture.as_deref() {
                encoder.write_str_field("metallic_roughness_texture", tex);
            }
            if has_normal_scale {
                encoder.write_f32_field("normal_scale", m.normal_scale);
            }
            if let Some(tex) = m.normal_texture.as_deref() {
                encoder.write_str_field("normal_texture", tex);
            }
            if has_occlusion_strength {
                encoder.write_f32_field("occlusion_strength", m.occlusion_strength);
            }
            if let Some(tex) = m.occlusion_texture.as_deref() {
                encoder.write_str_field("occlusion_texture", tex);
            }
            if has_opacity {
                encoder.write_f32_field("opacity", m.opacity);
            }
            if has_rim {
                encoder.write_f32_field("rim", m.rim);
            }
            encoder.write_f32_field("roughness", m.roughness);
            if has_shading {
                let shading = match m.shading {
                    engine_model::MaterialShading::Pbr => "pbr",
                    engine_model::MaterialShading::Unlit => "unlit",
                    engine_model::MaterialShading::Toon => "toon",
                };
                encoder.write_str_field("shading", shading);
            }
            if has_sheen {
                encoder.write_f32_field("sheen", m.sheen);
            }
            if has_sheen_roughness {
                encoder.write_f32_field("sheen_roughness", m.sheen_roughness);
            }
            if has_translucency {
                encoder.write_f32_field("translucency", m.translucency);
            }
            if has_transmission {
                encoder.write_f32_field("transmission", m.transmission);
            }
            if has_use_vertex_color {
                encoder.write_bool_field("use_vertex_color", false);
            }
            if has_uv_scroll {
                encoder.write_f32_array_field("uv_scroll", &m.uv_scroll);
            }
            Ok(())
        }))
    }
}

pub(crate) type FastMerkleResourceFn =
    Arc<dyn Fn(&str, &dyn Any, &mut dyn FnMut(&[u8])) -> Result<(), String> + Send + Sync>;

#[derive(Clone)]
pub(crate) struct ResourceWriter {
    canonical: fn(&mut CanonicalEncoder, &str, &dyn Any) -> Result<(), CanonicalError>,
    pub(crate) fast_merkle: Option<FastMerkleResourceFn>,
}

impl ResourceWriter {
    fn from_canonical(
        canonical: fn(&mut CanonicalEncoder, &str, &dyn Any) -> Result<(), CanonicalError>,
    ) -> Self {
        Self {
            canonical,
            fast_merkle: None,
        }
    }

    pub(crate) fn fast_merkle_only(fast_merkle: FastMerkleResourceFn) -> Self {
        Self {
            canonical: |_encoder, res_name, _| {
                Err(CanonicalError(format!(
                    "Missing canonical writer for {res_name}"
                )))
            },
            fast_merkle: Some(fast_merkle),
        }
    }

    pub(crate) fn for_type<T: Serialize + 'static>() -> Option<Self> {
        if !ComponentWriter::f32_exact_json() {
            return None;
        }
        Some(Self::from_canonical(|encoder, name, borrowed| {
            let value = borrowed
                .downcast_ref::<T>()
                .ok_or_else(|| CanonicalError(format!("Digest type mismatch for {name}")))?;
            encoder.field(name, value)
        }))
    }

    pub(crate) fn for_entity_lifecycle() -> Option<Self> {
        if !ComponentWriter::f32_exact_json() {
            return None;
        }
        Some(Self::from_canonical(|encoder, name, borrowed| {
            let l = borrowed
                .downcast_ref::<entity_lifecycle::EntityLifecycle>()
                .ok_or_else(|| CanonicalError(format!("Digest type mismatch for {name}")))?;
            encoder.write_key(name);
            encoder.write_object_header(2);
            encoder.write_key("generations");
            encoder.write_object_header(l.generations.len());
            for (id, &generation) in &l.generations {
                encoder.write_u64_field(id, generation);
            }
            encoder.write_u64_field("serial", l.serial);
            Ok(())
        }))
    }

    pub(crate) fn for_previous_actions() -> Option<Self> {
        if !ComponentWriter::f32_exact_json() {
            return None;
        }
        Some(Self::from_canonical(|encoder, name, borrowed| {
            let p = borrowed
                .downcast_ref::<PreviousActions>()
                .ok_or_else(|| CanonicalError(format!("Digest type mismatch for {name}")))?;
            encoder.write_key(name);
            if p.actions.is_empty() {
                encoder.write_object_header(0);
            } else {
                encoder.write_object_header(1);
                encoder.write_key("actions");
                encoder.write_object_header(p.actions.len());
                for (action, &value) in &p.actions {
                    encoder.write_f32_field(action, value);
                }
            }
            Ok(())
        }))
    }

    pub(crate) fn for_sprite_batches2d() -> Option<Self> {
        if !ComponentWriter::f32_exact_json() {
            return None;
        }
        Some(Self::from_canonical(|encoder, name, borrowed| {
            let s = borrowed
                .downcast_ref::<SpriteBatches2d>()
                .ok_or_else(|| CanonicalError(format!("Digest type mismatch for {name}")))?;
            encoder.write_key(name);
            if s.batches.is_empty() {
                encoder.write_object_header(0);
                return Ok(());
            }
            encoder.write_object_header(1);
            encoder.write_key("batches");
            encoder.write_tag_len(b'a', s.batches.len());
            for batch in &s.batches {
                let has_blend = !batch.blend.is_default();
                encoder.write_object_header(4 + usize::from(has_blend));
                if has_blend {
                    let blend = match batch.blend {
                        SpriteBlend::Alpha => "alpha",
                        SpriteBlend::Additive => "additive",
                    };
                    encoder.write_str_field("blend", blend);
                }
                encoder.write_str_field("filter", &batch.filter);
                encoder.write_key("instances");
                encoder.write_tag_len(b'a', batch.instances.len());
                for inst in &batch.instances {
                    let has_flip_x = inst.flip_x;
                    let has_flip_y = inst.flip_y;
                    let has_id = inst.id != 0;
                    let has_rotation = inst.rotation != 0.;
                    let field_count = 5
                        + usize::from(has_flip_x)
                        + usize::from(has_flip_y)
                        + usize::from(has_id)
                        + usize::from(has_rotation);
                    encoder.write_object_header(field_count);
                    encoder.write_f32_array_field("anchor", &inst.anchor);
                    if has_flip_x {
                        encoder.write_bool_field("flip_x", true);
                    }
                    if has_flip_y {
                        encoder.write_bool_field("flip_y", true);
                    }
                    if has_id {
                        encoder.write_u32_field("id", inst.id);
                    }
                    encoder.write_f32_array_field("position", &inst.position);
                    if has_rotation {
                        encoder.write_f32_field("rotation", inst.rotation);
                    }
                    encoder.write_f32_array_field("size", &inst.size);
                    encoder.write_f32_array_field("tint", &inst.tint);
                    encoder.write_f32_array_field("uv_rect", &inst.uv_rect);
                }
                encoder.write_i32_field("layer", batch.layer);
                encoder.write_str_field("texture", &batch.texture);
            }
            Ok(())
        }))
    }
}

const HASH_CHUNK_ENTITIES: usize = 64;
const MAX_SAFE_CHANGE_TICK_DELTA: u32 = 1_000_000;
const MERKLE_ROOT_DOMAIN: &[u8] = b"engine-merkle-state-v1\0";
const MERKLE_CHUNK_DOMAIN: &[u8] = b"engine-merkle-chunk-v1\0";
const MERKLE_ENTITY_DOMAIN: &[u8] = b"engine-merkle-entity-v2\0";
const MERKLE_COMPONENT_DOMAIN: &[u8] = b"engine-merkle-component-v1\0";
const MERKLE_RESOURCE_DOMAIN: &[u8] = b"engine-merkle-resource-v1\0";
const MERKLE_RESOURCE_FAST_DOMAIN: &[u8] = b"engine-merkle-resource-fast-v1\0";
const MERKLE_EVENTS_DOMAIN: &[u8] = b"engine-merkle-events-v1\0";

#[inline]
fn closed_comp_tick(
    entity_ref: bevy_ecs::world::EntityRef<'_>,
    comp_id: ComponentId,
    this_run: Tick,
) -> Option<u32> {
    let changed = entity_ref.get_change_ticks_by_id(comp_id)?.changed;
    if changed != this_run
        && this_run.get().wrapping_sub(changed.get()) < MAX_SAFE_CHANGE_TICK_DELTA
    {
        Some(changed.get())
    } else {
        None
    }
}

#[derive(Default)]
struct EntityHashChunk {
    bytes: Vec<u8>,
    spans: Vec<(u32, u32)>,
    bytes_valid: bool,
    entity_digests: Vec<[u8; 32]>,
    comp_spans: Vec<(u32, u32)>,
    comp_digests: Vec<[u8; 32]>,
    comp_ticks: Vec<Option<u32>>,
    dirty_entity_mask: u64,
    fast_layout_valid: bool,
    digest: [u8; 32],
    digest_valid: bool,
}

#[derive(Default)]
struct CachedResourceEntry {
    version: u64,
    bytes: Vec<u8>,
    bytes_valid: bool,
    digest: [u8; 32],
    digest_valid: bool,
}

struct CachedDigestCodec {
    id: ComponentId,
    name: String,
    binding: ComponentBinding,
    live_hash: Option<(RuntimeComponentEligibility, ComponentWriter)>,
    asset_refs: bool,
}

/// Per-world incremental canonical byte & Merkle-chunk digest cache for
/// `Engine::state_hash()` and `Engine::fast_state_hash()`.
/// Never serialized and never participates in checkpoints or snapshots.
#[derive(Default)]
pub(crate) struct StateHashCache {
    initialized: bool,
    ecs_id: Option<WorldId>,
    topology_token: Option<Arc<crate::fast_snapshot::TopologyToken>>,
    world_swap_epoch: u64,
    archetype_count: usize,
    component_count: usize,
    entity_count: usize,
    last_closed_tick: Tick,
    last_hash_step_seq: u64,
    handle_to_pos: Vec<u32>,
    arch_comp_ids: Vec<Vec<ComponentId>>,
    digest_codecs: Vec<CachedDigestCodec>,
    arch_digest_ranges: Vec<Option<(usize, usize, bool)>>,
    arch_digest_indices: Vec<usize>,
    chunks: Vec<EntityHashChunk>,
    resources: Vec<CachedResourceEntry>,
    dirty_positions: Vec<u32>,
    dirty_resource_slots: Vec<usize>,
    events_digest_valid: bool,
    events_digest_emitted: u64,
    events_digest_len: usize,
    events_digest: [u8; 32],
    memo_valid: bool,
    memo_tick: u64,
    memo_seed: u64,
    memo_source_revision: String,
    memo_events_emitted: u64,
    memo_events_len: usize,
    memo_digest: String,
    fast_memo_valid: bool,
    fast_memo_tick: u64,
    fast_memo_seed: u64,
    fast_memo_source_revision: String,
    fast_memo_events_emitted: u64,
    fast_memo_events_len: usize,
    fast_memo_digest: [u8; 32],
}

impl StateHashCache {
    pub(crate) fn invalidate(&mut self) {
        self.initialized = false;
        self.memo_valid = false;
        self.fast_memo_valid = false;
        self.events_digest_valid = false;
    }

    fn patch_entity(&mut self, pos: usize, encoded: &[u8]) {
        let chunk = &mut self.chunks[pos / HASH_CHUNK_ENTITIES];
        let local = pos % HASH_CHUNK_ENTITIES;
        chunk.dirty_entity_mask |= 1u64 << local;
        chunk.digest_valid = false;
        let (start, end) = chunk.spans[local];
        let start_usize = start as usize;
        let end_usize = end as usize;
        let old_len = end_usize - start_usize;
        let new_len = encoded.len();
        if new_len == old_len {
            chunk.bytes[start_usize..end_usize].copy_from_slice(encoded);
        } else {
            chunk
                .bytes
                .splice(start_usize..end_usize, encoded.iter().copied());
            let new_end = u32::try_from(start_usize + new_len)
                .expect("canonical entity chunk byte length exceeds u32::MAX");
            chunk.spans[local].1 = new_end;
            let delta = new_len as isize - old_len as isize;
            for span in &mut chunk.spans[local + 1..] {
                span.0 = (span.0 as isize + delta) as u32;
                span.1 = (span.1 as isize + delta) as u32;
            }
        }
    }
}

pub(crate) fn hash(engine: &Engine) -> Result<String, String> {
    let world = engine.world();
    let Ok(mut cache) = world.state_hash_cache.try_lock() else {
        return hash_uncached(engine);
    };
    hash_with_cache(engine, &mut cache)
}

pub(crate) fn hash_uncached(engine: &Engine) -> Result<String, String> {
    let mut encoder = CanonicalEncoder::new();
    write_state(&mut encoder, engine).map_err(|error| error.0)?;
    encoder.finish()
}

pub(crate) fn fast_hash(engine: &Engine) -> Result<[u8; 32], String> {
    let world = engine.world();
    let Ok(mut cache) = world.state_hash_cache.try_lock() else {
        return fast_hash_uncached(engine);
    };
    fast_hash_with_cache(engine, &mut cache)
}

pub(crate) fn fast_hash_hex(engine: &Engine) -> Result<String, String> {
    Ok(CanonicalEncoder::hex_encode(&fast_hash(engine)?))
}

#[inline]
fn hash_merkle_entity_from_components(
    id: &str,
    meta: &EntityMeta,
    comp_digests: &[[u8; 32]],
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(MERKLE_ENTITY_DOMAIN);
    update_len_prefixed(&mut hasher, id.as_bytes());
    update_len_prefixed(&mut hasher, meta.label.as_bytes());
    match meta.parent.as_deref() {
        Some(parent) => {
            hasher.update([1u8]);
            update_len_prefixed(&mut hasher, parent.as_bytes());
        }
        None => hasher.update([0u8]),
    }
    hasher.update((comp_digests.len() as u64).to_be_bytes());
    for digest in comp_digests {
        hasher.update(digest);
    }
    hasher.finalize().into()
}

#[inline]
fn hash_merkle_chunk_leaves(entity_digests: &[[u8; 32]]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(MERKLE_CHUNK_DOMAIN);
    hasher.update((entity_digests.len() as u64).to_be_bytes());
    for digest in entity_digests {
        hasher.update(digest);
    }
    hasher.finalize().into()
}

#[inline]
fn hash_merkle_resource(resource_bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(MERKLE_RESOURCE_DOMAIN);
    hasher.update(resource_bytes);
    hasher.finalize().into()
}

fn hash_merkle_events(events: &[GameEvent]) -> Result<[u8; 32], String> {
    let mut encoder = CanonicalEncoder::new_with_prefix(MERKLE_EVENTS_DOMAIN);
    encoder.write_bytes(b"a");
    encoder.write_len(events.len());
    for event in events {
        event
            .serialize(CanonicalSerializer {
                encoder: &mut encoder,
            })
            .map_err(|error| error.0)?;
    }
    encoder.finish_bytes()
}

#[inline]
fn update_len_prefixed(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_be_bytes());
    hasher.update(bytes);
}

fn combine_merkle_root(
    engine: &Engine,
    world: &EngineWorld,
    chunk_digests: impl ExactSizeIterator<Item = [u8; 32]>,
    resource_digests: impl ExactSizeIterator<Item = [u8; 32]>,
    events_digest: &[u8; 32],
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(MERKLE_ROOT_DOMAIN);
    update_len_prefixed(&mut hasher, engine.source_revision.as_bytes());
    hasher.update(engine.tick().to_be_bytes());
    hasher.update(engine.seed().to_be_bytes());
    update_len_prefixed(&mut hasher, world.scene_id.as_bytes());
    update_len_prefixed(&mut hasher, world.scene_label.as_bytes());
    hasher.update(scene_projection::SCHEMA_VERSION.to_be_bytes());
    hasher.update((world.entities.len() as u64).to_be_bytes());
    hasher.update((HASH_CHUNK_ENTITIES as u64).to_be_bytes());
    hasher.update((chunk_digests.len() as u64).to_be_bytes());
    for digest in chunk_digests {
        hasher.update(digest);
    }
    hasher.update((resource_digests.len() as u64).to_be_bytes());
    for digest in resource_digests {
        hasher.update(digest);
    }
    hasher.update(events_digest);
    hasher.finalize().into()
}

pub(crate) fn fast_hash_uncached(engine: &Engine) -> Result<[u8; 32], String> {
    let world = engine.world();
    let entity_count = world.entities.len();
    let chunk_count = entity_count.div_ceil(HASH_CHUNK_ENTITIES);
    let mut chunk_digests = Vec::with_capacity(chunk_count);

    let mut scratch_guard = world.scene_codecs_scratch.try_lock().ok();
    let mut fallback_scratch = crate::scene_projection::SceneCodecsScratch::default();
    let codecs_scratch = match scratch_guard.as_deref_mut() {
        Some(scratch) => scratch,
        None => &mut fallback_scratch,
    };
    let mut codecs = SceneCodecs::with_scratch(world, Projection::Digest, codecs_scratch);
    let mut leaf_digests = Vec::with_capacity(HASH_CHUNK_ENTITIES);
    let mut comp_digests: Vec<[u8; 32]> = Vec::new();
    let mut any_wire_error = false;

    let handles = world.entities.ordered_handles();
    for chunk_idx in 0..chunk_count {
        leaf_digests.clear();
        let start_pos = chunk_idx * HASH_CHUNK_ENTITIES;
        let end_pos = (start_pos + HASH_CHUNK_ENTITIES).min(entity_count);
        for &handle in &handles[start_pos..end_pos] {
            let (id, meta) = world
                .entities
                .get_by_handle(handle)
                .expect("ordered handle is live");
            let slots = codecs.for_entity(meta.entity);
            comp_digests.clear();
            comp_digests.reserve(slots.len());
            for slot in slots {
                let mut encoder = CanonicalEncoder::new_with_prefix(MERKLE_COMPONENT_DOMAIN);
                let name = slot.name;
                if let Some((adapter, borrowed)) = slot.live {
                    let writer = adapter
                        .hash
                        .expect("Digest projection requires an exact writer");
                    (writer.0)(&mut encoder, name, borrowed).map_err(|error| error.0)?;
                } else if let Some(writer) = slot.binding.stream_hash
                    && let Some(borrowed) = (slot.binding.read)(&world.ecs, meta.entity)
                {
                    let saved = encoder.take_flags();
                    let res = (writer.0)(&mut encoder, name, borrowed);
                    let (comp_wire_error, _comp_non_finite) = encoder.restore_flags(saved);
                    res.map_err(|error| error.0)?;
                    if comp_wire_error {
                        return Err(format!("Component {name}: {WIRE_ERROR}"));
                    }
                } else {
                    let value = (slot.binding.encode_checked)(&world.ecs, meta.entity, name)?
                        .expect("Archetype member component present");
                    encoder.field(name, &value).map_err(|error| error.0)?;
                }
                match encoder.finish_bytes() {
                    Ok(digest) => {
                        if !any_wire_error {
                            comp_digests.push(digest);
                        }
                    }
                    Err(err) if err == WIRE_ERROR => any_wire_error = true,
                    Err(err) => return Err(err),
                }
            }
            if !any_wire_error {
                leaf_digests.push(hash_merkle_entity_from_components(id, meta, &comp_digests));
            }
        }
        if !any_wire_error {
            chunk_digests.push(hash_merkle_chunk_leaves(&leaf_digests));
        }
    }

    let mut resource_digests = Vec::with_capacity(world.resources.len());
    for ((name, binding), boxed) in world.registry.resources.iter().zip(&world.resources) {
        if any_wire_error {
            // Preserve exact error reporting on earlier wire errors, still checking
            // subsequent resource codecs for explicit serializer errors.
            let mut enc = CanonicalEncoder::new_with_prefix(MERKLE_RESOURCE_DOMAIN);
            write_resource_entry(&mut enc, name, binding, boxed.as_ref())
                .map_err(|error| error.0)?;
            continue;
        }
        match hash_resource_merkle_direct(name, binding, boxed.as_ref()) {
            Ok(digest) => resource_digests.push(digest),
            Err(err) if err == WIRE_ERROR => any_wire_error = true,
            Err(err) => return Err(err),
        }
    }

    if any_wire_error {
        return Err(WIRE_ERROR.into());
    }

    let events_digest = hash_merkle_events(world.events())?;
    Ok(combine_merkle_root(
        engine,
        world,
        chunk_digests.into_iter(),
        resource_digests.into_iter(),
        &events_digest,
    ))
}

struct CacheSyncStatus {
    can_memoize: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CacheSyncMode {
    FullBytes,
    FastDigestOnly,
}

fn sync_state_hash_cache(
    engine: &Engine,
    cache: &mut StateHashCache,
    mode: CacheSyncMode,
) -> Result<CacheSyncStatus, String> {
    let world = engine.world();
    let this_run = world.ecs.read_change_tick();
    let closed_tick = Tick::new(this_run.get().wrapping_sub(1));
    let world_swap_epoch = world.tick_dirty.world_swap_epoch();
    let arch_count = world.ecs.archetypes().len();
    let comp_count = world.ecs.components().len();
    let entity_count = world.entities.len();
    let resource_count = world.resources.len();
    let step_seq = world.tick_dirty.hash_step_seq();
    let curr_dirty_log = world.tick_dirty.curr_hash_dirty_handles();
    let curr_needs_scan = world.tick_dirty.curr_hash_needs_ecs_scan();
    let can_memoize = curr_dirty_log.is_empty() && !curr_needs_scan;

    let needs_full_rebuild = !cache.initialized
        || cache.ecs_id != Some(world.ecs.id())
        || cache
            .topology_token
            .as_ref()
            .is_none_or(|tok| !Arc::ptr_eq(tok, &world.topology_token))
        || cache.world_swap_epoch != world_swap_epoch
        || cache.archetype_count != arch_count
        || cache.component_count != comp_count
        || cache.entity_count != entity_count
        || cache.resources.len() != resource_count
        || this_run.get().wrapping_sub(cache.last_closed_tick.get()) >= MAX_SAFE_CHANGE_TICK_DELTA;

    if needs_full_rebuild {
        if let Err(error) = rebuild_state_hash_cache(world, cache, mode) {
            cache.invalidate();
            return Err(error);
        }
        cache.initialized = true;
        cache.ecs_id = Some(world.ecs.id());
        cache.topology_token = Some(Arc::clone(&world.topology_token));
        cache.world_swap_epoch = world_swap_epoch;
        cache.archetype_count = arch_count;
        cache.component_count = comp_count;
        cache.entity_count = entity_count;
        cache.last_closed_tick = closed_tick;
        cache.last_hash_step_seq = step_seq;
        cache.memo_valid = false;
        cache.fast_memo_valid = false;
        cache.events_digest_valid = false;
        return Ok(CacheSyncStatus { can_memoize });
    }

    cache.dirty_positions.clear();
    let use_fast_log = if step_seq == cache.last_hash_step_seq {
        !curr_needs_scan
    } else if step_seq == cache.last_hash_step_seq.wrapping_add(1) {
        !world.tick_dirty.prev_hash_needs_ecs_scan() && !curr_needs_scan
    } else {
        false
    };

    if use_fast_log {
        if step_seq == cache.last_hash_step_seq.wrapping_add(1) {
            for &raw in world.tick_dirty.prev_hash_dirty_handles() {
                if let Some(&pos) = cache.handle_to_pos.get(raw as usize)
                    && pos != u32::MAX
                {
                    cache.dirty_positions.push(pos);
                }
            }
        }
        for &raw in curr_dirty_log {
            if let Some(&pos) = cache.handle_to_pos.get(raw as usize)
                && pos != u32::MAX
            {
                cache.dirty_positions.push(pos);
            }
        }
        if cache.dirty_positions.len() > 1 {
            cache.dirty_positions.sort_unstable();
            cache.dirty_positions.dedup();
        }
    } else {
        let since = cache.last_closed_tick;
        for (pos, &ent) in world.entities.ordered_ecs().iter().enumerate() {
            let entity_ref = world.ecs.entity(ent);
            let arch_idx = entity_ref.archetype().id().index();
            if cache.arch_comp_ids[arch_idx].iter().any(|&comp_id| {
                entity_ref
                    .get_change_ticks_by_id(comp_id)
                    .is_some_and(|ticks| ticks.is_changed(since, this_run))
            }) {
                cache.dirty_positions.push(pos as u32);
            }
        }
    }

    cache.dirty_resource_slots.clear();
    let mut any_resource_version_changed = false;
    for (slot, (entry, (_, binding))) in cache
        .resources
        .iter()
        .zip(world.registry.resources.iter())
        .enumerate()
    {
        let version_changed = entry.version != world.tick_dirty.resource_version(slot);
        let has_fast_merkle = binding
            .stream_hash
            .as_ref()
            .is_some_and(|writer| writer.fast_merkle.is_some());
        let missing_payload = match mode {
            CacheSyncMode::FullBytes => !entry.bytes_valid,
            CacheSyncMode::FastDigestOnly => {
                !entry.digest_valid && (has_fast_merkle || !entry.bytes_valid)
            }
        };
        if version_changed {
            any_resource_version_changed = true;
            cache.dirty_resource_slots.push(slot);
        } else if missing_payload {
            cache.dirty_resource_slots.push(slot);
        }
    }

    if !cache.dirty_positions.is_empty() || !cache.dirty_resource_slots.is_empty() {
        if let Err(error) = patch_state_hash_cache(world, cache, mode) {
            cache.invalidate();
            return Err(error);
        }
        if !cache.dirty_positions.is_empty() || any_resource_version_changed {
            cache.memo_valid = false;
            cache.fast_memo_valid = false;
        }
    }

    cache.last_closed_tick = closed_tick;
    cache.last_hash_step_seq = step_seq;
    Ok(CacheSyncStatus { can_memoize })
}

fn hash_with_cache(engine: &Engine, cache: &mut StateHashCache) -> Result<String, String> {
    let status = sync_state_hash_cache(engine, cache, CacheSyncMode::FullBytes)?;
    let world = engine.world();

    if cache.memo_valid
        && status.can_memoize
        && cache.memo_tick == engine.tick()
        && cache.memo_seed == engine.seed()
        && cache.memo_events_emitted == world.events_emitted
        && cache.memo_events_len == world.events.len()
        && cache.memo_source_revision == engine.source_revision
    {
        return Ok(cache.memo_digest.clone());
    }

    if let Err(error) = ensure_chunks_full_bytes(world, cache) {
        cache.invalidate();
        return Err(error);
    }

    let mut encoder = CanonicalEncoder::new();
    stream_cached_state(&mut encoder, engine, cache).map_err(|error| error.0)?;
    let digest = encoder.finish()?;

    if status.can_memoize {
        cache.memo_valid = true;
        cache.memo_tick = engine.tick();
        cache.memo_seed = engine.seed();
        cache.memo_source_revision.clear();
        cache.memo_source_revision.push_str(&engine.source_revision);
        cache.memo_events_emitted = world.events_emitted;
        cache.memo_events_len = world.events.len();
        cache.memo_digest.clear();
        cache.memo_digest.push_str(&digest);
    } else {
        cache.memo_valid = false;
    }

    Ok(digest)
}

fn fast_hash_with_cache(engine: &Engine, cache: &mut StateHashCache) -> Result<[u8; 32], String> {
    let status = sync_state_hash_cache(engine, cache, CacheSyncMode::FastDigestOnly)?;
    let world = engine.world();

    if cache.fast_memo_valid
        && status.can_memoize
        && cache.fast_memo_tick == engine.tick()
        && cache.fast_memo_seed == engine.seed()
        && cache.fast_memo_events_emitted == world.events_emitted
        && cache.fast_memo_events_len == world.events.len()
        && cache.fast_memo_source_revision == engine.source_revision
    {
        return Ok(cache.fast_memo_digest);
    }

    if let Err(error) = ensure_chunks_fast_digests(world, cache) {
        cache.invalidate();
        return Err(error);
    }

    for (entry, ((name, binding), boxed)) in cache
        .resources
        .iter_mut()
        .zip(world.registry.resources.iter().zip(&world.resources))
    {
        if !entry.digest_valid {
            if binding
                .stream_hash
                .as_ref()
                .is_some_and(|writer| writer.fast_merkle.is_some())
            {
                entry.digest = hash_resource_merkle_direct(name, binding, boxed.as_ref())?;
            } else {
                debug_assert!(entry.bytes_valid);
                entry.digest = hash_merkle_resource(&entry.bytes);
            }
            entry.digest_valid = true;
        }
    }

    if !cache.events_digest_valid
        || cache.events_digest_emitted != world.events_emitted
        || cache.events_digest_len != world.events.len()
    {
        cache.events_digest = hash_merkle_events(world.events())?;
        cache.events_digest_emitted = world.events_emitted;
        cache.events_digest_len = world.events.len();
        cache.events_digest_valid = true;
    }

    let digest = combine_merkle_root(
        engine,
        world,
        cache.chunks.iter().map(|chunk| chunk.digest),
        cache.resources.iter().map(|res| res.digest),
        &cache.events_digest,
    );

    if status.can_memoize {
        cache.fast_memo_valid = true;
        cache.fast_memo_tick = engine.tick();
        cache.fast_memo_seed = engine.seed();
        cache.fast_memo_source_revision.clear();
        cache
            .fast_memo_source_revision
            .push_str(&engine.source_revision);
        cache.fast_memo_events_emitted = world.events_emitted;
        cache.fast_memo_events_len = world.events.len();
        cache.fast_memo_digest = digest;
    } else {
        cache.fast_memo_valid = false;
    }

    Ok(digest)
}

fn rebuild_state_hash_cache(
    world: &EngineWorld,
    cache: &mut StateHashCache,
    mode: CacheSyncMode,
) -> Result<(), String> {
    let world_swap_epoch = world.tick_dirty.world_swap_epoch();
    let step_seq = world.tick_dirty.hash_step_seq();
    let resource_count = world.resources.len();
    let same_world_lineage = cache.initialized
        && cache.ecs_id == Some(world.ecs.id())
        && cache.world_swap_epoch == world_swap_epoch;
    let can_preserve_resources = same_world_lineage && cache.resources.len() == resource_count;
    let can_carry_entities = same_world_lineage
        && cache.component_count == world.ecs.components().len()
        && !world.tick_dirty.curr_hash_needs_ecs_scan()
        && !world.tick_dirty.curr_structural_delta_overflow()
        && (step_seq == cache.last_hash_step_seq
            || (step_seq == cache.last_hash_step_seq.wrapping_add(1)
                && !world.tick_dirty.prev_hash_needs_ecs_scan()
                && !world.tick_dirty.prev_structural_delta_overflow()));

    let mut dirty_carry_handles: crate::FastSet<u32> = crate::FastSet::default();
    let (old_chunks, old_handle_to_pos) = if can_carry_entities {
        if step_seq == cache.last_hash_step_seq.wrapping_add(1) {
            for &raw in world.tick_dirty.prev_hash_dirty_handles() {
                dirty_carry_handles.insert(raw);
            }
            for &h in world
                .tick_dirty
                .prev_spawned_handles()
                .iter()
                .chain(world.tick_dirty.prev_despawned_handles())
                .chain(world.tick_dirty.prev_structural_modified_handles())
            {
                dirty_carry_handles.insert(h.raw());
            }
        }
        for &raw in world.tick_dirty.curr_hash_dirty_handles() {
            dirty_carry_handles.insert(raw);
        }
        for &h in world
            .tick_dirty
            .curr_spawned_handles()
            .iter()
            .chain(world.tick_dirty.curr_despawned_handles())
            .chain(world.tick_dirty.curr_structural_modified_handles())
        {
            dirty_carry_handles.insert(h.raw());
        }
        (
            std::mem::take(&mut cache.chunks),
            std::mem::take(&mut cache.handle_to_pos),
        )
    } else {
        (Vec::new(), Vec::new())
    };

    let slot_cap = world.entities.slot_capacity();
    cache.handle_to_pos.clear();
    cache.handle_to_pos.resize(slot_cap, u32::MAX);
    for (pos, &handle) in world.entities.ordered_handles().iter().enumerate() {
        cache.handle_to_pos[handle.index()] = pos as u32;
    }

    cache.digest_codecs.clear();
    let registry = &world.registry;
    let components = world.ecs.components();
    for (name, binding) in &registry.components {
        let Some(id) = components.get_id(binding.ty) else {
            continue;
        };
        let live_hash = binding
            .runtime_eligible
            .as_ref()
            .filter(|adapter| {
                adapter.hash.is_some()
                    && registry.model.runtime_validation_type(name) == Some(binding.ty)
                    && registry
                        .model
                        .runtime_component_registration_matches(name, &adapter.registration)
            })
            .and_then(|adapter| Some((Arc::clone(&adapter.eligible), adapter.hash?)));
        cache.digest_codecs.push(CachedDigestCodec {
            id,
            name: name.clone(),
            binding: binding.clone(),
            live_hash,
            asset_refs: registry.model.component_has_asset_references(name),
        });
    }
    let arch_count = world.ecs.archetypes().len();
    if cache.arch_comp_ids.len() < arch_count {
        cache.arch_comp_ids.resize_with(arch_count, Vec::new);
    }
    cache.arch_digest_ranges.clear();
    cache.arch_digest_ranges.resize(arch_count, None);
    cache.arch_digest_indices.clear();
    for archetype in world.ecs.archetypes().iter() {
        let arch_idx = archetype.id().index();
        let ids = &mut cache.arch_comp_ids[arch_idx];
        ids.clear();
        if !archetype.is_empty() {
            let start = cache.arch_digest_indices.len();
            let mut asset_components = 0usize;
            for (codec_idx, codec) in cache.digest_codecs.iter().enumerate() {
                if archetype.contains(codec.id) {
                    ids.push(codec.id);
                    cache.arch_digest_indices.push(codec_idx);
                    asset_components += usize::from(codec.asset_refs);
                }
            }
            cache.arch_digest_ranges[arch_idx] = Some((
                start,
                cache.arch_digest_indices.len(),
                asset_components >= 2,
            ));
        }
    }

    let entity_count = world.entities.len();
    let chunk_count = entity_count.div_ceil(HASH_CHUNK_ENTITIES);
    let this_run = world.ecs.read_change_tick();
    let mut buf_encoder = CanonicalEncoder::new_buffered();
    let mut any_wire_error = false;
    let handles = world.entities.ordered_handles();
    let digest_codecs = &cache.digest_codecs;
    let arch_digest_ranges = &cache.arch_digest_ranges;
    let arch_digest_indices = &cache.arch_digest_indices;

    match mode {
        CacheSyncMode::FastDigestOnly => {
            if can_carry_entities {
                let mut old_chunks_opt: Vec<Option<EntityHashChunk>> =
                    old_chunks.into_iter().map(Some).collect();
                cache.chunks.clear();
                cache.chunks.reserve(chunk_count);
                for chunk_idx in 0..chunk_count {
                    let start_pos = chunk_idx * HASH_CHUNK_ENTITIES;
                    let end_pos = (start_pos + HASH_CHUNK_ENTITIES).min(entity_count);
                    let slice = &handles[start_pos..end_pos];
                    let whole_chunk_unchanged = chunk_idx < old_chunks_opt.len()
                        && old_chunks_opt[chunk_idx].as_ref().is_some_and(|old| {
                            old.fast_layout_valid
                                && old.dirty_entity_mask == 0
                                && old.entity_digests.len() == slice.len()
                        })
                        && slice.iter().enumerate().all(|(local, &handle)| {
                            !dirty_carry_handles.contains(&handle.raw())
                                && old_handle_to_pos.get(handle.index()).copied()
                                    == Some((start_pos + local) as u32)
                        });
                    if whole_chunk_unchanged {
                        cache
                            .chunks
                            .push(old_chunks_opt[chunk_idx].take().expect("unchanged chunk"));
                        continue;
                    }
                    let mut chunk = EntityHashChunk::default();
                    chunk.entity_digests.reserve(slice.len());
                    chunk.comp_spans.reserve(slice.len());
                    for &handle in slice {
                        let carried = if !dirty_carry_handles.contains(&handle.raw())
                            && let Some(&old_pos) = old_handle_to_pos.get(handle.index())
                            && old_pos != u32::MAX
                            && let Some(old_chunk) = old_chunks_opt
                                .get(old_pos as usize / HASH_CHUNK_ENTITIES)
                                .and_then(Option::as_ref)
                            && old_chunk.fast_layout_valid
                            && (old_chunk.dirty_entity_mask
                                & (1u64 << (old_pos as usize % HASH_CHUNK_ENTITIES)))
                                == 0
                        {
                            let old_local = old_pos as usize % HASH_CHUNK_ENTITIES;
                            let (ocs, oce) = old_chunk.comp_spans[old_local];
                            let cs = chunk.comp_digests.len() as u32;
                            chunk.comp_digests.extend_from_slice(
                                &old_chunk.comp_digests[ocs as usize..oce as usize],
                            );
                            chunk.comp_ticks.extend_from_slice(
                                &old_chunk.comp_ticks[ocs as usize..oce as usize],
                            );
                            let ce = chunk.comp_digests.len() as u32;
                            chunk.comp_spans.push((cs, ce));
                            chunk
                                .entity_digests
                                .push(old_chunk.entity_digests[old_local]);
                            true
                        } else {
                            false
                        };
                        if carried {
                            continue;
                        }
                        let (id, meta) = world
                            .entities
                            .get_by_handle(handle)
                            .expect("ordered handle is live");
                        push_entity_fast_components(
                            world,
                            digest_codecs,
                            arch_digest_ranges,
                            arch_digest_indices,
                            this_run,
                            id,
                            meta,
                            &mut chunk,
                            &mut any_wire_error,
                        )?;
                    }
                    chunk.bytes_valid = false;
                    chunk.dirty_entity_mask = 0;
                    chunk.fast_layout_valid = !any_wire_error;
                    if !any_wire_error {
                        chunk.digest = hash_merkle_chunk_leaves(&chunk.entity_digests);
                        chunk.digest_valid = true;
                    } else {
                        chunk.digest_valid = false;
                    }
                    cache.chunks.push(chunk);
                }
            } else {
                if cache.chunks.len() < chunk_count {
                    cache
                        .chunks
                        .resize_with(chunk_count, EntityHashChunk::default);
                } else {
                    cache.chunks.truncate(chunk_count);
                }
                for (chunk_idx, chunk) in cache.chunks.iter_mut().enumerate() {
                    chunk.bytes.clear();
                    chunk.spans.clear();
                    chunk.bytes_valid = false;
                    chunk.entity_digests.clear();
                    chunk.comp_spans.clear();
                    chunk.comp_digests.clear();
                    chunk.comp_ticks.clear();
                    chunk.dirty_entity_mask = 0;
                    let start_pos = chunk_idx * HASH_CHUNK_ENTITIES;
                    let end_pos = (start_pos + HASH_CHUNK_ENTITIES).min(entity_count);
                    for &handle in &handles[start_pos..end_pos] {
                        let (id, meta) = world
                            .entities
                            .get_by_handle(handle)
                            .expect("ordered handle is live");
                        push_entity_fast_components(
                            world,
                            digest_codecs,
                            arch_digest_ranges,
                            arch_digest_indices,
                            this_run,
                            id,
                            meta,
                            chunk,
                            &mut any_wire_error,
                        )?;
                    }
                    chunk.fast_layout_valid = !any_wire_error;
                    if !any_wire_error {
                        chunk.digest = hash_merkle_chunk_leaves(&chunk.entity_digests);
                        chunk.digest_valid = true;
                    } else {
                        chunk.digest_valid = false;
                    }
                }
            }
        }
        CacheSyncMode::FullBytes => {
            if can_carry_entities {
                let mut old_chunks_opt: Vec<Option<EntityHashChunk>> =
                    old_chunks.into_iter().map(Some).collect();
                cache.chunks.clear();
                cache.chunks.reserve(chunk_count);
                for chunk_idx in 0..chunk_count {
                    let start_pos = chunk_idx * HASH_CHUNK_ENTITIES;
                    let end_pos = (start_pos + HASH_CHUNK_ENTITIES).min(entity_count);
                    let slice = &handles[start_pos..end_pos];
                    let whole_chunk_unchanged = chunk_idx < old_chunks_opt.len()
                        && old_chunks_opt[chunk_idx]
                            .as_ref()
                            .is_some_and(|old| old.bytes_valid && old.spans.len() == slice.len())
                        && slice.iter().enumerate().all(|(local, &handle)| {
                            !dirty_carry_handles.contains(&handle.raw())
                                && old_handle_to_pos.get(handle.index()).copied()
                                    == Some((start_pos + local) as u32)
                        });
                    if whole_chunk_unchanged {
                        cache
                            .chunks
                            .push(old_chunks_opt[chunk_idx].take().expect("unchanged chunk"));
                        continue;
                    }
                    let mut chunk = EntityHashChunk::default();
                    chunk.spans.reserve(slice.len());
                    for &handle in slice {
                        let carried = if !dirty_carry_handles.contains(&handle.raw())
                            && let Some(&old_pos) = old_handle_to_pos.get(handle.index())
                            && old_pos != u32::MAX
                            && let Some(old_chunk) = old_chunks_opt
                                .get(old_pos as usize / HASH_CHUNK_ENTITIES)
                                .and_then(Option::as_ref)
                            && old_chunk.bytes_valid
                        {
                            let old_local = old_pos as usize % HASH_CHUNK_ENTITIES;
                            let (os, oe) = old_chunk.spans[old_local];
                            let old_bytes = &old_chunk.bytes[os as usize..oe as usize];
                            let span_start = u32::try_from(chunk.bytes.len())
                                .expect("canonical entity chunk byte length exceeds u32::MAX");
                            chunk.bytes.extend_from_slice(old_bytes);
                            let span_end = u32::try_from(chunk.bytes.len())
                                .expect("canonical entity chunk byte length exceeds u32::MAX");
                            chunk.spans.push((span_start, span_end));
                            true
                        } else {
                            false
                        };
                        if carried {
                            continue;
                        }
                        let (id, meta) = world
                            .entities
                            .get_by_handle(handle)
                            .expect("ordered handle is live");
                        buf_encoder.reset_buffered();
                        write_entity_entry_cached(
                            &mut buf_encoder,
                            world,
                            digest_codecs,
                            arch_digest_ranges,
                            arch_digest_indices,
                            id,
                            meta,
                        )
                        .map_err(|error| error.0)?;
                        if buf_encoder.has_wire_error() {
                            any_wire_error = true;
                            continue;
                        }
                        if !any_wire_error {
                            let encoded = buf_encoder.buffered_bytes();
                            let span_start = u32::try_from(chunk.bytes.len())
                                .expect("canonical entity chunk byte length exceeds u32::MAX");
                            chunk.bytes.extend_from_slice(encoded);
                            let span_end = u32::try_from(chunk.bytes.len())
                                .expect("canonical entity chunk byte length exceeds u32::MAX");
                            chunk.spans.push((span_start, span_end));
                        }
                    }
                    chunk.bytes_valid = !any_wire_error;
                    chunk.fast_layout_valid = false;
                    chunk.dirty_entity_mask = u64::MAX;
                    chunk.digest_valid = false;
                    cache.chunks.push(chunk);
                }
            } else {
                if cache.chunks.len() < chunk_count {
                    cache
                        .chunks
                        .resize_with(chunk_count, EntityHashChunk::default);
                } else {
                    cache.chunks.truncate(chunk_count);
                }
                for (chunk_idx, chunk) in cache.chunks.iter_mut().enumerate() {
                    chunk.bytes.clear();
                    chunk.spans.clear();
                    chunk.entity_digests.clear();
                    chunk.comp_spans.clear();
                    chunk.comp_digests.clear();
                    chunk.comp_ticks.clear();
                    chunk.fast_layout_valid = false;
                    chunk.dirty_entity_mask = u64::MAX;
                    chunk.digest_valid = false;
                    let start_pos = chunk_idx * HASH_CHUNK_ENTITIES;
                    let end_pos = (start_pos + HASH_CHUNK_ENTITIES).min(entity_count);
                    for &handle in &handles[start_pos..end_pos] {
                        let (id, meta) = world
                            .entities
                            .get_by_handle(handle)
                            .expect("ordered handle is live");
                        buf_encoder.reset_buffered();
                        write_entity_entry_cached(
                            &mut buf_encoder,
                            world,
                            digest_codecs,
                            arch_digest_ranges,
                            arch_digest_indices,
                            id,
                            meta,
                        )
                        .map_err(|error| error.0)?;
                        if buf_encoder.has_wire_error() {
                            any_wire_error = true;
                            continue;
                        }
                        if !any_wire_error {
                            let encoded = buf_encoder.buffered_bytes();
                            let span_start = u32::try_from(chunk.bytes.len())
                                .expect("canonical entity chunk byte length exceeds u32::MAX");
                            chunk.bytes.extend_from_slice(encoded);
                            let span_end = u32::try_from(chunk.bytes.len())
                                .expect("canonical entity chunk byte length exceeds u32::MAX");
                            chunk.spans.push((span_start, span_end));
                        }
                    }
                    chunk.bytes_valid = !any_wire_error;
                }
            }
        }
    }

    if cache.resources.len() < resource_count {
        cache
            .resources
            .resize_with(resource_count, CachedResourceEntry::default);
    } else {
        cache.resources.truncate(resource_count);
    }
    for (slot, ((name, binding), boxed)) in world
        .registry
        .resources
        .iter()
        .zip(&world.resources)
        .enumerate()
    {
        let version = world.tick_dirty.resource_version(slot);
        let entry = &mut cache.resources[slot];
        let has_fast_merkle = binding
            .stream_hash
            .as_ref()
            .is_some_and(|writer| writer.fast_merkle.is_some());
        if can_preserve_resources && entry.version == version {
            let ready = match mode {
                CacheSyncMode::FullBytes => entry.bytes_valid,
                CacheSyncMode::FastDigestOnly => {
                    entry.digest_valid || (entry.bytes_valid && !has_fast_merkle)
                }
            };
            if ready {
                continue;
            }
        }
        match mode {
            CacheSyncMode::FastDigestOnly => {
                match hash_resource_merkle_direct(name, binding, boxed.as_ref()) {
                    Ok(digest) => {
                        if !(can_preserve_resources
                            && entry.version == version
                            && entry.bytes_valid)
                        {
                            entry.bytes.clear();
                            entry.bytes_valid = false;
                        }
                        entry.digest = digest;
                        entry.digest_valid = true;
                        entry.version = version;
                    }
                    Err(err) if err == WIRE_ERROR => any_wire_error = true,
                    Err(err) => return Err(err),
                }
            }
            CacheSyncMode::FullBytes => {
                buf_encoder.reset_buffered();
                write_resource_entry(&mut buf_encoder, name, binding, boxed.as_ref())
                    .map_err(|error| error.0)?;
                if buf_encoder.has_wire_error() {
                    any_wire_error = true;
                    continue;
                }
                if !any_wire_error {
                    let keep_fast_digest =
                        can_preserve_resources && entry.version == version && entry.digest_valid;
                    entry.bytes.clear();
                    entry.bytes.extend_from_slice(buf_encoder.buffered_bytes());
                    entry.bytes_valid = true;
                    entry.version = version;
                    if !keep_fast_digest {
                        entry.digest_valid = false;
                    }
                }
            }
        }
    }
    if any_wire_error {
        return Err(WIRE_ERROR.into());
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn push_entity_fast_components(
    world: &EngineWorld,
    digest_codecs: &[CachedDigestCodec],
    arch_digest_ranges: &[Option<(usize, usize, bool)>],
    arch_digest_indices: &[usize],
    this_run: Tick,
    id: &str,
    meta: &EntityMeta,
    chunk: &mut EntityHashChunk,
    any_wire_error: &mut bool,
) -> Result<(), String> {
    let entity_ref = world.ecs.entity(meta.entity);
    let arch_idx = entity_ref.archetype().id().index();
    let (start, end, mixed_assets) =
        arch_digest_ranges[arch_idx].expect("StateHashCache precomputed every non-empty archetype");
    let indices = &arch_digest_indices[start..end];
    let cs = chunk.comp_digests.len() as u32;
    for &codec_idx in indices {
        let codec = &digest_codecs[codec_idx];
        match hash_single_component_merkle_direct(
            world,
            meta.entity,
            entity_ref,
            codec,
            mixed_assets,
        ) {
            Ok(digest) => {
                chunk.comp_digests.push(digest);
                chunk
                    .comp_ticks
                    .push(closed_comp_tick(entity_ref, codec.id, this_run));
            }
            Err(err) if err == WIRE_ERROR => {
                *any_wire_error = true;
                chunk.comp_digests.push([0u8; 32]);
                chunk.comp_ticks.push(None);
            }
            Err(err) => return Err(err),
        }
    }
    let ce = chunk.comp_digests.len() as u32;
    chunk.comp_spans.push((cs, ce));
    if !*any_wire_error {
        chunk
            .entity_digests
            .push(hash_merkle_entity_from_components(
                id,
                meta,
                &chunk.comp_digests[cs as usize..ce as usize],
            ));
    } else {
        chunk.entity_digests.push([0u8; 32]);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn refresh_entity_fast_components(
    world: &EngineWorld,
    digest_codecs: &[CachedDigestCodec],
    arch_digest_ranges: &[Option<(usize, usize, bool)>],
    arch_digest_indices: &[usize],
    this_run: Tick,
    id: &str,
    meta: &EntityMeta,
    chunk: &mut EntityHashChunk,
    local: usize,
    any_wire_error: &mut bool,
) -> Result<(), String> {
    let entity_ref = world.ecs.entity(meta.entity);
    let arch_idx = entity_ref.archetype().id().index();
    let (start, end, mixed_assets) =
        arch_digest_ranges[arch_idx].expect("StateHashCache precomputed every non-empty archetype");
    let indices = &arch_digest_indices[start..end];
    let (cs, ce) = chunk.comp_spans[local];
    debug_assert_eq!((ce - cs) as usize, indices.len());
    for (offset, &codec_idx) in indices.iter().enumerate() {
        let slot = cs as usize + offset;
        let codec = &digest_codecs[codec_idx];
        let current_closed = closed_comp_tick(entity_ref, codec.id, this_run);
        if current_closed.is_some() && chunk.comp_ticks[slot] == current_closed {
            continue;
        }
        match hash_single_component_merkle_direct(
            world,
            meta.entity,
            entity_ref,
            codec,
            mixed_assets,
        ) {
            Ok(digest) => {
                chunk.comp_digests[slot] = digest;
                chunk.comp_ticks[slot] = current_closed;
            }
            Err(err) if err == WIRE_ERROR => {
                *any_wire_error = true;
                chunk.comp_ticks[slot] = None;
            }
            Err(err) => return Err(err),
        }
    }
    if !*any_wire_error {
        chunk.entity_digests[local] = hash_merkle_entity_from_components(
            id,
            meta,
            &chunk.comp_digests[cs as usize..ce as usize],
        );
    }
    Ok(())
}

fn ensure_chunks_full_bytes(world: &EngineWorld, cache: &mut StateHashCache) -> Result<(), String> {
    let entity_count = world.entities.len();
    let handles = world.entities.ordered_handles();
    let mut buf_encoder: Option<CanonicalEncoder> = None;
    let mut any_wire_error = false;
    for (chunk_idx, chunk) in cache.chunks.iter_mut().enumerate() {
        if chunk.bytes_valid {
            continue;
        }
        let encoder = buf_encoder.get_or_insert_with(CanonicalEncoder::new_buffered);
        chunk.bytes.clear();
        chunk.spans.clear();
        let start_pos = chunk_idx * HASH_CHUNK_ENTITIES;
        let end_pos = (start_pos + HASH_CHUNK_ENTITIES).min(entity_count);
        for &handle in &handles[start_pos..end_pos] {
            let (id, meta) = world
                .entities
                .get_by_handle(handle)
                .expect("ordered handle is live");
            encoder.reset_buffered();
            write_entity_entry_cached(
                encoder,
                world,
                &cache.digest_codecs,
                &cache.arch_digest_ranges,
                &cache.arch_digest_indices,
                id,
                meta,
            )
            .map_err(|error| error.0)?;
            if encoder.has_wire_error() {
                any_wire_error = true;
                continue;
            }
            if !any_wire_error {
                let encoded = encoder.buffered_bytes();
                let span_start = u32::try_from(chunk.bytes.len())
                    .expect("canonical entity chunk byte length exceeds u32::MAX");
                chunk.bytes.extend_from_slice(encoded);
                let span_end = u32::try_from(chunk.bytes.len())
                    .expect("canonical entity chunk byte length exceeds u32::MAX");
                chunk.spans.push((span_start, span_end));
            }
        }
        chunk.bytes_valid = !any_wire_error;
    }
    if any_wire_error {
        return Err(WIRE_ERROR.into());
    }
    Ok(())
}

fn ensure_chunks_fast_digests(
    world: &EngineWorld,
    cache: &mut StateHashCache,
) -> Result<(), String> {
    let entity_count = world.entities.len();
    let handles = world.entities.ordered_handles();
    let this_run = world.ecs.read_change_tick();
    let mut any_wire_error = false;
    for (chunk_idx, chunk) in cache.chunks.iter_mut().enumerate() {
        let start_pos = chunk_idx * HASH_CHUNK_ENTITIES;
        let end_pos = (start_pos + HASH_CHUNK_ENTITIES).min(entity_count);
        if !chunk.fast_layout_valid {
            chunk.entity_digests.clear();
            chunk.comp_spans.clear();
            chunk.comp_digests.clear();
            chunk.comp_ticks.clear();
            chunk.dirty_entity_mask = 0;
            for &handle in &handles[start_pos..end_pos] {
                let (id, meta) = world
                    .entities
                    .get_by_handle(handle)
                    .expect("ordered handle is live");
                push_entity_fast_components(
                    world,
                    &cache.digest_codecs,
                    &cache.arch_digest_ranges,
                    &cache.arch_digest_indices,
                    this_run,
                    id,
                    meta,
                    chunk,
                    &mut any_wire_error,
                )?;
            }
            chunk.fast_layout_valid = !any_wire_error;
            if !any_wire_error {
                chunk.digest = hash_merkle_chunk_leaves(&chunk.entity_digests);
                chunk.digest_valid = true;
            } else {
                chunk.digest_valid = false;
            }
            continue;
        }
        if chunk.dirty_entity_mask != 0 {
            let len = end_pos - start_pos;
            let valid_mask = if len >= 64 {
                u64::MAX
            } else {
                (1u64 << len) - 1
            };
            let mut mask = chunk.dirty_entity_mask & valid_mask;
            while mask != 0 {
                let local = mask.trailing_zeros() as usize;
                mask &= mask - 1;
                let handle = handles[start_pos + local];
                let (id, meta) = world
                    .entities
                    .get_by_handle(handle)
                    .expect("ordered handle is live");
                refresh_entity_fast_components(
                    world,
                    &cache.digest_codecs,
                    &cache.arch_digest_ranges,
                    &cache.arch_digest_indices,
                    this_run,
                    id,
                    meta,
                    chunk,
                    local,
                    &mut any_wire_error,
                )?;
            }
            chunk.dirty_entity_mask = 0;
            chunk.digest_valid = false;
        }
        if !chunk.digest_valid && !any_wire_error {
            chunk.digest = hash_merkle_chunk_leaves(&chunk.entity_digests);
            chunk.digest_valid = true;
        }
    }
    if any_wire_error {
        return Err(WIRE_ERROR.into());
    }
    Ok(())
}

fn patch_state_hash_cache(
    world: &EngineWorld,
    cache: &mut StateHashCache,
    mode: CacheSyncMode,
) -> Result<(), String> {
    let mut buf_encoder: Option<CanonicalEncoder> = None;
    let mut any_wire_error = false;

    if !cache.dirty_positions.is_empty() {
        let handles = world.entities.ordered_handles();
        match mode {
            CacheSyncMode::FastDigestOnly => {
                let this_run = world.ecs.read_change_tick();
                for i in 0..cache.dirty_positions.len() {
                    let pos = cache.dirty_positions[i] as usize;
                    let chunk_idx = pos / HASH_CHUNK_ENTITIES;
                    let local = pos % HASH_CHUNK_ENTITIES;
                    let chunk = &mut cache.chunks[chunk_idx];
                    chunk.bytes_valid = false;
                    chunk.digest_valid = false;
                    if !chunk.fast_layout_valid {
                        continue;
                    }
                    let handle = handles[pos];
                    let (id, meta) = world
                        .entities
                        .get_by_handle(handle)
                        .expect("ordered handle is live");
                    refresh_entity_fast_components(
                        world,
                        &cache.digest_codecs,
                        &cache.arch_digest_ranges,
                        &cache.arch_digest_indices,
                        this_run,
                        id,
                        meta,
                        chunk,
                        local,
                        &mut any_wire_error,
                    )?;
                    chunk.dirty_entity_mask &= !(1u64 << local);
                }
            }
            CacheSyncMode::FullBytes => {
                for i in 0..cache.dirty_positions.len() {
                    let pos = cache.dirty_positions[i] as usize;
                    let chunk_idx = pos / HASH_CHUNK_ENTITIES;
                    let local = pos % HASH_CHUNK_ENTITIES;
                    if !cache.chunks[chunk_idx].bytes_valid {
                        cache.chunks[chunk_idx].dirty_entity_mask |= 1u64 << local;
                        cache.chunks[chunk_idx].digest_valid = false;
                        continue;
                    }
                    let handle = handles[pos];
                    let (id, meta) = world
                        .entities
                        .get_by_handle(handle)
                        .expect("ordered handle is live");
                    let encoder = buf_encoder.get_or_insert_with(CanonicalEncoder::new_buffered);
                    encoder.reset_buffered();
                    write_entity_entry_cached(
                        encoder,
                        world,
                        &cache.digest_codecs,
                        &cache.arch_digest_ranges,
                        &cache.arch_digest_indices,
                        id,
                        meta,
                    )
                    .map_err(|error| error.0)?;
                    if encoder.has_wire_error() {
                        any_wire_error = true;
                        continue;
                    }
                    if !any_wire_error {
                        cache.patch_entity(pos, encoder.buffered_bytes());
                    }
                }
            }
        }
    }

    if !cache.dirty_resource_slots.is_empty() {
        let mut slot_iter = cache.dirty_resource_slots.iter().copied().peekable();
        for (slot, ((name, binding), boxed)) in world
            .registry
            .resources
            .iter()
            .zip(&world.resources)
            .enumerate()
        {
            if slot_iter.peek() != Some(&slot) {
                continue;
            }
            slot_iter.next();
            let version = world.tick_dirty.resource_version(slot);
            let entry = &mut cache.resources[slot];
            match mode {
                CacheSyncMode::FastDigestOnly => {
                    match hash_resource_merkle_direct(name, binding, boxed.as_ref()) {
                        Ok(digest) => {
                            if !(entry.version == version && entry.bytes_valid) {
                                entry.bytes.clear();
                                entry.bytes_valid = false;
                            }
                            entry.digest = digest;
                            entry.digest_valid = true;
                            entry.version = version;
                        }
                        Err(err) if err == WIRE_ERROR => any_wire_error = true,
                        Err(err) => return Err(err),
                    }
                }
                CacheSyncMode::FullBytes => {
                    let encoder = buf_encoder.get_or_insert_with(CanonicalEncoder::new_buffered);
                    encoder.reset_buffered();
                    write_resource_entry(encoder, name, binding, boxed.as_ref())
                        .map_err(|error| error.0)?;
                    if encoder.has_wire_error() {
                        any_wire_error = true;
                        continue;
                    }
                    if !any_wire_error {
                        let keep_fast_digest = entry.version == version && entry.digest_valid;
                        entry.bytes.clear();
                        entry.bytes.extend_from_slice(encoder.buffered_bytes());
                        entry.bytes_valid = true;
                        entry.version = version;
                        if !keep_fast_digest {
                            entry.digest_valid = false;
                        }
                    }
                }
            }
        }
    }
    if any_wire_error {
        return Err(WIRE_ERROR.into());
    }
    Ok(())
}

fn stream_cached_state(
    encoder: &mut CanonicalEncoder,
    engine: &Engine,
    cache: &StateHashCache,
) -> Result<(), CanonicalError> {
    let world = engine.world();
    let mut tuple = CanonicalSerializer { encoder }.serialize_tuple(6)?;
    tuple.serialize_element(&engine.source_revision)?;
    tuple.serialize_element(&engine.tick())?;
    tuple.serialize_element(&engine.seed())?;
    tuple.encoder.write_object_header(4);
    tuple.encoder.write_key("entities");
    tuple.encoder.write_object_header(world.entities.len());
    for chunk in &cache.chunks {
        tuple.encoder.write_direct(&chunk.bytes);
    }
    tuple.encoder.write_str_field("id", &world.scene_id);
    tuple.encoder.write_str_field("label", &world.scene_label);
    tuple
        .encoder
        .write_u32_field("schema_version", scene_projection::SCHEMA_VERSION);
    tuple.encoder.write_object_header(cache.resources.len());
    for res in &cache.resources {
        tuple.encoder.write_direct(&res.bytes);
    }
    let events = world.events();
    tuple.encoder.write_bytes(b"a");
    tuple.encoder.write_len(events.len());
    for event in events {
        event.serialize(CanonicalSerializer {
            encoder: tuple.encoder,
        })?;
    }
    tuple.end()
}

#[inline]
fn write_single_component_cached(
    encoder: &mut CanonicalEncoder,
    world: &EngineWorld,
    entity: crate::Entity,
    entity_ref: bevy_ecs::world::EntityRef<'_>,
    codec: &CachedDigestCodec,
    mixed_assets: bool,
) -> Result<(), CanonicalError> {
    let name = codec.name.as_str();
    let borrowed = (codec.binding.read_ref)(entity_ref);
    if let Some((eligible, writer)) = &codec.live_hash
        && (!codec.asset_refs || !mixed_assets)
        && let Some(val) = borrowed
        && (eligible)(val)
    {
        (writer.0)(encoder, name, val)
    } else if let Some(writer) = codec.binding.stream_hash
        && let Some(val) = borrowed
    {
        let saved = encoder.take_flags();
        let res = (writer.0)(encoder, name, val);
        let (comp_wire_error, _comp_non_finite) = encoder.restore_flags(saved);
        res?;
        if comp_wire_error {
            return Err(CanonicalError(format!("Component {name}: {WIRE_ERROR}")));
        }
        Ok(())
    } else {
        let value = (codec.binding.encode_checked)(&world.ecs, entity, name)
            .map_err(CanonicalError)?
            .expect("Archetype member component present");
        encoder.field(name, &value)
    }
}

#[inline]
fn hash_single_component_merkle_direct(
    world: &EngineWorld,
    entity: crate::Entity,
    entity_ref: bevy_ecs::world::EntityRef<'_>,
    codec: &CachedDigestCodec,
    mixed_assets: bool,
) -> Result<[u8; 32], String> {
    let mut encoder = CanonicalEncoder::new_with_prefix(MERKLE_COMPONENT_DOMAIN);
    write_single_component_cached(&mut encoder, world, entity, entity_ref, codec, mixed_assets)
        .map_err(|error| error.0)?;
    encoder.finish_bytes()
}

#[inline]
fn write_entity_entry_cached(
    encoder: &mut CanonicalEncoder,
    world: &EngineWorld,
    digest_codecs: &[CachedDigestCodec],
    arch_digest_ranges: &[Option<(usize, usize, bool)>],
    arch_digest_indices: &[usize],
    id: &str,
    meta: &EntityMeta,
) -> Result<(), CanonicalError> {
    encoder.write_key(id);
    encoder.write_object_header(3);
    encoder.write_key("components");
    let entity_ref = world.ecs.entity(meta.entity);
    let arch_idx = entity_ref.archetype().id().index();
    let (start, end, mixed_assets) =
        arch_digest_ranges[arch_idx].expect("StateHashCache precomputed every non-empty archetype");
    let indices = &arch_digest_indices[start..end];
    encoder.write_object_header(indices.len());
    for &codec_idx in indices {
        let codec = &digest_codecs[codec_idx];
        write_single_component_cached(
            encoder,
            world,
            meta.entity,
            entity_ref,
            codec,
            mixed_assets,
        )?;
    }
    encoder.write_str_field("label", &meta.label);
    encoder.write_optional_str_field("parent", meta.parent.as_deref());
    Ok(())
}

#[inline]
fn write_entity_entry(
    encoder: &mut CanonicalEncoder,
    world: &EngineWorld,
    codecs: &mut SceneCodecs<'_, '_>,
    id: &str,
    meta: &EntityMeta,
) -> Result<(), CanonicalError> {
    encoder.write_key(id);
    encoder.write_object_header(3);
    encoder.write_key("components");
    let slots = codecs.for_entity(meta.entity);
    encoder.write_object_header(slots.len());
    for slot in slots {
        let name = slot.name;
        if let Some((adapter, borrowed)) = slot.live {
            let writer = adapter
                .hash
                .expect("Digest projection requires an exact writer");
            (writer.0)(encoder, name, borrowed)?;
        } else if let Some(writer) = slot.binding.stream_hash
            && let Some(borrowed) = (slot.binding.read)(&world.ecs, meta.entity)
        {
            let saved = encoder.take_flags();
            let res = (writer.0)(encoder, name, borrowed);
            let (comp_wire_error, _comp_non_finite) = encoder.restore_flags(saved);
            res?;
            if comp_wire_error {
                return Err(CanonicalError(format!("Component {name}: {WIRE_ERROR}")));
            }
        } else {
            let value = (slot.binding.encode_checked)(&world.ecs, meta.entity, name)
                .map_err(CanonicalError)?
                .expect("Archetype member component present");
            encoder.field(name, &value)?;
        }
    }
    encoder.write_str_field("label", &meta.label);
    encoder.write_optional_str_field("parent", meta.parent.as_deref());
    Ok(())
}

/// Zero-DOM, zero-byte-buffer direct Merkle resource hasher: streams canonical resource
/// encoding directly into `Sha256` with `MERKLE_RESOURCE_DOMAIN` at `buf_depth == 0`,
/// matching `hash_merkle_resource(&entry.bytes)` byte-for-byte without copying into
/// `reorder_scratch` or `CachedResourceEntry::bytes`.
#[inline]
fn hash_resource_merkle_direct(
    name: &str,
    binding: &ResourceBinding,
    resource: &dyn Any,
) -> Result<[u8; 32], String> {
    if let Some(writer) = binding.stream_hash.as_ref()
        && let Some(fast_merkle) = writer.fast_merkle.as_ref()
    {
        let mut hasher = Sha256::new();
        hasher.update(MERKLE_RESOURCE_FAST_DOMAIN);
        hasher.update((name.len() as u64).to_le_bytes());
        hasher.update(name.as_bytes());
        fast_merkle(name, resource, &mut |bytes| hasher.update(bytes))?;
        return Ok(hasher.finalize().into());
    }
    let mut encoder = CanonicalEncoder::new_with_prefix(MERKLE_RESOURCE_DOMAIN);
    write_resource_entry(&mut encoder, name, binding, resource).map_err(|error| error.0)?;
    encoder.finish_bytes()
}

#[inline]
fn write_resource_entry(
    encoder: &mut CanonicalEncoder,
    name: &str,
    binding: &ResourceBinding,
    resource: &dyn Any,
) -> Result<(), CanonicalError> {
    if let Some(fast) = &binding.hash
        && (fast.eligible)(resource)
    {
        (fast.writer.canonical)(encoder, name, resource)
    } else if binding.stream_hash_matches_checked
        && let Some(writer) = binding.stream_hash.as_ref()
    {
        let saved = encoder.take_flags();
        let res = (writer.canonical)(encoder, name, resource);
        let (res_wire_error, res_non_finite) = encoder.restore_flags(saved);
        res?;
        if res_wire_error {
            return Err(CanonicalError(format!("Resource {name}: {WIRE_ERROR}")));
        }
        if res_non_finite {
            // Preserve exact serde decode-roundtrip rejection on non-finite floats
            // (e.g. NaN encoded as null for a required float field). If decode succeeds
            // (e.g. Option<f64>), the `z` (null) already streamed is byte-identical.
            binding
                .encode_checked(name, resource)
                .map_err(CanonicalError)?;
        }
        Ok(())
    } else {
        let value = binding
            .encode_checked(name, resource)
            .map_err(CanonicalError)?;
        encoder.field(name, &value)
    }
}

/// Exact `Checkpoint::digest()` streamed directly from live ECS for eligible
/// built-in components/resources, falling back to already-encoded `scene`/
/// `resources` values so nothing is encoded twice.
pub(crate) fn checkpoint_hash(
    engine: &Engine,
    scene: &Scene,
    resources: &BTreeMap<String, Value>,
) -> Result<String, String> {
    let mut encoder = CanonicalEncoder::new();
    write_checkpoint(&mut encoder, engine, scene, resources).map_err(|error| error.0)?;
    encoder.finish()
}

/// The checkpoint's `checksum`, streamed from the live world.
pub(crate) fn live_checkpoint_checksum(engine: &Engine) -> Result<String, String> {
    let mut encoder = CanonicalEncoder::new();
    (|| {
        let mut tuple = CanonicalSerializer {
            encoder: &mut encoder,
        }
        .serialize_tuple(9)?;
        tuple.serialize_element(&1u32)?;
        tuple.serialize_element(CORE_VERSION)?;
        tuple.serialize_element(&engine.fingerprint)?;
        tuple.serialize_element(&engine.source_revision)?;
        tuple.serialize_element(&engine.tick())?;
        tuple.serialize_element(&engine.seed())?;
        write_scene(tuple.encoder, engine.world())?;
        write_resources(tuple.encoder, engine.world())?;
        write_events(tuple.encoder, engine.world())?;
        tuple.end()
    })()
    .map_err(|error| error.0)?;
    encoder.finish()
}

/// The checkpoint as `canonical_hash` sees it: ten fields in sorted order, written directly on
/// the encoder because `serialize_struct` would buffer them.
fn write_checkpoint_object(
    encoder: &mut CanonicalEncoder,
    engine: &Engine,
    checksum: &str,
) -> Result<(), CanonicalError> {
    encoder.write_object_header(10);
    encoder.write_str_field("catalog_hash", &engine.fingerprint);
    encoder.write_str_field("checksum", checksum);
    encoder.write_str_field("engine", CORE_VERSION);
    encoder.write_key("events");
    write_events(encoder, engine.world())?;
    encoder.write_u32_field("format", 1);
    encoder.write_key("resources");
    write_resources(encoder, engine.world())?;
    encoder.write_key("scene");
    write_scene(encoder, engine.world())?;
    encoder.write_str_field("scene_revision", &engine.source_revision);
    encoder.write_u64_field("seed", engine.seed());
    encoder.write_u64_field("tick", engine.tick());
    Ok(())
}

pub(crate) fn live_checkpoint_hash(engine: &Engine, checksum: &str) -> Result<String, String> {
    let mut encoder = CanonicalEncoder::new();
    write_checkpoint_object(&mut encoder, engine, checksum).map_err(|error| error.0)?;
    encoder.finish()
}

pub(crate) fn live_save_digest(
    engine: &Engine,
    checksum: &str,
    format: &str,
    version: u32,
    label: &str,
) -> Result<String, String> {
    let mut encoder = CanonicalEncoder::new();
    encoder.write_tag_len(b'a', 4);
    encoder.write_string(format);
    encoder.write_f64_bits(f64::from(version));
    encoder.write_string(label);
    write_checkpoint_object(&mut encoder, engine, checksum).map_err(|error| error.0)?;
    encoder.finish()
}

fn write_resources(
    encoder: &mut CanonicalEncoder,
    world: &EngineWorld,
) -> Result<(), CanonicalError> {
    encoder.write_object_header(world.registry.resources.len());
    for ((name, binding), boxed) in world.registry.resources.iter().zip(&world.resources) {
        write_resource_entry(encoder, name, binding, boxed.as_ref())?;
    }
    Ok(())
}

// Stream the events slice directly with its exact known length, avoiding
// buffering up to 256 events through `SeqEncoder`.
fn write_events(encoder: &mut CanonicalEncoder, world: &EngineWorld) -> Result<(), CanonicalError> {
    let events = world.events();
    encoder.write_bytes(b"a");
    encoder.write_len(events.len());
    for event in events {
        event.serialize(CanonicalSerializer { encoder })?;
    }
    Ok(())
}

fn write_checkpoint(
    encoder: &mut CanonicalEncoder,
    engine: &Engine,
    scene: &Scene,
    encoded_resources: &BTreeMap<String, Value>,
) -> Result<(), CanonicalError> {
    let mut tuple = CanonicalSerializer { encoder }.serialize_tuple(9)?;
    tuple.serialize_element(&1u32)?;
    tuple.serialize_element(CORE_VERSION)?;
    tuple.serialize_element(&engine.fingerprint)?;
    tuple.serialize_element(&engine.source_revision)?;
    tuple.serialize_element(&engine.tick())?;
    tuple.serialize_element(&engine.seed())?;
    write_scene_with_fallback(tuple.encoder, engine.world(), scene)?;
    let resources = &engine.world().registry.resources;
    tuple.encoder.write_object_header(resources.len());
    for ((name, binding), boxed) in resources.iter().zip(&engine.world().resources) {
        let resource = boxed.as_ref();
        if let Some(fast) = &binding.hash
            && (fast.eligible)(resource)
        {
            (fast.writer.canonical)(tuple.encoder, name, resource)?;
        } else {
            tuple.encoder.field(name, &encoded_resources[name])?;
        }
    }
    let events = engine.world().events();
    tuple.encoder.write_bytes(b"a");
    tuple.encoder.write_len(events.len());
    for event in events {
        event.serialize(CanonicalSerializer {
            encoder: tuple.encoder,
        })?;
    }
    tuple.end()
}

fn write_scene_with_fallback(
    encoder: &mut CanonicalEncoder,
    world: &EngineWorld,
    scene: &Scene,
) -> Result<(), CanonicalError> {
    let mut scratch_guard = world.scene_codecs_scratch.try_lock().ok();
    let mut fallback_scratch = crate::scene_projection::SceneCodecsScratch::default();
    let codecs_scratch = match scratch_guard.as_deref_mut() {
        Some(scratch) => scratch,
        None => &mut fallback_scratch,
    };
    let mut codecs = SceneCodecs::with_scratch(world, Projection::Digest, codecs_scratch);
    encoder.write_object_header(4);
    encoder.write_key("entities");
    encoder.write_object_header(world.entities.len());
    for (id, meta) in &world.entities {
        encoder.write_key(id);
        encoder.write_object_header(3);
        encoder.write_key("components");
        let slots = codecs.for_entity(meta.entity);
        let fallback_components = &scene.entities[id].components;
        encoder.write_object_header(slots.len());
        for slot in slots {
            let name = slot.name;
            if let Some((adapter, borrowed)) = slot.live {
                let writer = adapter
                    .hash
                    .expect("Digest projection requires an exact writer");
                (writer.0)(encoder, name, borrowed)?;
            } else {
                encoder.field(name, &fallback_components[name])?;
            }
        }
        encoder.write_str_field("label", &meta.label);
        encoder.write_optional_str_field("parent", meta.parent.as_deref());
    }
    encoder.write_str_field("id", &world.scene_id);
    encoder.write_str_field("label", &world.scene_label);
    encoder.write_u32_field("schema_version", scene_projection::SCHEMA_VERSION);
    Ok(())
}

// Exactly Engine::hash_snapshot_state's six-tuple. Keep snapshot independent
// as a full-document oracle. All component codecs run before resource codecs.
fn write_state(encoder: &mut CanonicalEncoder, engine: &Engine) -> Result<(), CanonicalError> {
    let mut tuple = CanonicalSerializer { encoder }.serialize_tuple(6)?;
    tuple.serialize_element(&engine.source_revision)?;
    tuple.serialize_element(&engine.tick())?;
    tuple.serialize_element(&engine.seed())?;
    write_scene(tuple.encoder, engine.world())?;
    write_resources(tuple.encoder, engine.world())?;
    write_events(tuple.encoder, engine.world())?;
    tuple.end()
}

fn write_scene(encoder: &mut CanonicalEncoder, world: &EngineWorld) -> Result<(), CanonicalError> {
    // Match Scene and EntityDef in EngineWorld::scene_projection_inner.
    // Write fixed fields in lexical order and stream sorted entity & component
    // maps directly into the digest with zero map-reordering buffers.
    let mut scratch_guard = world.scene_codecs_scratch.try_lock().ok();
    let mut fallback_scratch = crate::scene_projection::SceneCodecsScratch::default();
    let codecs_scratch = match scratch_guard.as_deref_mut() {
        Some(scratch) => scratch,
        None => &mut fallback_scratch,
    };
    let mut codecs = SceneCodecs::with_scratch(world, Projection::Digest, codecs_scratch);
    encoder.write_object_header(4);
    encoder.write_key("entities");
    encoder.write_object_header(world.entities.len());
    for (id, meta) in &world.entities {
        write_entity_entry(encoder, world, &mut codecs, id, meta)?;
    }
    encoder.write_str_field("id", &world.scene_id);
    encoder.write_str_field("label", &world.scene_label);
    encoder.write_u32_field("schema_version", scene_projection::SCHEMA_VERSION);
    Ok(())
}

impl CanonicalEncoder {
    fn field(&mut self, name: &str, value: &impl Serialize) -> Result<(), CanonicalError> {
        self.write_key(name);
        value.serialize(CanonicalSerializer { encoder: self })
    }
}

#[cfg(test)]
mod writer_tests {
    use super::*;
    use crate::{SpriteBatch2d, SpriteInstance2d};
    use engine_model::SurfaceDefinition;
    use serde_json::json;

    fn assert_component_writer_byte_identical<T: Component + Serialize>(
        writer: ComponentWriter,
        name: &str,
        value: &T,
    ) {
        let mut direct_enc = CanonicalEncoder::new_buffered();
        (writer.0)(&mut direct_enc, name, value).expect("direct writer succeeds");
        let direct_bytes = direct_enc.buffered_bytes().to_vec();
        let direct_wire_err = direct_enc.has_wire_error();

        let dom = serde_json::to_value(value).expect("serde_json::to_value succeeds");
        let mut dom_enc = CanonicalEncoder::new_buffered();
        dom_enc.field(name, &dom).expect("dom encoder succeeds");
        let dom_bytes = dom_enc.buffered_bytes().to_vec();
        let dom_wire_err = dom_enc.has_wire_error();

        assert_eq!(
            direct_bytes, dom_bytes,
            "direct ComponentWriter bytes differ from serde_json::to_value for {name}"
        );
        assert_eq!(
            direct_wire_err, dom_wire_err,
            "direct ComponentWriter wire_error differs from serde_json::to_value for {name}"
        );
    }

    fn assert_resource_writer_byte_identical<T: Serialize + 'static>(
        writer: &ResourceWriter,
        name: &str,
        value: &T,
    ) {
        let mut direct_enc = CanonicalEncoder::new_buffered();
        (writer.canonical)(&mut direct_enc, name, value).expect("direct writer succeeds");
        let direct_bytes = direct_enc.buffered_bytes().to_vec();
        let direct_wire_err = direct_enc.has_wire_error();

        let dom = serde_json::to_value(value).expect("serde_json::to_value succeeds");
        let mut dom_enc = CanonicalEncoder::new_buffered();
        dom_enc.field(name, &dom).expect("dom encoder succeeds");
        let dom_bytes = dom_enc.buffered_bytes().to_vec();
        let dom_wire_err = dom_enc.has_wire_error();

        assert_eq!(
            direct_bytes, dom_bytes,
            "direct ResourceWriter bytes differ from serde_json::to_value for {name}"
        );
        assert_eq!(
            direct_wire_err, dom_wire_err,
            "direct ResourceWriter wire_error differs from serde_json::to_value for {name}"
        );
    }

    #[test]
    fn all_direct_component_writers_are_byte_identical_to_serde_json_value() {
        let Some(w_transform) = ComponentWriter::for_transform() else {
            return;
        };
        for t in [
            Transform::default(),
            Transform {
                translation: [-0.0, 1.25, -42.5],
                rotation: [0.0, -0.0, 0.70710677, 0.70710677],
                scale: [2.0, 0.5, 1.0],
            },
            Transform {
                translation: [f32::NAN, f32::INFINITY, f32::NEG_INFINITY],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [f32::MAX, 1.0, 1.0],
            },
        ] {
            assert_component_writer_byte_identical(w_transform, "engine.transform3d@1", &t);
        }

        let w_sprite = ComponentWriter::for_sprite().unwrap();
        for s in [
            Sprite::default(),
            Sprite {
                texture: "a".repeat(64),
                size: [2.5, 3.25],
                anchor: [-0.0, 0.5],
                uv_rect: [0.1, 0.2, 0.8, 0.9],
                flip_x: true,
                flip_y: true,
                tint: [1.5, 0.0, -0.0, 1.0],
                layer: -12,
                filter: "linear".into(),
                orientation: SpriteOrientation::CameraPlane,
                pixel_scale: true,
                depth: SpriteDepth::Pivot,
                alpha: SpriteAlpha::Cutout,
                outline_ids: false,
                blend: SpriteBlend::Additive,
            },
            Sprite {
                tint: [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX],
                ..Default::default()
            },
        ] {
            assert_component_writer_byte_identical(w_sprite, "engine.sprite@1", &s);
        }

        let w_pres = ComponentWriter::for_presentation().unwrap();
        for p in [
            Presentation::default(),
            Presentation {
                active: false,
                role: "hero_🧩".into(),
            },
        ] {
            assert_component_writer_byte_identical(w_pres, "engine.presentation@1", &p);
        }

        let w_shape = ComponentWriter::for_shape().unwrap();
        for sh in [
            Shape {
                kind: "box".into(),
                color: [0.1, -0.0, 0.9],
            },
            Shape {
                kind: "sphere".into(),
                color: [f32::NAN, f32::INFINITY, f32::MAX],
            },
        ] {
            assert_component_writer_byte_identical(w_shape, "engine.shape@1", &sh);
        }

        let w_body = ComponentWriter::for_body().unwrap();
        for b in [
            Body {
                kind: "dynamic".into(),
                solid: true,
            },
            Body {
                kind: "unknown".into(),
                solid: false,
            },
        ] {
            assert_component_writer_byte_identical(w_body, "engine.body@1", &b);
        }

        let w_mesh = ComponentWriter::for_mesh().unwrap();
        for m in [
            Mesh {
                asset: "b".repeat(64),
                node_index: None,
            },
            Mesh {
                asset: "c".repeat(64),
                node_index: Some(0),
            },
            Mesh {
                asset: "d".repeat(64),
                node_index: Some(u32::MAX),
            },
        ] {
            assert_component_writer_byte_identical(w_mesh, "engine.mesh@1", &m);
        }

        let w_cam = ComponentWriter::for_camera2d().unwrap();
        for c in [
            Camera2d {
                height: 10.0,
                minimum_width: 0.0,
                viewport_insets: [0.0; 4],
                offset: [0.0, 0.0],
            },
            Camera2d {
                height: 12.5,
                minimum_width: 16.0,
                viewport_insets: [1.0, 2.0, 3.0, 4.0],
                offset: [-0.0, 0.0],
            },
            Camera2d {
                height: 12.5,
                minimum_width: 16.0,
                viewport_insets: [0.0, -0.0, 5.5, 6.25],
                offset: [0.25, -0.5],
            },
            Camera2d {
                height: f32::NAN,
                minimum_width: f32::INFINITY,
                viewport_insets: [f32::NEG_INFINITY, f32::MAX, 0.0, 1.0],
                offset: [f32::NAN, 0.0],
            },
        ] {
            assert_component_writer_byte_identical(w_cam, "engine.camera2d@1", &c);
        }

        let w_tilemap = ComponentWriter::for_tilemap().unwrap();
        for tm in [
            Tilemap::default(),
            Tilemap {
                texture: "e".repeat(64),
                tile_size: [1.5, 2.0],
                atlas_columns: 8,
                atlas_rows: 4,
                columns: 3,
                tiles: vec![Some(0), None, Some(7), Some(u32::MAX), None],
                tint: [1.0, 0.5, -0.0, 0.75],
                layer: -3,
                filter: "linear".into(),
            },
            Tilemap {
                tile_size: [f32::NAN, f32::INFINITY],
                tint: [f32::MAX, 1.0, 1.0, 1.0],
                ..Default::default()
            },
        ] {
            assert_component_writer_byte_identical(w_tilemap, "engine.tilemap@1", &tm);
        }

        let w_surface = ComponentWriter::for_surface().unwrap();
        for sf in [
            Surface(SurfaceDefinition {
                program: "f".repeat(64),
                parameters: BTreeMap::new(),
            }),
            Surface(SurfaceDefinition {
                program: "1".repeat(64),
                parameters: BTreeMap::from([
                    ("z_param".into(), json!([1.0, -0.0, 3.5])),
                    ("a_param".into(), json!(0.25)),
                    ("nested".into(), json!({"z": 1, "a": [null, true, "é"]})),
                ]),
            }),
            Surface(SurfaceDefinition {
                program: "2".repeat(64),
                parameters: BTreeMap::from([("huge".into(), json!(u64::MAX))]),
            }),
        ] {
            assert_component_writer_byte_identical(w_surface, "engine.surface@1", &sf);
        }
    }

    #[test]
    fn all_direct_resource_writers_are_byte_identical_to_serde_json_value() {
        let Some(w_lifecycle) = ResourceWriter::for_entity_lifecycle() else {
            return;
        };
        for l in [
            entity_lifecycle::EntityLifecycle::default(),
            entity_lifecycle::EntityLifecycle {
                serial: 42,
                generations: BTreeMap::from([
                    ("20000000-0000-4000-8000-000000000002".into(), 2),
                    ("20000000-0000-4000-8000-000000000001".into(), 1),
                ]),
            },
            entity_lifecycle::EntityLifecycle {
                serial: u64::MAX,
                generations: BTreeMap::from([("a".into(), u64::MAX)]),
            },
        ] {
            assert_resource_writer_byte_identical(
                &w_lifecycle,
                entity_lifecycle::ENTITY_LIFECYCLE,
                &l,
            );
        }

        let w_actions = ResourceWriter::for_previous_actions().unwrap();
        for pa in [
            PreviousActions::default(),
            PreviousActions {
                actions: BTreeMap::from([
                    ("move_x".into(), -0.0),
                    ("jump".into(), 1.0),
                    ("dash".into(), 0.5),
                ]),
            },
            PreviousActions {
                actions: BTreeMap::from([("nan".into(), f32::NAN), ("big".into(), f32::MAX)]),
            },
        ] {
            assert_resource_writer_byte_identical(&w_actions, crate::PREVIOUS_ACTIONS, &pa);
        }

        let w_batches = ResourceWriter::for_sprite_batches2d().unwrap();
        for sb in [
            SpriteBatches2d::default(),
            SpriteBatches2d {
                batches: vec![
                    SpriteBatch2d {
                        texture: "a".repeat(64),
                        filter: "nearest".into(),
                        layer: 0,
                        blend: SpriteBlend::Alpha,
                        instances: vec![SpriteInstance2d::default()],
                    },
                    SpriteBatch2d {
                        texture: "b".repeat(64),
                        filter: "linear".into(),
                        layer: -5,
                        blend: SpriteBlend::Additive,
                        instances: vec![
                            SpriteInstance2d {
                                id: 7,
                                position: [1.0, -0.0, 2.5],
                                rotation: 0.75,
                                size: [2.0, 3.0],
                                anchor: [0.25, 0.75],
                                uv_rect: [0.0, 0.0, 0.5, 0.5],
                                tint: [1.0, 0.8, 0.6, 0.9],
                                flip_x: true,
                                flip_y: true,
                            },
                            SpriteInstance2d {
                                id: 0,
                                position: [f32::NAN, f32::INFINITY, f32::MAX],
                                rotation: -0.0,
                                ..Default::default()
                            },
                            SpriteInstance2d {
                                rotation: f32::NAN,
                                ..Default::default()
                            },
                        ],
                    },
                ],
            },
        ] {
            assert_resource_writer_byte_identical(&w_batches, crate::SPRITE_BATCHES2D, &sb);
        }
    }

    #[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
    struct UnsortedGameState {
        z_ticks: u64,
        a_score: i64,
        m_ratio: f32,
        opt_metric: Option<f64>,
        b_tags: BTreeMap<String, Vec<u32>>,
    }

    #[test]
    fn fast_state_hash_direct_resource_stream_and_structural_carryover_match_uncached_bit_exact() {
        let mut b = crate::EngineBuilder::new();
        b.register_resource("game.unsorted@1", UnsortedGameState::default(), |_| Ok(()))
            .unwrap();
        b.enable_action_edges().unwrap();

        let uuid = |n: usize| format!("da000000-0000-4000-8000-{n:012}");
        let make_ent = |x: f32| engine_model::EntityDef {
            label: format!("E{x}"),
            parent: None,
            components: BTreeMap::from([(
                engine_model::TRANSFORM.into(),
                json!(Transform {
                    translation: [x, 0.0, 0.0],
                    ..Default::default()
                }),
            )]),
        };
        let mut entities = BTreeMap::new();
        for i in 1..=140 {
            entities.insert(uuid(i * 2), make_ent(i as f32));
        }
        let scene = Scene {
            schema_version: 1,
            id: "da000000-0000-4000-8000-ffffffffffff".into(),
            label: "fast-hash-parity".into(),
            entities,
        };
        let mut engine = b.build(scene, 77).unwrap();

        // Warm via fast_state_hash() first (FastDigestOnly mode), then interleave state_hash().
        assert_eq!(
            engine.fast_state_hash().unwrap(),
            fast_hash_uncached(&engine).unwrap()
        );
        assert_eq!(
            engine.state_hash().unwrap(),
            hash_uncached(&engine).unwrap()
        );

        // Mutate resource + 1 entity across ticks and verify fast_state_hash & state_hash parity.
        for step in 1..=5u64 {
            {
                let st = engine.world.resource_mut::<UnsortedGameState>().unwrap();
                st.z_ticks = step;
                st.a_score = -(step as i64) * 10;
                st.m_ratio = if step == 2 { -0.0 } else { step as f32 * 0.25 };
                st.opt_metric = Some(step as f64 * 1.5);
                st.b_tags.insert(format!("k{step}"), vec![step as u32, 99]);
            }
            engine
                .world
                .get_mut::<Transform>(&uuid(10))
                .unwrap()
                .translation[1] = step as f32;
            engine.step(crate::InputState::default()).unwrap();
            assert_eq!(
                engine.fast_state_hash().unwrap(),
                fast_hash_uncached(&engine).unwrap(),
                "fast_state_hash mismatch on steady step {step}"
            );
            if step % 2 == 0 {
                assert_eq!(
                    engine.state_hash().unwrap(),
                    hash_uncached(&engine).unwrap(),
                    "state_hash mismatch on steady step {step}"
                );
            }
        }

        // 1-spawn in the middle + 1-despawn (exercises incremental chunk carry-over & resource preservation!).
        engine.world.spawn(&uuid(71), make_ent(71.0)).unwrap();
        assert_eq!(
            engine.fast_state_hash().unwrap(),
            fast_hash_uncached(&engine).unwrap()
        );
        assert_eq!(
            engine.state_hash().unwrap(),
            hash_uncached(&engine).unwrap()
        );

        engine.world.despawn(&uuid(140)).unwrap();
        engine.step(crate::InputState::default()).unwrap();
        assert_eq!(
            engine.fast_state_hash().unwrap(),
            fast_hash_uncached(&engine).unwrap()
        );
        assert_eq!(
            engine.state_hash().unwrap(),
            hash_uncached(&engine).unwrap()
        );

        // Non-finite float on required field must fail identically in fast_state_hash & state_hash!
        engine
            .world
            .resource_mut::<UnsortedGameState>()
            .unwrap()
            .m_ratio = f32::NAN;
        assert!(engine.fast_state_hash().is_err());
        assert!(engine.state_hash().is_err());
        engine
            .world
            .resource_mut::<UnsortedGameState>()
            .unwrap()
            .m_ratio = 1.0;

        // Non-finite float on Option<f64> encodes as null identically to serde_json::Value!
        engine
            .world
            .resource_mut::<UnsortedGameState>()
            .unwrap()
            .opt_metric = Some(f64::NAN);
        assert_eq!(
            engine.fast_state_hash().unwrap(),
            fast_hash_uncached(&engine).unwrap()
        );
        assert_eq!(
            engine.state_hash().unwrap(),
            hash_uncached(&engine).unwrap()
        );
    }

    #[test]
    fn fast_merkle_resource_interleaved_with_state_hash_matches_uncached_bit_exact() {
        #[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
        struct BinaryBlobState {
            counter: u64,
            payload: Vec<u8>,
        }
        fn hash_blob(state: &BinaryBlobState, sink: &mut dyn FnMut(&[u8])) -> Result<(), String> {
            sink(&state.counter.to_le_bytes());
            sink(&(state.payload.len() as u64).to_le_bytes());
            sink(&state.payload);
            Ok(())
        }
        let mut builder = crate::EngineBuilder::new();
        builder
            .register_resource("test.binary_blob@1", BinaryBlobState::default(), |_| Ok(()))
            .unwrap();
        builder
            .register_resource_fast_merkle_hash::<BinaryBlobState>("test.binary_blob@1", hash_blob)
            .unwrap();
        let scene = Scene {
            schema_version: 1,
            id: "da000000-0000-4000-8000-eeeeeeeeeeee".into(),
            label: "fast-merkle-interleave".into(),
            entities: BTreeMap::new(),
        };
        let mut engine = builder.build(scene, 9).unwrap();

        // Call state_hash() FIRST, then fast_state_hash() on the exact same tick!
        assert_eq!(
            engine.state_hash().unwrap(),
            hash_uncached(&engine).unwrap()
        );
        assert_eq!(
            engine.fast_state_hash().unwrap(),
            fast_hash_uncached(&engine).unwrap()
        );

        // Mutate resource, step, interleave in both orders.
        for step_idx in 1..=5u64 {
            let blob = engine.world.resource_mut::<BinaryBlobState>().unwrap();
            blob.counter = step_idx;
            blob.payload.push(step_idx as u8);
            engine.step(crate::InputState::default()).unwrap();
            if step_idx % 2 == 0 {
                assert_eq!(
                    engine.state_hash().unwrap(),
                    hash_uncached(&engine).unwrap()
                );
                assert_eq!(
                    engine.fast_state_hash().unwrap(),
                    fast_hash_uncached(&engine).unwrap()
                );
            } else {
                assert_eq!(
                    engine.fast_state_hash().unwrap(),
                    fast_hash_uncached(&engine).unwrap()
                );
                assert_eq!(
                    engine.state_hash().unwrap(),
                    hash_uncached(&engine).unwrap()
                );
            }
        }
    }
}
