use crate::{
    Camera2d, DebugDraw, Decal, DitherFade, EngineWorld, Entity, EntityMeta, EnvironmentLighting,
    GpuParticleEmitter, GpuParticleState, Light, Light2d, Light2dEnvironment, Light2dOccluder,
    Light2dReceiver, Lightmap, Lod, Material, Mesh, MeshLod, MorphWeights, PixelSnap, Presentation,
    ProceduralMesh, ReflectionProbe, RenderEntity, RenderPipeline, Shape, Skin, Sprite,
    SpriteSkin2d, Surface, Terrain, Tilemap, Transform, ViewTexture, instances, parallel, skin,
    sprite_skin2d, typed_queries, vat_crowd,
};
use glam::{Mat4, Quat, Vec3};
use std::{any::TypeId, sync::Arc};

const BIT_SHAPE: u64 = 1 << 0;
const BIT_MATERIAL: u64 = 1 << 1;
const BIT_MESH: u64 = 1 << 2;
const BIT_PRESENTATION: u64 = 1 << 3;
const BIT_SPRITE: u64 = 1 << 4;
const BIT_SKIN: u64 = 1 << 5;
const BIT_SPRITE_SKIN2D: u64 = 1 << 6;
const BIT_PROCEDURAL_MESH: u64 = 1 << 7;
const BIT_INSTANCE_SET: u64 = 1 << 8;
const BIT_INSTANCE_BURST: u64 = 1 << 9;
const BIT_GPU_PARTICLE_EMITTER: u64 = 1 << 10;
const BIT_GPU_PARTICLE_STATE: u64 = 1 << 11;
const BIT_TERRAIN: u64 = 1 << 12;
const BIT_DECAL: u64 = 1 << 13;
const BIT_ENV_LIGHTING: u64 = 1 << 14;
const BIT_REFLECTION_PROBE: u64 = 1 << 15;
const BIT_LIGHTMAP: u64 = 1 << 16;
const BIT_DEBUG_DRAW: u64 = 1 << 17;
const BIT_MORPH_WEIGHTS: u64 = 1 << 18;
const BIT_SURFACE: u64 = 1 << 19;
const BIT_VIEW_TEXTURE: u64 = 1 << 20;
const BIT_RENDER_PIPELINE: u64 = 1 << 21;
const BIT_LIGHT: u64 = 1 << 22;
const BIT_LIGHT2D: u64 = 1 << 23;
const BIT_LIGHT2D_ENV: u64 = 1 << 24;
const BIT_LIGHT2D_RECEIVER: u64 = 1 << 25;
const BIT_LIGHT2D_OCCLUDER: u64 = 1 << 26;
const BIT_LOD: u64 = 1 << 27;
const BIT_MESH_LOD: u64 = 1 << 28;
const BIT_PIXEL_SNAP: u64 = 1 << 29;
const BIT_DITHER_FADE: u64 = 1 << 30;
const BIT_TILEMAP: u64 = 1 << 31;
const BIT_CAMERA2D: u64 = 1 << 32;
const BIT_VAT_CROWD: u64 = 1 << 33;

const EXOTIC_PRESENTATION_BITS: u64 = !((1u64 << 5) - 1);

/// Cached per-archetype bitmask of present presentation components on an [`EngineWorld`].
/// Rebuilt lazily only when the ECS world ID, archetype count, or component count changes.
#[derive(Default)]
pub(crate) struct PresentationArchCache {
    ecs_id: Option<bevy_ecs::world::WorldId>,
    archetype_count: usize,
    component_count: usize,
    masks: Arc<[u64]>,
}

fn build_presentation_arch_masks(ecs: &crate::EcsWorld) -> Arc<[u64]> {
    let components = ecs.components();
    let specs: [(TypeId, u64); 34] = [
        (TypeId::of::<Shape>(), BIT_SHAPE),
        (TypeId::of::<Material>(), BIT_MATERIAL),
        (TypeId::of::<Mesh>(), BIT_MESH),
        (TypeId::of::<Presentation>(), BIT_PRESENTATION),
        (TypeId::of::<Sprite>(), BIT_SPRITE),
        (TypeId::of::<Skin>(), BIT_SKIN),
        (TypeId::of::<SpriteSkin2d>(), BIT_SPRITE_SKIN2D),
        (TypeId::of::<ProceduralMesh>(), BIT_PROCEDURAL_MESH),
        (TypeId::of::<instances::InstanceSet>(), BIT_INSTANCE_SET),
        (TypeId::of::<instances::InstanceBurst>(), BIT_INSTANCE_BURST),
        (TypeId::of::<GpuParticleEmitter>(), BIT_GPU_PARTICLE_EMITTER),
        (TypeId::of::<GpuParticleState>(), BIT_GPU_PARTICLE_STATE),
        (TypeId::of::<Terrain>(), BIT_TERRAIN),
        (TypeId::of::<Decal>(), BIT_DECAL),
        (TypeId::of::<EnvironmentLighting>(), BIT_ENV_LIGHTING),
        (TypeId::of::<ReflectionProbe>(), BIT_REFLECTION_PROBE),
        (TypeId::of::<Lightmap>(), BIT_LIGHTMAP),
        (TypeId::of::<DebugDraw>(), BIT_DEBUG_DRAW),
        (TypeId::of::<MorphWeights>(), BIT_MORPH_WEIGHTS),
        (TypeId::of::<Surface>(), BIT_SURFACE),
        (TypeId::of::<ViewTexture>(), BIT_VIEW_TEXTURE),
        (TypeId::of::<RenderPipeline>(), BIT_RENDER_PIPELINE),
        (TypeId::of::<Light>(), BIT_LIGHT),
        (TypeId::of::<Light2d>(), BIT_LIGHT2D),
        (TypeId::of::<Light2dEnvironment>(), BIT_LIGHT2D_ENV),
        (TypeId::of::<Light2dReceiver>(), BIT_LIGHT2D_RECEIVER),
        (TypeId::of::<Light2dOccluder>(), BIT_LIGHT2D_OCCLUDER),
        (TypeId::of::<Lod>(), BIT_LOD),
        (TypeId::of::<MeshLod>(), BIT_MESH_LOD),
        (TypeId::of::<PixelSnap>(), BIT_PIXEL_SNAP),
        (TypeId::of::<DitherFade>(), BIT_DITHER_FADE),
        (TypeId::of::<Tilemap>(), BIT_TILEMAP),
        (TypeId::of::<Camera2d>(), BIT_CAMERA2D),
        (TypeId::of::<vat_crowd::VatCrowd>(), BIT_VAT_CROWD),
    ];
    let mut present_specs = Vec::with_capacity(specs.len());
    for (ty, bit) in specs {
        if let Some(comp_id) = components.get_id(ty) {
            present_specs.push((comp_id, bit));
        }
    }
    let arch_len = ecs.archetypes().len();
    let mut masks = vec![0u64; arch_len];
    if !present_specs.is_empty() {
        for archetype in ecs.archetypes().iter() {
            if archetype.is_empty() {
                continue;
            }
            let mut mask = 0u64;
            for &(comp_id, bit) in &present_specs {
                if archetype.contains(comp_id) {
                    mask |= bit;
                }
            }
            masks[archetype.id().index()] = mask;
        }
    }
    Arc::from(masks)
}

impl EngineWorld {
    pub fn world_matrix(&self, id: &str) -> Result<Mat4, String> {
        self.cached_world_matrix(id)
    }
    /// Decomposed world transform for inspection. Use world_matrix for exact geometry.
    /// These values also appear in serialized presentation, so the workspace
    /// pins glam's scalar/libm path across native and Wasm. Do not normalize or
    /// round the result to hide differences between arithmetic implementations.
    pub fn world_transform(&self, id: &str) -> Result<Transform, String> {
        Self::decompose_world_matrix(id, self.world_matrix(id)?)
    }
    pub(crate) fn decompose_world_matrix(id: &str, matrix: Mat4) -> Result<Transform, String> {
        let (s, r, t) = matrix.to_scale_rotation_translation();
        if !s.is_finite() || !r.is_finite() || !t.is_finite() {
            return Err(format!("Entity {id} has a non-finite world transform"));
        }
        Ok(Transform {
            translation: t.to_array(),
            rotation: r.to_array(),
            scale: s.to_array(),
        })
    }
    /// The complete presentation: every row, then every modifier in name order. Engines
    /// publish the same bytes incrementally (`Engine::presentation_ref`, CONT-5).
    pub fn presentation(&self) -> Result<Vec<RenderEntity>, String> {
        let mut entities = self.base_presentation_rows()?;
        let _ = self.run_presentation_modifiers(&mut entities, |_, _| true)?;
        Ok(entities)
    }
    /// Cached archetype bitmask table for fast presentation component extraction.
    pub(crate) fn presentation_arch_masks(&self) -> Arc<[u64]> {
        let ecs_id = self.ecs.id();
        let arch_count = self.ecs.archetypes().len();
        let comp_count = self.ecs.components().len();
        if let Ok(mut cache) = self.presentation_arch_cache.try_lock() {
            if cache.ecs_id == Some(ecs_id)
                && cache.archetype_count == arch_count
                && cache.component_count == comp_count
            {
                return Arc::clone(&cache.masks);
            }
            let masks = build_presentation_arch_masks(&self.ecs);
            cache.ecs_id = Some(ecs_id);
            cache.archetype_count = arch_count;
            cache.component_count = comp_count;
            cache.masks = Arc::clone(&masks);
            return masks;
        }
        build_presentation_arch_masks(&self.ecs)
    }

    /// Every row before any modifier, in id order.
    pub(crate) fn base_presentation_rows(&self) -> Result<Vec<RenderEntity>, String> {
        const PARALLEL_PRESENTATION_THRESHOLD: usize = 512;
        const PARALLEL_PRESENTATION_MIN_CHUNK: usize = 64;

        let masks = self.presentation_arch_masks();
        if self.entities.len() >= PARALLEL_PRESENTATION_THRESHOLD && parallel::worker_count() > 1 {
            let handles = self.entities.ordered_handles();
            let chunks: Vec<Result<Vec<RenderEntity>, String>> =
                parallel::map_chunks(handles.len(), PARALLEL_PRESENTATION_MIN_CHUNK, |range| {
                    let mut rows = Vec::with_capacity(range.len());
                    for &handle in &handles[range] {
                        let id = self.entities.id_by_handle_live(handle);
                        let meta = self.entities.meta_by_handle_live(handle);
                        rows.push(self.presentation_row_with_masks(id, meta, &masks)?);
                    }
                    Ok(rows)
                });
            let mut out = Vec::with_capacity(handles.len());
            for chunk in chunks {
                out.extend(chunk?);
            }
            return Ok(out);
        }
        self.entities
            .iter()
            .map(|(id, meta)| self.presentation_row_with_masks(id, meta, &masks))
            .collect()
    }
    /// Root-entity fast path for presentation transform calculation: skips
    /// `Mutex<Hierarchy>`, chain allocation, and `cache.matrices` churn completely,
    /// and skips `to_scale_rotation_translation()` when rotation and scale are identity.
    pub(crate) fn root_presentation_transform(
        &self,
        id: &str,
        entity: Entity,
    ) -> Result<(Transform, [[f32; 4]; 4]), String> {
        let Some(t) = self.ecs.get::<Transform>(entity) else {
            return Ok((Transform::default(), Mat4::IDENTITY.to_cols_array_2d()));
        };
        if t.rotation == [0.0, 0.0, 0.0, 1.0] && t.scale == [1.0, 1.0, 1.0] {
            let [tx, ty, tz] = t.translation;
            if !tx.is_finite() || !ty.is_finite() || !tz.is_finite() {
                return Err(format!("Entity {id} has a non-finite world matrix"));
            }
            // Canonicalize -0.0 to +0.0 to match `Mat4::IDENTITY * Mat4::from_scale_rotation_translation(...)`
            // bit-for-bit on every lane.
            let translation = [
                if tx == 0.0 { 0.0 } else { tx },
                if ty == 0.0 { 0.0 } else { ty },
                if tz == 0.0 { 0.0 } else { tz },
            ];
            let world_matrix = [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [translation[0], translation[1], translation[2], 1.0],
            ];
            return Ok((
                Transform {
                    translation,
                    rotation: [0.0, 0.0, 0.0, 1.0],
                    scale: [1.0, 1.0, 1.0],
                },
                world_matrix,
            ));
        }
        let matrix = Mat4::IDENTITY
            * Mat4::from_scale_rotation_translation(
                Vec3::from_array(t.scale),
                Quat::from_array(t.rotation),
                Vec3::from_array(t.translation),
            );
        if !matrix.is_finite() {
            return Err(format!("Entity {id} has a non-finite world matrix"));
        }
        let transform = Self::decompose_world_matrix(id, matrix)?;
        Ok((transform, matrix.to_cols_array_2d()))
    }
    /// Root-entity fast path that avoids touching cached `RenderEntity` rows on the hot path,
    /// resolving the entity ID string lazily from `RuntimeEntityId` only on error.
    pub(crate) fn root_presentation_transform_entity(
        &self,
        entity: Entity,
    ) -> Result<(Transform, [[f32; 4]; 4]), String> {
        let Some(t) = self.ecs.get::<Transform>(entity) else {
            return Ok((Transform::default(), Mat4::IDENTITY.to_cols_array_2d()));
        };
        if t.rotation == [0.0, 0.0, 0.0, 1.0] && t.scale == [1.0, 1.0, 1.0] {
            let [tx, ty, tz] = t.translation;
            if !tx.is_finite() || !ty.is_finite() || !tz.is_finite() {
                let id = self
                    .ecs
                    .get::<typed_queries::RuntimeEntityId>(entity)
                    .map(|r| r.id.as_ref())
                    .unwrap_or("<unknown>");
                return Err(format!("Entity {id} has a non-finite world matrix"));
            }
            let translation = [
                if tx == 0.0 { 0.0 } else { tx },
                if ty == 0.0 { 0.0 } else { ty },
                if tz == 0.0 { 0.0 } else { tz },
            ];
            let world_matrix = [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [translation[0], translation[1], translation[2], 1.0],
            ];
            return Ok((
                Transform {
                    translation,
                    rotation: [0.0, 0.0, 0.0, 1.0],
                    scale: [1.0, 1.0, 1.0],
                },
                world_matrix,
            ));
        }
        let matrix = Mat4::IDENTITY
            * Mat4::from_scale_rotation_translation(
                Vec3::from_array(t.scale),
                Quat::from_array(t.rotation),
                Vec3::from_array(t.translation),
            );
        if !matrix.is_finite() {
            let id = self
                .ecs
                .get::<typed_queries::RuntimeEntityId>(entity)
                .map(|r| r.id.as_ref())
                .unwrap_or("<unknown>");
            return Err(format!("Entity {id} has a non-finite world matrix"));
        }
        let (s, r, tr) = matrix.to_scale_rotation_translation();
        if !s.is_finite() || !r.is_finite() || !tr.is_finite() {
            let id = self
                .ecs
                .get::<typed_queries::RuntimeEntityId>(entity)
                .map(|r| r.id.as_ref())
                .unwrap_or("<unknown>");
            return Err(format!("Entity {id} has a non-finite world transform"));
        }
        Ok((
            Transform {
                translation: tr.to_array(),
                rotation: r.to_array(),
                scale: s.to_array(),
            },
            matrix.to_cols_array_2d(),
        ))
    }
    /// Compute only the world matrix and decomposed transform for `id`, matching
    /// `presentation_row`'s exact transform calculation without reading or cloning
    /// any non-transform component.
    pub(crate) fn presentation_transform(
        &self,
        id: &str,
        meta: &EntityMeta,
    ) -> Result<(Transform, [[f32; 4]; 4]), String> {
        self.presentation_transform_for(id, meta.entity, meta.parent.is_some())
    }
    pub(crate) fn presentation_transform_for(
        &self,
        id: &str,
        entity: Entity,
        has_parent: bool,
    ) -> Result<(Transform, [[f32; 4]; 4]), String> {
        if !has_parent {
            return self.root_presentation_transform(id, entity);
        }
        let matrix = self.cached_world_matrix_for(id, entity)?;
        let transform = Self::decompose_world_matrix(id, matrix)?;
        Ok((transform, matrix.to_cols_array_2d()))
    }
    #[cfg(test)]
    pub(crate) fn scene_codecs_scratch_metrics(&self) -> [(usize, usize); 2] {
        self.scene_codecs_scratch.lock().unwrap().metrics()
    }
    /// Update an existing `RenderEntity` slot in-place, reusing `String` and `Box<T>`
    /// allocations across steady-state refreshes while producing bit-identical output
    /// to [`Self::presentation_row`].
    #[cfg(test)]
    pub(crate) fn update_presentation_row_in_place(
        &self,
        id: &str,
        meta: &EntityMeta,
        dst: &mut RenderEntity,
    ) -> Result<(), String> {
        let masks = self.presentation_arch_masks();
        self.update_presentation_row_in_place_with_masks(id, meta, dst, &masks)
    }

    pub(crate) fn update_presentation_row_in_place_with_masks(
        &self,
        id: &str,
        meta: &EntityMeta,
        dst: &mut RenderEntity,
        masks: &[u64],
    ) -> Result<(), String> {
        let entity = self.ecs.entity(meta.entity);
        let mask = masks
            .get(entity.archetype().id().index())
            .copied()
            .unwrap_or(u64::MAX);
        let (transform, world_matrix) = self.presentation_transform(id, meta)?;
        if (mask & BIT_SKIN) != 0 {
            skin::presentation_into(self, id, &mut dst.skin)?;
        } else if dst.skin.is_some() {
            dst.skin = None;
        }
        if (mask & BIT_SPRITE_SKIN2D) != 0 {
            sprite_skin2d::presentation_into(self, id, &mut dst.sprite_skin)?;
        } else if dst.sprite_skin.is_some() {
            dst.sprite_skin = None;
        }
        let shape = if (mask & BIT_SHAPE) != 0 {
            entity.get::<Shape>()
        } else {
            None
        };
        let material = if (mask & BIT_MATERIAL) != 0 {
            entity.get::<Material>()
        } else {
            None
        };
        let mesh = if (mask & BIT_MESH) != 0 {
            entity.get::<Mesh>()
        } else {
            None
        };

        dst.id.clear();
        dst.id.push_str(id);
        dst.label.clone_from(&meta.label);
        dst.kind.clear();
        dst.kind.push_str(shape.map_or("none", |s| s.kind.as_str()));
        dst.translation = transform.translation;
        dst.rotation = transform.rotation;
        dst.scale = transform.scale;
        dst.color = material
            .map(|m| m.color)
            .or_else(|| shape.map(|s| s.color))
            .unwrap_or([1.0; 3]);
        if (mask & BIT_PRESENTATION) != 0
            && let Some(p) = entity.get::<Presentation>()
        {
            dst.role.clone_from(&p.role);
            dst.active = p.active;
        } else {
            dst.role.clear();
            dst.role.push_str("object");
            dst.active = true;
        }
        update_opt_string(&mut dst.mesh_id, mesh.map(|m| &m.asset));
        dst.mesh_node = mesh.and_then(|m| m.node_index);
        dst.roughness = material.map_or(0.65, |m| m.roughness);
        dst.metallic = material.map_or(0., |m| m.metallic);
        dst.material_override = material.is_some();
        update_opt_string(
            &mut dst.color_texture,
            material.and_then(|m| m.color_texture.as_ref()),
        );
        if let Some(mat) = material {
            mat.write_features_into(&mut dst.material_features);
        } else if dst.material_features.is_some() {
            dst.material_features = None;
        }
        dst.world_matrix = Some(world_matrix);
        if (mask & BIT_SPRITE) != 0 {
            update_opt_sprite(&mut dst.sprite, entity.get::<Sprite>());
        } else if dst.sprite.is_some() {
            dst.sprite = None;
        }
        if (mask & EXOTIC_PRESENTATION_BITS) == 0 {
            clear_exotic_fields(dst);
        } else {
            update_opt_box(
                &mut dst.procedural_mesh,
                if (mask & BIT_PROCEDURAL_MESH) != 0 {
                    entity.get::<ProceduralMesh>()
                } else {
                    None
                },
            );
            update_opt_box(
                &mut dst.instance_set,
                if (mask & BIT_INSTANCE_SET) != 0 {
                    entity.get::<instances::InstanceSet>().map(|v| &v.0)
                } else {
                    None
                },
            );
            update_opt_box(
                &mut dst.instance_burst,
                if (mask & BIT_INSTANCE_BURST) != 0 {
                    entity.get::<instances::InstanceBurst>().map(|v| &v.0)
                } else {
                    None
                },
            );
            update_opt_vat_crowd(
                &mut dst.vat_crowd,
                if (mask & BIT_VAT_CROWD) != 0 {
                    entity.get::<vat_crowd::VatCrowd>().map(|v| &v.0)
                } else {
                    None
                },
            );
            update_opt_box(
                &mut dst.gpu_particle_emitter,
                if (mask & BIT_GPU_PARTICLE_EMITTER) != 0 {
                    entity.get::<GpuParticleEmitter>().map(|v| &v.0)
                } else {
                    None
                },
            );
            update_opt_box(
                &mut dst.gpu_particle_state,
                if (mask & BIT_GPU_PARTICLE_STATE) != 0 {
                    entity.get::<GpuParticleState>().map(|v| &v.0)
                } else {
                    None
                },
            );
            update_opt_box(
                &mut dst.terrain,
                if (mask & BIT_TERRAIN) != 0 {
                    entity.get::<Terrain>().map(|t| &t.0)
                } else {
                    None
                },
            );
            update_opt_box(
                &mut dst.decal,
                if (mask & BIT_DECAL) != 0 {
                    entity.get::<Decal>().map(|t| &t.0)
                } else {
                    None
                },
            );
            update_opt_box(
                &mut dst.environment_lighting,
                if (mask & BIT_ENV_LIGHTING) != 0 {
                    entity.get::<EnvironmentLighting>().map(|t| &t.0)
                } else {
                    None
                },
            );
            update_opt_box(
                &mut dst.reflection_probe,
                if (mask & BIT_REFLECTION_PROBE) != 0 {
                    entity.get::<ReflectionProbe>().map(|t| &t.0)
                } else {
                    None
                },
            );
            update_opt_box(
                &mut dst.lightmap,
                if (mask & BIT_LIGHTMAP) != 0 {
                    entity.get::<Lightmap>().map(|t| &t.0)
                } else {
                    None
                },
            );
            update_opt_box(
                &mut dst.debug_draw,
                if (mask & BIT_DEBUG_DRAW) != 0 {
                    entity.get::<DebugDraw>().map(|t| &t.0)
                } else {
                    None
                },
            );
            update_opt_box(
                &mut dst.morph_weights,
                if (mask & BIT_MORPH_WEIGHTS) != 0 {
                    entity.get::<MorphWeights>()
                } else {
                    None
                },
            );
            update_opt_box(
                &mut dst.surface,
                if (mask & BIT_SURFACE) != 0 {
                    entity.get::<Surface>().map(|s| &s.0)
                } else {
                    None
                },
            );
            update_opt_box(
                &mut dst.view_texture,
                if (mask & BIT_VIEW_TEXTURE) != 0 {
                    entity.get::<ViewTexture>().map(|v| &v.0)
                } else {
                    None
                },
            );
            update_opt_box(
                &mut dst.render_pipeline,
                if (mask & BIT_RENDER_PIPELINE) != 0 {
                    entity.get::<RenderPipeline>().map(|p| &p.0)
                } else {
                    None
                },
            );
            update_opt_box(
                &mut dst.light,
                if (mask & BIT_LIGHT) != 0 {
                    entity.get::<Light>().map(|l| &l.0)
                } else {
                    None
                },
            );
            update_opt_box(
                &mut dst.light2d,
                if (mask & BIT_LIGHT2D) != 0 {
                    entity.get::<Light2d>().map(|v| &v.0)
                } else {
                    None
                },
            );
            update_opt_box(
                &mut dst.light2d_environment,
                if (mask & BIT_LIGHT2D_ENV) != 0 {
                    entity.get::<Light2dEnvironment>().map(|v| &v.0)
                } else {
                    None
                },
            );
            update_opt_box(
                &mut dst.light2d_receiver,
                if (mask & BIT_LIGHT2D_RECEIVER) != 0 {
                    entity.get::<Light2dReceiver>().map(|v| &v.0)
                } else {
                    None
                },
            );
            update_opt_clone_from(
                &mut dst.light2d_occluder,
                if (mask & BIT_LIGHT2D_OCCLUDER) != 0 {
                    entity.get::<Light2dOccluder>().map(|v| &v.0)
                } else {
                    None
                },
            );
            update_opt_clone_from(
                &mut dst.lod,
                if (mask & BIT_LOD) != 0 {
                    entity.get::<Lod>().map(|lod| &lod.0)
                } else {
                    None
                },
            );
            update_opt_box(
                &mut dst.mesh_lod,
                if (mask & BIT_MESH_LOD) != 0 {
                    entity.get::<MeshLod>().map(|lod| &lod.0)
                } else {
                    None
                },
            );
            update_opt_box(
                &mut dst.pixel_snap,
                if (mask & BIT_PIXEL_SNAP) != 0 {
                    entity.get::<PixelSnap>().map(|v| &v.0)
                } else {
                    None
                },
            );
            dst.dither_fade = if (mask & BIT_DITHER_FADE) != 0 {
                entity.get::<DitherFade>().map(|v| v.0)
            } else {
                None
            };
            if (mask & BIT_TILEMAP) != 0 {
                update_opt_tilemap(&mut dst.tilemap, entity.get::<Tilemap>());
            } else if dst.tilemap.is_some() {
                dst.tilemap = None;
            }
            update_opt_box(
                &mut dst.camera2d,
                if (mask & BIT_CAMERA2D) != 0 {
                    entity.get::<Camera2d>()
                } else {
                    None
                },
            );
        }
        Ok(())
    }
    /// One entity's row before any modifier: a pure function of its own components, its
    /// world matrix and its skin joints' or sprite bones' world matrices. The full build and
    /// the dirty-row step both call this, so their bytes cannot drift.
    pub(crate) fn presentation_row(
        &self,
        id: &str,
        meta: &EntityMeta,
    ) -> Result<RenderEntity, String> {
        let masks = self.presentation_arch_masks();
        self.presentation_row_with_masks(id, meta, &masks)
    }

    pub(crate) fn presentation_row_with_masks(
        &self,
        id: &str,
        meta: &EntityMeta,
        masks: &[u64],
    ) -> Result<RenderEntity, String> {
        // Resolve this immutable entity once. Reuse the exact composed
        // matrix for decomposition and geometry; never round or regroup
        // hierarchy multiplication to manufacture matching snapshots.
        let entity = self.ecs.entity(meta.entity);
        let mask = masks
            .get(entity.archetype().id().index())
            .copied()
            .unwrap_or(u64::MAX);
        let (transform, world_matrix) = self.presentation_transform(id, meta)?;
        let shape = if (mask & BIT_SHAPE) != 0 {
            entity.get::<Shape>()
        } else {
            None
        };
        let material = if (mask & BIT_MATERIAL) != 0 {
            entity.get::<Material>()
        } else {
            None
        };
        let mesh = if (mask & BIT_MESH) != 0 {
            entity.get::<Mesh>()
        } else {
            None
        };
        let (role, active) = if (mask & BIT_PRESENTATION) != 0
            && let Some(p) = entity.get::<Presentation>()
        {
            (p.role.clone(), p.active)
        } else {
            ("object".into(), true)
        };
        let sprite = if (mask & BIT_SPRITE) != 0 {
            entity.get::<Sprite>().map(|v| Box::new(v.clone()))
        } else {
            None
        };
        let has_exotic = (mask & EXOTIC_PRESENTATION_BITS) != 0;
        Ok(RenderEntity {
            id: id.to_owned(),
            label: meta.label.clone(),
            kind: shape
                .map(|s| s.kind.clone())
                .unwrap_or_else(|| "none".into()),
            translation: transform.translation,
            rotation: transform.rotation,
            scale: transform.scale,
            color: material
                .map(|m| m.color)
                .or_else(|| shape.map(|s| s.color))
                .unwrap_or([1.0; 3]),
            role,
            active,
            mesh_id: mesh.map(|m| m.asset.clone()),
            mesh_node: mesh.and_then(|m| m.node_index),
            roughness: material.map_or(0.65, |m| m.roughness),
            metallic: material.map_or(0., |m| m.metallic),
            material_override: material.is_some(),
            color_texture: material.and_then(|m| m.color_texture.clone()),
            material_features: material.and_then(Material::features).map(Box::new),
            world_matrix: Some(world_matrix),
            sprite,
            procedural_mesh: if has_exotic && (mask & BIT_PROCEDURAL_MESH) != 0 {
                entity.get::<ProceduralMesh>().map(|v| Box::new(v.clone()))
            } else {
                None
            },
            instance_set: if has_exotic && (mask & BIT_INSTANCE_SET) != 0 {
                entity
                    .get::<instances::InstanceSet>()
                    .map(|v| Box::new(v.0.clone()))
            } else {
                None
            },
            instance_burst: if has_exotic && (mask & BIT_INSTANCE_BURST) != 0 {
                entity
                    .get::<instances::InstanceBurst>()
                    .map(|v| Box::new(v.0.clone()))
            } else {
                None
            },
            vat_crowd: if has_exotic && (mask & BIT_VAT_CROWD) != 0 {
                entity
                    .get::<vat_crowd::VatCrowd>()
                    .map(|v| Box::new(v.0.clone()))
            } else {
                None
            },
            gpu_particle_emitter: if has_exotic && (mask & BIT_GPU_PARTICLE_EMITTER) != 0 {
                entity
                    .get::<GpuParticleEmitter>()
                    .map(|v| Box::new(v.0.clone()))
            } else {
                None
            },
            gpu_particle_state: if has_exotic && (mask & BIT_GPU_PARTICLE_STATE) != 0 {
                entity
                    .get::<GpuParticleState>()
                    .map(|v| Box::new(v.0.clone()))
            } else {
                None
            },
            terrain: if has_exotic && (mask & BIT_TERRAIN) != 0 {
                entity.get::<Terrain>().map(|t| Box::new(t.0.clone()))
            } else {
                None
            },
            decal: if has_exotic && (mask & BIT_DECAL) != 0 {
                entity.get::<Decal>().map(|t| Box::new(t.0.clone()))
            } else {
                None
            },
            environment_lighting: if has_exotic && (mask & BIT_ENV_LIGHTING) != 0 {
                entity
                    .get::<EnvironmentLighting>()
                    .map(|t| Box::new(t.0.clone()))
            } else {
                None
            },
            reflection_probe: if has_exotic && (mask & BIT_REFLECTION_PROBE) != 0 {
                entity
                    .get::<ReflectionProbe>()
                    .map(|t| Box::new(t.0.clone()))
            } else {
                None
            },
            lightmap: if has_exotic && (mask & BIT_LIGHTMAP) != 0 {
                entity.get::<Lightmap>().map(|t| Box::new(t.0.clone()))
            } else {
                None
            },
            debug_draw: if has_exotic && (mask & BIT_DEBUG_DRAW) != 0 {
                entity.get::<DebugDraw>().map(|t| Box::new(t.0.clone()))
            } else {
                None
            },
            skin: if has_exotic && (mask & BIT_SKIN) != 0 {
                skin::presentation(self, id)?.map(Box::new)
            } else {
                None
            },
            sprite_skin: if has_exotic && (mask & BIT_SPRITE_SKIN2D) != 0 {
                sprite_skin2d::presentation(self, id)?.map(Box::new)
            } else {
                None
            },
            morph_weights: if has_exotic && (mask & BIT_MORPH_WEIGHTS) != 0 {
                entity.get::<MorphWeights>().map(|v| Box::new(v.clone()))
            } else {
                None
            },
            surface: if has_exotic && (mask & BIT_SURFACE) != 0 {
                entity
                    .get::<Surface>()
                    .map(|surface| Box::new(surface.0.clone()))
            } else {
                None
            },
            view_texture: if has_exotic && (mask & BIT_VIEW_TEXTURE) != 0 {
                entity
                    .get::<ViewTexture>()
                    .map(|binding| Box::new(binding.0.clone()))
            } else {
                None
            },
            render_pipeline: if has_exotic && (mask & BIT_RENDER_PIPELINE) != 0 {
                entity
                    .get::<RenderPipeline>()
                    .map(|pipeline| Box::new(pipeline.0.clone()))
            } else {
                None
            },
            light: if has_exotic && (mask & BIT_LIGHT) != 0 {
                entity.get::<Light>().map(|light| Box::new(light.0.clone()))
            } else {
                None
            },
            light2d: if has_exotic && (mask & BIT_LIGHT2D) != 0 {
                entity.get::<Light2d>().map(|v| Box::new(v.0.clone()))
            } else {
                None
            },
            light2d_environment: if has_exotic && (mask & BIT_LIGHT2D_ENV) != 0 {
                entity
                    .get::<Light2dEnvironment>()
                    .map(|v| Box::new(v.0.clone()))
            } else {
                None
            },
            light2d_receiver: if has_exotic && (mask & BIT_LIGHT2D_RECEIVER) != 0 {
                entity
                    .get::<Light2dReceiver>()
                    .map(|v| Box::new(v.0.clone()))
            } else {
                None
            },
            light2d_occluder: if has_exotic && (mask & BIT_LIGHT2D_OCCLUDER) != 0 {
                entity.get::<Light2dOccluder>().map(|v| v.0.clone())
            } else {
                None
            },
            lod: if has_exotic && (mask & BIT_LOD) != 0 {
                entity.get::<Lod>().map(|lod| lod.0.clone())
            } else {
                None
            },
            mesh_lod: if has_exotic && (mask & BIT_MESH_LOD) != 0 {
                entity.get::<MeshLod>().map(|lod| Box::new(lod.0.clone()))
            } else {
                None
            },
            pixel_snap: if has_exotic && (mask & BIT_PIXEL_SNAP) != 0 {
                entity.get::<PixelSnap>().map(|v| Box::new(v.0.clone()))
            } else {
                None
            },
            dither_fade: if has_exotic && (mask & BIT_DITHER_FADE) != 0 {
                entity.get::<DitherFade>().map(|v| v.0)
            } else {
                None
            },
            tilemap: if has_exotic && (mask & BIT_TILEMAP) != 0 {
                entity.get::<Tilemap>().map(|v| Box::new(v.clone()))
            } else {
                None
            },
            camera2d: if has_exotic && (mask & BIT_CAMERA2D) != 0 {
                entity.get::<Camera2d>().map(|v| Box::new(v.clone()))
            } else {
                None
            },
        })
    }
}

#[inline]
fn clear_exotic_fields(dst: &mut RenderEntity) {
    if dst.procedural_mesh.is_some() {
        dst.procedural_mesh = None;
    }
    if dst.instance_set.is_some() {
        dst.instance_set = None;
    }
    if dst.instance_burst.is_some() {
        dst.instance_burst = None;
    }
    if dst.vat_crowd.is_some() {
        dst.vat_crowd = None;
    }
    if dst.gpu_particle_emitter.is_some() {
        dst.gpu_particle_emitter = None;
    }
    if dst.gpu_particle_state.is_some() {
        dst.gpu_particle_state = None;
    }
    if dst.terrain.is_some() {
        dst.terrain = None;
    }
    if dst.decal.is_some() {
        dst.decal = None;
    }
    if dst.environment_lighting.is_some() {
        dst.environment_lighting = None;
    }
    if dst.reflection_probe.is_some() {
        dst.reflection_probe = None;
    }
    if dst.lightmap.is_some() {
        dst.lightmap = None;
    }
    if dst.debug_draw.is_some() {
        dst.debug_draw = None;
    }
    if dst.morph_weights.is_some() {
        dst.morph_weights = None;
    }
    if dst.surface.is_some() {
        dst.surface = None;
    }
    if dst.view_texture.is_some() {
        dst.view_texture = None;
    }
    if dst.render_pipeline.is_some() {
        dst.render_pipeline = None;
    }
    if dst.light.is_some() {
        dst.light = None;
    }
    if dst.light2d.is_some() {
        dst.light2d = None;
    }
    if dst.light2d_environment.is_some() {
        dst.light2d_environment = None;
    }
    if dst.light2d_receiver.is_some() {
        dst.light2d_receiver = None;
    }
    if dst.light2d_occluder.is_some() {
        dst.light2d_occluder = None;
    }
    if dst.lod.is_some() {
        dst.lod = None;
    }
    if dst.mesh_lod.is_some() {
        dst.mesh_lod = None;
    }
    if dst.pixel_snap.is_some() {
        dst.pixel_snap = None;
    }
    if dst.dither_fade.is_some() {
        dst.dither_fade = None;
    }
    if dst.tilemap.is_some() {
        dst.tilemap = None;
    }
    if dst.camera2d.is_some() {
        dst.camera2d = None;
    }
}

#[inline]
fn update_opt_vat_crowd(
    slot: &mut Option<Box<engine_model::vat_crowd::VatCrowd>>,
    src: Option<&engine_model::vat_crowd::VatCrowd>,
) {
    match (slot.as_deref_mut(), src) {
        (Some(existing), Some(val)) => {
            existing.atlas_asset.clone_from(&val.atlas_asset);
            existing.instances.clone_from(&val.instances);
            existing.cast_shadows = val.cast_shadows;
        }
        (None, Some(val)) => *slot = Some(Box::new(val.clone())),
        (Some(_), None) => *slot = None,
        (None, None) => {}
    }
}

#[inline]
fn update_opt_box<T: Clone>(slot: &mut Option<Box<T>>, src: Option<&T>) {
    match (slot.as_mut(), src) {
        (Some(existing), Some(val)) => existing.as_mut().clone_from(val),
        (None, Some(val)) => *slot = Some(Box::new(val.clone())),
        (Some(_), None) => *slot = None,
        (None, None) => {}
    }
}

#[inline]
fn update_opt_clone_from<T: Clone>(slot: &mut Option<T>, src: Option<&T>) {
    match (slot.as_mut(), src) {
        (Some(existing), Some(val)) => existing.clone_from(val),
        (None, Some(val)) => *slot = Some(val.clone()),
        (Some(_), None) => *slot = None,
        (None, None) => {}
    }
}

#[inline]
fn update_opt_string(slot: &mut Option<String>, src: Option<&String>) {
    match (slot.as_mut(), src) {
        (Some(existing), Some(val)) => existing.clone_from(val),
        (None, Some(val)) => *slot = Some(val.clone()),
        (Some(_), None) => *slot = None,
        (None, None) => {}
    }
}

#[inline]
fn update_opt_sprite(slot: &mut Option<Box<Sprite>>, src: Option<&Sprite>) {
    match (slot.as_deref_mut(), src) {
        (Some(existing), Some(val)) => {
            existing.texture.clone_from(&val.texture);
            existing.size = val.size;
            existing.anchor = val.anchor;
            existing.uv_rect = val.uv_rect;
            existing.flip_x = val.flip_x;
            existing.flip_y = val.flip_y;
            existing.tint = val.tint;
            existing.layer = val.layer;
            existing.filter.clone_from(&val.filter);
            existing.orientation = val.orientation;
            existing.pixel_scale = val.pixel_scale;
            existing.depth = val.depth;
            existing.alpha = val.alpha;
            existing.outline_ids = val.outline_ids;
            existing.blend = val.blend;
        }
        (None, Some(val)) => *slot = Some(Box::new(val.clone())),
        (Some(_), None) => *slot = None,
        (None, None) => {}
    }
}

#[inline]
fn update_opt_tilemap(slot: &mut Option<Box<Tilemap>>, src: Option<&Tilemap>) {
    match (slot.as_deref_mut(), src) {
        (Some(existing), Some(val)) => {
            existing.texture.clone_from(&val.texture);
            existing.tile_size = val.tile_size;
            existing.atlas_columns = val.atlas_columns;
            existing.atlas_rows = val.atlas_rows;
            existing.columns = val.columns;
            existing.tiles.clone_from(&val.tiles);
            existing.tint = val.tint;
            existing.layer = val.layer;
            existing.filter.clone_from(&val.filter);
        }
        (None, Some(val)) => *slot = Some(Box::new(val.clone())),
        (Some(_), None) => *slot = None,
        (None, None) => {}
    }
}

#[inline]
fn update_opt_render_skin(
    slot: &mut Option<Box<crate::RenderSkin>>,
    src: Option<&crate::RenderSkin>,
) {
    match (slot.as_deref_mut(), src) {
        (Some(existing), Some(val)) => {
            existing.skin_index = val.skin_index;
            existing
                .joint_world_matrices
                .clone_from(&val.joint_world_matrices);
        }
        (None, Some(val)) => *slot = Some(Box::new(val.clone())),
        (Some(_), None) => *slot = None,
        (None, None) => {}
    }
}

#[inline]
fn update_opt_render_sprite_skin(
    slot: &mut Option<Box<crate::RenderSpriteSkin2d>>,
    src: Option<&crate::RenderSpriteSkin2d>,
) {
    match (slot.as_deref_mut(), src) {
        (Some(existing), Some(val)) => {
            existing.source.bones.truncate(val.source.bones.len());
            for (dst_bone, src_bone) in existing.source.bones.iter_mut().zip(&val.source.bones) {
                dst_bone.entity.clone_from(&src_bone.entity);
                dst_bone.inverse_bind = src_bone.inverse_bind;
            }
            if existing.source.bones.len() < val.source.bones.len() {
                existing.source.bones.extend(
                    val.source.bones[existing.source.bones.len()..]
                        .iter()
                        .cloned(),
                );
            }
            existing.source.vertices.clone_from(&val.source.vertices);
            existing.source.triangles.clone_from(&val.source.triangles);
            existing.bone_world.clone_from(&val.bone_world);
        }
        (None, Some(val)) => *slot = Some(Box::new(val.clone())),
        (Some(_), None) => *slot = None,
        (None, None) => {}
    }
}

#[inline]
fn update_opt_material_features(
    slot: &mut Option<Box<crate::RenderMaterialFeatures>>,
    src: Option<&crate::RenderMaterialFeatures>,
) {
    match (slot.as_deref_mut(), src) {
        (Some(existing), Some(val)) => {
            existing.shading = val.shading;
            existing.toon.clone_from(&val.toon);
            existing.outline.clone_from(&val.outline);
            existing.opacity = val.opacity;
            existing.alpha_mode = val.alpha_mode;
            existing.alpha_cutoff = val.alpha_cutoff;
            update_opt_string(&mut existing.normal_texture, val.normal_texture.as_ref());
            existing.normal_scale = val.normal_scale;
            update_opt_string(
                &mut existing.metallic_roughness_texture,
                val.metallic_roughness_texture.as_ref(),
            );
            existing.emissive = val.emissive;
            update_opt_string(
                &mut existing.emissive_texture,
                val.emissive_texture.as_ref(),
            );
            existing.double_sided = val.double_sided;
            update_opt_string(
                &mut existing.occlusion_texture,
                val.occlusion_texture.as_ref(),
            );
            existing.occlusion_strength = val.occlusion_strength;
            existing.clearcoat = val.clearcoat;
            existing.clearcoat_roughness = val.clearcoat_roughness;
            existing.sheen = val.sheen;
            existing.sheen_roughness = val.sheen_roughness;
            existing.rim = val.rim;
            existing.translucency = val.translucency;
            existing.transmission = val.transmission;
            existing.ior = val.ior;
            existing.uv_scroll = val.uv_scroll;
            existing.texture_transforms = val.texture_transforms;
        }
        (None, Some(val)) => *slot = Some(Box::new(val.clone())),
        (Some(_), None) => *slot = None,
        (None, None) => {}
    }
}

/// Deep-copy `src` into `dst` while reusing every heap allocation (`String`, `Box`, `Vec`)
/// already owned by `dst`. Destructures `RenderEntity` exhaustively so newly added fields
/// are never missed.
pub(crate) fn clone_render_entity_in_place(dst: &mut RenderEntity, src: &RenderEntity) {
    let RenderEntity {
        id,
        label,
        kind,
        translation,
        rotation,
        scale,
        color,
        role,
        active,
        mesh_id,
        procedural_mesh,
        instance_set,
        instance_burst,
        vat_crowd,
        gpu_particle_emitter,
        gpu_particle_state,
        terrain,
        environment_lighting,
        reflection_probe,
        lightmap,
        debug_draw,
        decal,
        mesh_node,
        skin,
        sprite_skin,
        morph_weights,
        roughness,
        metallic,
        material_override,
        color_texture,
        material_features,
        surface,
        render_pipeline,
        view_texture,
        light,
        light2d,
        light2d_environment,
        light2d_receiver,
        light2d_occluder,
        lod,
        mesh_lod,
        pixel_snap,
        dither_fade,
        world_matrix,
        sprite,
        tilemap,
        camera2d,
    } = src;

    dst.id.clone_from(id);
    dst.label.clone_from(label);
    dst.kind.clone_from(kind);
    dst.translation = *translation;
    dst.rotation = *rotation;
    dst.scale = *scale;
    dst.color = *color;
    dst.role.clone_from(role);
    dst.active = *active;
    update_opt_string(&mut dst.mesh_id, mesh_id.as_ref());
    update_opt_box(&mut dst.procedural_mesh, procedural_mesh.as_deref());
    update_opt_box(&mut dst.instance_set, instance_set.as_deref());
    update_opt_box(&mut dst.instance_burst, instance_burst.as_deref());
    update_opt_vat_crowd(&mut dst.vat_crowd, vat_crowd.as_deref());
    update_opt_box(
        &mut dst.gpu_particle_emitter,
        gpu_particle_emitter.as_deref(),
    );
    update_opt_box(&mut dst.gpu_particle_state, gpu_particle_state.as_deref());
    update_opt_box(&mut dst.terrain, terrain.as_deref());
    update_opt_box(
        &mut dst.environment_lighting,
        environment_lighting.as_deref(),
    );
    update_opt_box(&mut dst.reflection_probe, reflection_probe.as_deref());
    update_opt_box(&mut dst.lightmap, lightmap.as_deref());
    update_opt_box(&mut dst.debug_draw, debug_draw.as_deref());
    update_opt_box(&mut dst.decal, decal.as_deref());
    dst.mesh_node = *mesh_node;
    update_opt_render_skin(&mut dst.skin, skin.as_deref());
    update_opt_render_sprite_skin(&mut dst.sprite_skin, sprite_skin.as_deref());
    update_opt_box(&mut dst.morph_weights, morph_weights.as_deref());
    dst.roughness = *roughness;
    dst.metallic = *metallic;
    dst.material_override = *material_override;
    update_opt_string(&mut dst.color_texture, color_texture.as_ref());
    update_opt_material_features(&mut dst.material_features, material_features.as_deref());
    update_opt_box(&mut dst.surface, surface.as_deref());
    update_opt_box(&mut dst.render_pipeline, render_pipeline.as_deref());
    update_opt_box(&mut dst.view_texture, view_texture.as_deref());
    update_opt_box(&mut dst.light, light.as_deref());
    update_opt_box(&mut dst.light2d, light2d.as_deref());
    update_opt_box(&mut dst.light2d_environment, light2d_environment.as_deref());
    update_opt_box(&mut dst.light2d_receiver, light2d_receiver.as_deref());
    update_opt_clone_from(&mut dst.light2d_occluder, light2d_occluder.as_ref());
    update_opt_clone_from(&mut dst.lod, lod.as_ref());
    update_opt_box(&mut dst.mesh_lod, mesh_lod.as_deref());
    update_opt_box(&mut dst.pixel_snap, pixel_snap.as_deref());
    dst.dither_fade = *dither_fade;
    dst.world_matrix = *world_matrix;
    update_opt_sprite(&mut dst.sprite, sprite.as_deref());
    update_opt_tilemap(&mut dst.tilemap, tilemap.as_deref());
    update_opt_box(&mut dst.camera2d, camera2d.as_deref());
}
