//! Bounded weighted XY meshes. Existing Transform/Rig systems own bone poses;
//! skinning is a read-only presentation operation with explicit rest bindings.
use crate::{Component, EngineBuilder, EngineWorld, Transform};
use engine_model::{Diagnostic, Scene};
use glam::{Mat3, Mat4, Vec2, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

pub const SPRITE_SKIN2D: &str = "engine.sprite_skin2d@1";
pub const MAX_SPRITE_SKIN_VERTICES: usize = 512;
pub const MAX_SPRITE_SKIN_TRIANGLES: usize = 1024;
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpriteVertex2d {
    pub position: [f32; 2],
    /// Normalized within the Sprite's current atlas frame, measured from top-left.
    pub uv: [f32; 2],
    pub joints: [u16; 4],
    pub weights: [f32; 4],
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpriteBone2d {
    pub entity: String,
    /// Column-major affine mesh-local -> bone-local rest mapping.
    pub inverse_bind: [[f32; 3]; 3],
}
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpriteSkin2d {
    pub bones: Vec<SpriteBone2d>,
    pub vertices: Vec<SpriteVertex2d>,
    pub triangles: Vec<[u16; 3]>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenderSpriteSkin2d {
    pub source: SpriteSkin2d,
    /// Planar world bone matrices; owner world matrix remains RenderEntity-owned.
    pub bone_world: Vec<[[f32; 3]; 3]>,
}
fn uuid(id: &str) -> bool {
    engine_model::is_canonical_uuid(id)
}
fn affine(m: Mat3) -> bool {
    m.is_finite()
        && m.to_cols_array().iter().all(|v| v.abs() <= 100000.)
        && m.x_axis.z == 0.
        && m.y_axis.z == 0.
        && m.z_axis.z == 1.
        && m.determinant().abs() >= 1e-8
}
/// Extract XY affine geometry; reject out-of-plane rotation. Z translation only
/// sets painter depth on the sprite and is not a bone displacement channel.
pub fn sprite_planar_matrix(m: Mat4) -> Result<Mat3, String> {
    if !m.is_finite()
        || m.to_cols_array().iter().any(|v| v.abs() > 100000.)
        || m.x_axis.z.abs() > 1e-6
        || m.y_axis.z.abs() > 1e-6
        || m.z_axis.x.abs() > 1e-6
        || m.z_axis.y.abs() > 1e-6
        || m.x_axis.w != 0.
        || m.y_axis.w != 0.
        || m.z_axis.w != 0.
        || m.w_axis.w != 1.
        || m.z_axis.z.abs() < 1e-6
    {
        return Err(
            "Sprite skin needs bounded invertible planar XY frames (Z rotation only)".into(),
        );
    }
    let p = Mat3::from_cols(
        Vec3::new(m.x_axis.x, m.x_axis.y, 0.),
        Vec3::new(m.y_axis.x, m.y_axis.y, 0.),
        Vec3::new(m.w_axis.x, m.w_axis.y, 1.),
    );
    if !affine(p) {
        return Err("Sprite skin planar frame is singular or out of bounds".into());
    }
    Ok(p)
}
fn validate(s: &SpriteSkin2d) -> Result<(), String> {
    if s.bones.is_empty()
        || s.bones.len() > 32
        || s.vertices.len() < 3
        || s.vertices.len() > MAX_SPRITE_SKIN_VERTICES
        || s.triangles.is_empty()
        || s.triangles.len() > MAX_SPRITE_SKIN_TRIANGLES
        || s.bones
            .iter()
            .any(|b| !uuid(&b.entity) || !affine(Mat3::from_cols_array_2d(&b.inverse_bind)))
        || s.bones
            .iter()
            .map(|b| &b.entity)
            .collect::<BTreeSet<_>>()
            .len()
            != s.bones.len()
    {
        return Err("Sprite skin requires1..32 distinct bones,3..512 vertices,1..1024 triangles and bounded affine inverse binds".into());
    }
    for v in &s.vertices {
        let sum: f32 = v.weights.iter().sum();
        if v.position
            .iter()
            .any(|v| !v.is_finite() || v.abs() > 10000.)
            || v.uv
                .iter()
                .any(|v| !v.is_finite() || !(0. ..=1.).contains(v))
            || v.joints.iter().any(|i| usize::from(*i) >= s.bones.len())
            || v.weights
                .iter()
                .any(|w| !w.is_finite() || !(0. ..=1.).contains(w))
            || (sum - 1.).abs() > 0.0001
        {
            return Err("Sprite vertices require bounded XY, frame UV0..1, valid bone indices and nonnegative weights summing to1 (1e-4 admission tolerance; normalized when sampled)".into());
        }
    }
    for t in &s.triangles {
        if t.iter().any(|i| usize::from(*i) >= s.vertices.len())
            || t[0] == t[1]
            || t[0] == t[2]
            || t[1] == t[2]
        {
            return Err("Sprite triangle index is out of range or repeated".into());
        }
        let [a, b, c] = t.map(|i| Vec2::from_array(s.vertices[usize::from(i)].position));
        if (b - a).perp_dot(c - a).abs() < 1e-8 {
            return Err("Sprite source triangle is degenerate".into());
        }
    }
    Ok(())
}
/// Pure read-only deformation shared by rendering, picking and admission.
pub fn deform_sprite_skin(s: &RenderSpriteSkin2d, owner: Mat4) -> Result<Vec<[f32; 2]>, String> {
    validate(&s.source)?;
    if s.bone_world.len() != s.source.bones.len() {
        return Err("Sprite skin palette size mismatch".into());
    }
    let inverse = sprite_planar_matrix(owner)?.inverse();
    let mut palette = Vec::with_capacity(s.bone_world.len());
    for (frame, bone) in s.bone_world.iter().zip(&s.source.bones) {
        let frame = Mat3::from_cols_array_2d(frame);
        if !affine(frame) {
            return Err("Sprite palette has invalid planar frame".into());
        }
        palette.push(inverse * frame * Mat3::from_cols_array_2d(&bone.inverse_bind));
    }
    s.source
        .vertices
        .iter()
        .map(|v| {
            let mut p = Vec2::ZERO;
            let sum: f32 = v.weights.iter().sum();
            for i in 0..4 {
                if v.weights[i] > 0. {
                    p += palette[usize::from(v.joints[i])]
                        .transform_point2(Vec2::from_array(v.position))
                        * (v.weights[i] / sum);
                }
            }
            if !p.is_finite() || p.abs().max_element() > 100000. {
                return Err("Deformed sprite vertex exceeds finite local bounds".into());
            }
            Ok(p.to_array())
        })
        .collect()
}
fn source_matrix(s: &Scene, id: &str, cache: &mut BTreeMap<String, Mat4>) -> Result<Mat4, String> {
    if let Some(m) = cache.get(id) {
        return Ok(*m);
    }
    let mut chain = Vec::new();
    let mut current = Some(id);
    let mut seen = BTreeSet::new();
    while let Some(id) = current {
        if !seen.insert(id) || seen.len() > 256 {
            return Err("Sprite bone hierarchy is cyclic or too deep".into());
        }
        let e = s
            .entities
            .get(id)
            .ok_or("Sprite bone/ancestor is missing")?;
        let t: Transform = e
            .components
            .get("engine.transform3d@1")
            .map(Transform::deserialize)
            .transpose()
            .map_err(|e| e.to_string())?
            .unwrap_or_default();
        chain.push((id, t));
        current = e.parent.as_deref();
    }
    let mut m = Mat4::IDENTITY;
    for (id, t) in chain.into_iter().rev() {
        m *= Mat4::from_scale_rotation_translation(
            t.scale.into(),
            glam::Quat::from_array(t.rotation),
            t.translation.into(),
        );
        cache.insert(id.to_owned(), m);
    }
    Ok(m)
}
/// Read-only bind preparation from the caller's observed rest transforms. Never
/// samples a live animation or silently repins an existing authored binding.
pub fn prepare_sprite_skin2d(
    scene: &Scene,
    entity: &str,
    bones: Vec<String>,
    vertices: Vec<SpriteVertex2d>,
    triangles: Vec<[u16; 3]>,
) -> Result<SpriteSkin2d, String> {
    if bones.is_empty()
        || bones.len() > 32
        || vertices.len() > MAX_SPRITE_SKIN_VERTICES
        || triangles.len() > MAX_SPRITE_SKIN_TRIANGLES
    {
        return Err("Sprite skin preparation exceeds capacity".into());
    }
    if !scene
        .entities
        .get(entity)
        .is_some_and(|e| e.components.contains_key("engine.sprite@1"))
    {
        return Err("Sprite skin destination requires an existing Sprite".into());
    }
    let mut cache = BTreeMap::new();
    let owner = sprite_planar_matrix(source_matrix(scene, entity, &mut cache)?)?;
    let bones = bones
        .into_iter()
        .map(|id| {
            if !scene
                .entities
                .get(&id)
                .is_some_and(|e| e.components.contains_key("engine.transform3d@1"))
            {
                return Err("Sprite bone requires Transform".into());
            }
            let mut inverse =
                sprite_planar_matrix(source_matrix(scene, &id, &mut cache)?)?.inverse() * owner;
            // Explicit affine transport; Mat3 inverse may round the homogeneous1.
            inverse.x_axis.z = 0.;
            inverse.y_axis.z = 0.;
            inverse.z_axis.z = 1.;
            Ok(SpriteBone2d {
                entity: id,
                inverse_bind: inverse.to_cols_array_2d(),
            })
        })
        .collect::<Result<_, String>>()?;
    let result = SpriteSkin2d {
        bones,
        vertices,
        triangles,
    };
    validate(&result)?;
    Ok(result)
}
fn validate_scene(s: &Scene) -> Vec<Diagnostic> {
    let result = (|| -> Result<(), String> {
        let mut cache = BTreeMap::new();
        let mut count = 0;
        let mut vertices = 0;
        let mut primitives = 0usize;
        for e in s.entities.values() {
            primitives += e
                .components
                .get("engine.tilemap@1")
                .and_then(|v| v["tiles"].as_array())
                .map_or(0, Vec::len);
            primitives += if e.components.contains_key(SPRITE_SKIN2D) {
                e.components[SPRITE_SKIN2D]["triangles"]
                    .as_array()
                    .map_or(0, Vec::len)
            } else {
                usize::from(e.components.contains_key("engine.sprite@1"))
            };
        }
        if primitives > engine_model::MAX_2D_QUADS {
            return Err("Scene exceeds65536 sprite/tile/skin primitives".into());
        }
        for (id, e) in &s.entities {
            let Some(v) = e.components.get(SPRITE_SKIN2D) else {
                continue;
            };
            count += 1;
            let skin = SpriteSkin2d::deserialize(v).map_err(|e| e.to_string())?;
            validate(&skin)?;
            vertices += skin.vertices.len();
            if count > 128 || vertices > 32768 {
                return Err("Scene exceeds sprite skin capacity".into());
            }
            if e.components.contains_key("engine.skin@1")
                || e.components.contains_key("engine.mesh@1")
                || e.components.contains_key("engine.tilemap@1")
            {
                return Err("Sprite skin cannot also own mesh/3D skin/tilemap geometry".into());
            }
            let owner = source_matrix(s, id, &mut cache)?;
            let bone_world = skin
                .bones
                .iter()
                .map(|b| {
                    if !s
                        .entities
                        .get(&b.entity)
                        .is_some_and(|e| e.components.contains_key("engine.transform3d@1"))
                    {
                        return Err("Sprite bone requires Transform".into());
                    }
                    Ok(
                        sprite_planar_matrix(source_matrix(s, &b.entity, &mut cache)?)?
                            .to_cols_array_2d(),
                    )
                })
                .collect::<Result<_, String>>()?;
            deform_sprite_skin(
                &RenderSpriteSkin2d {
                    source: skin,
                    bone_world,
                },
                owner,
            )?;
        }
        if count > 128 || vertices > 32768 {
            return Err("Scene exceeds128 sprite skins or32768 weighted vertices".into());
        }
        Ok(())
    })();
    result
        .err()
        .map(|e| vec![Diagnostic::new("sprite_skin2d", "/entities", e)])
        .unwrap_or_default()
}
fn validate_deformed_sprite_skin(s: &RenderSpriteSkin2d, owner: Mat4) -> Result<(), String> {
    validate(&s.source)?;
    if s.bone_world.len() != s.source.bones.len() {
        return Err("Sprite skin palette size mismatch".into());
    }
    let inverse = sprite_planar_matrix(owner)?.inverse();
    let mut palette = [Mat3::IDENTITY; 32];
    for ((dst, frame), bone) in palette.iter_mut().zip(&s.bone_world).zip(&s.source.bones) {
        let frame = Mat3::from_cols_array_2d(frame);
        if !affine(frame) {
            return Err("Sprite palette has invalid planar frame".into());
        }
        *dst = inverse * frame * Mat3::from_cols_array_2d(&bone.inverse_bind);
    }
    for v in &s.source.vertices {
        let mut p = Vec2::ZERO;
        let sum: f32 = v.weights.iter().sum();
        for i in 0..4 {
            if v.weights[i] > 0. {
                p += palette[usize::from(v.joints[i])]
                    .transform_point2(Vec2::from_array(v.position))
                    * (v.weights[i] / sum);
            }
        }
        if !p.is_finite() || p.abs().max_element() > 100000. {
            return Err("Deformed sprite vertex exceeds finite local bounds".into());
        }
    }
    Ok(())
}

pub(crate) fn presentation(
    w: &EngineWorld,
    id: &str,
) -> Result<Option<RenderSpriteSkin2d>, String> {
    let mut slot = None;
    presentation_into(w, id, &mut slot)?;
    Ok(slot.map(|boxed| *boxed))
}

pub(crate) fn presentation_into(
    w: &EngineWorld,
    id: &str,
    dst: &mut Option<Box<RenderSpriteSkin2d>>,
) -> Result<(), String> {
    let Some(s) = w.get::<SpriteSkin2d>(id) else {
        *dst = None;
        return Ok(());
    };
    if w.get::<crate::Sprite>(id).is_none()
        || w.get::<crate::Mesh>(id).is_some()
        || w.get::<crate::Skin>(id).is_some()
        || w.get::<crate::Tilemap>(id).is_some()
    {
        return Err("Sprite skin needs exclusive Sprite geometry".into());
    }
    let mut target = match dst.take() {
        Some(mut boxed) => {
            boxed.source.bones.truncate(s.bones.len());
            for (dst_bone, src_bone) in boxed.source.bones.iter_mut().zip(&s.bones) {
                dst_bone.entity.clone_from(&src_bone.entity);
                dst_bone.inverse_bind = src_bone.inverse_bind;
            }
            if boxed.source.bones.len() < s.bones.len() {
                boxed
                    .source
                    .bones
                    .extend(s.bones[boxed.source.bones.len()..].iter().cloned());
            }
            boxed.source.vertices.clone_from(&s.vertices);
            boxed.source.triangles.clone_from(&s.triangles);
            boxed.bone_world.clear();
            boxed
        }
        None => Box::new(RenderSpriteSkin2d {
            source: s.clone(),
            bone_world: Vec::with_capacity(s.bones.len()),
        }),
    };
    for b in &s.bones {
        if w.get::<Transform>(&b.entity).is_none() {
            return Err("Sprite bone is missing Transform".into());
        }
        target
            .bone_world
            .push(sprite_planar_matrix(w.world_matrix(&b.entity)?)?.to_cols_array_2d());
    }
    validate_deformed_sprite_skin(&target, w.world_matrix(id)?)?;
    *dst = Some(target);
    Ok(())
}
pub(crate) fn register(b: &mut EngineBuilder) -> Result<(), String> {
    b.register_component::<SpriteSkin2d>(SPRITE_SKIN2D,json!({"requires":["engine.sprite@1","engine.transform3d@1"],"entity_references":["/bones/*/entity"],"description":"Read-only planar weighted sprite mesh; existing Transform/Rig animation supplies bones. Sprite owns atlas,tint,layer,filter and flips; mesh-local meter geometry replaces Sprite size/anchor. No collision deformation. 128skins/32768vertices per scene.","fields":{"bones":"1..32 distinct {entity:Transform UUID,inverse_bind:column-major affine3x3}","vertices":"3..512 {position:XY meters +/-10000,uv:frame-relative top-left0..1,joints:4u16,weights:4 nonnegative floats sum1}","triangles":"1..1024 triples of distinct vertex indices; nondegenerate source area"}}),validate)?;
    b.model_registry_mut()
        .register_scene_validator(SPRITE_SKIN2D, validate_scene)?;
    b.add_restore_validator(|w| {
        let mut skin_count = 0usize;
        let mut skin_vertices = 0usize;
        for (_, skin) in w.iter::<SpriteSkin2d>() {
            skin_count += 1;
            skin_vertices += skin.vertices.len();
        }
        if skin_count > 128 || skin_vertices > 32768 {
            return Err("Sprite skin scene budget exceeded".into());
        }
        let primitives = w
            .iter::<crate::Tilemap>()
            .map(|(_, tilemap)| tilemap.tiles.len())
            .sum::<usize>()
            + w.iter::<crate::Sprite>()
                .map(|(id, _)| w.get::<SpriteSkin2d>(id).map_or(1, |s| s.triangles.len()))
                .sum::<usize>();
        if primitives > engine_model::MAX_2D_QUADS {
            return Err("World exceeds65536 sprite/tile/skin primitives".into());
        }
        for (id, _) in w.iter::<SpriteSkin2d>() {
            presentation(w, id)?;
        }
        Ok(())
    });
    Ok(())
}
