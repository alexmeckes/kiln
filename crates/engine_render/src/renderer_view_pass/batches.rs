//! Per-view batching, sorting, GPU staging uploads, and render-pass recording.
use super::super::*;

#[derive(Clone, Copy)]
pub(super) enum CameraOpaquePass {
    Color,
    ColorDepthEqual,
    DepthPrepass,
    SoftDepth,
    Outline { normals: bool },
}

pub(super) struct OpaquePassContext<'a> {
    pub(super) batches: &'a [Batch],
    /// Pre-culled visible opaque batches as `(batch_index, is_fully_inside_frustum)` in draw order.
    pub(super) visible: &'a [(usize, bool)],
    pub(super) instances: &'a [Instance],
    pub(super) instance_world_bounds: &'a [(Vec3, Vec3)],
    pub(super) frustum: Option<&'a gpu_bounds::FrustumPlanes>,
    pub(super) mode: CameraOpaquePass,
    pub(super) sample_count: u32,
    pub(super) has_debug_lines: bool,
}

macro_rules! emit_indirect_draw {
    (pass, $enc:expr, $buf:expr, $offset:expr, $count:expr) => {{
        if $count > 1 {
            $enc.multi_draw_indexed_indirect($buf, $offset, $count);
        } else {
            $enc.draw_indexed_indirect($buf, $offset);
        }
    }};
    (bundle, $enc:expr, $buf:expr, $offset:expr, $count:expr) => {{
        let stride = std::mem::size_of::<gpu_cull::DrawIndexedIndirectArgs>() as u64;
        for i in 0..$count {
            $enc.draw_indexed_indirect($buf, $offset + u64::from(i) * stride);
        }
    }};
}

macro_rules! emit_meshlet_indirect_draw {
    (pass, $enc:expr, $renderer:expr, $culler:expr, $mslot:expr) => {{
        if $renderer.gpu_cull_caps.multi_draw_indirect_count
            && $renderer
                .device
                .features()
                .contains(wgpu::Features::MULTI_DRAW_INDIRECT_COUNT)
        {
            $enc.multi_draw_indexed_indirect_count(
                $culler.meshlet_indirect_args(),
                $mslot.indirect_offset,
                $culler.meshlet_draw_counts(),
                $mslot.count_offset,
                $mslot.max_draws,
            );
        } else if $renderer.gpu_cull_caps.multi_draw_indirect
            && $culler.mdi_enabled
            && $mslot.max_draws > 1
        {
            $enc.multi_draw_indexed_indirect(
                $culler.meshlet_indirect_args(),
                $mslot.indirect_offset,
                $mslot.max_draws,
            );
        } else {
            let stride = std::mem::size_of::<gpu_cull::DrawIndexedIndirectArgs>() as u64;
            for i in 0..$mslot.max_draws {
                $enc.draw_indexed_indirect(
                    $culler.meshlet_indirect_args(),
                    $mslot.indirect_offset + u64::from(i) * stride,
                );
            }
        }
    }};
    (bundle, $enc:expr, $_renderer:expr, $culler:expr, $mslot:expr) => {{
        let stride = std::mem::size_of::<gpu_cull::DrawIndexedIndirectArgs>() as u64;
        for i in 0..$mslot.max_draws {
            $enc.draw_indexed_indirect(
                $culler.meshlet_indirect_args(),
                $mslot.indirect_offset + u64::from(i) * stride,
            );
        }
    }};
}

#[allow(clippy::too_many_arguments)]
#[inline]
fn camera_indirect_pipeline_key(
    mode: CameraOpaquePass,
    accumulation_format: wgpu::TextureFormat,
    sample_count: u32,
    program: Option<interner::ProgramId>,
    programs_epoch: u64,
    permutation: program_shader::ShaderPermutation,
    use_tiled: bool,
    use_bindless: bool,
    use_culled: bool,
    use_specialized: bool,
) -> gpu_cull::IndirectPipelineKey {
    let pass = match mode {
        CameraOpaquePass::Color => gpu_cull::IndirectPassKind::Color,
        CameraOpaquePass::ColorDepthEqual => {
            if use_culled && program.is_none() {
                gpu_cull::IndirectPassKind::ColorDepthEqual
            } else {
                gpu_cull::IndirectPassKind::Color
            }
        }
        CameraOpaquePass::DepthPrepass => gpu_cull::IndirectPassKind::DepthPrepass,
        CameraOpaquePass::SoftDepth => gpu_cull::IndirectPassKind::SoftDepth,
        CameraOpaquePass::Outline { normals: false } => gpu_cull::IndirectPassKind::Outline,
        CameraOpaquePass::Outline { normals: true } => gpu_cull::IndirectPassKind::OutlineNormals,
    };
    let is_color = matches!(
        mode,
        CameraOpaquePass::Color | CameraOpaquePass::ColorDepthEqual
    );
    let effective_perm = if is_color && (use_bindless || (program.is_none() && use_specialized)) {
        permutation
    } else {
        program_shader::ShaderPermutation::Monolithic
    };
    let format = match mode {
        CameraOpaquePass::Color | CameraOpaquePass::ColorDepthEqual => accumulation_format,
        CameraOpaquePass::SoftDepth
        | CameraOpaquePass::Outline { .. }
        | CameraOpaquePass::DepthPrepass => wgpu::TextureFormat::Rgba8Unorm,
    };
    gpu_cull::IndirectPipelineKey {
        pass,
        format,
        sample_count,
        permutation: effective_perm,
        tiled: is_color && use_tiled,
        bindless: is_color && use_bindless,
        cull_back: use_culled,
        program: program.map(|id| (id, programs_epoch)),
    }
}

#[inline]
fn shadow_indirect_pipeline_key(
    depth_only: bool,
    program: Option<interner::ProgramId>,
    programs_epoch: u64,
) -> gpu_cull::IndirectPipelineKey {
    gpu_cull::IndirectPipelineKey {
        pass: if depth_only {
            gpu_cull::IndirectPassKind::ShadowDepthOnly
        } else {
            gpu_cull::IndirectPassKind::Shadow
        },
        format: wgpu::TextureFormat::Rgba8Unorm,
        sample_count: 1,
        permutation: program_shader::ShaderPermutation::Monolithic,
        tiled: false,
        bindless: false,
        cull_back: depth_only,
        program: if depth_only {
            None
        } else {
            program.map(|id| (id, programs_epoch))
        },
    }
}

pub(super) struct CameraGpuCullRequest<'a> {
    pub(super) batches: &'a [Batch],
    pub(super) visible_opaque: &'a [(usize, bool)],
    pub(super) instance_world_bounds: &'a [(Vec3, Vec3)],
    pub(super) dirty_aabb_slots: Option<&'a [u32]>,
    pub(super) frustum: Option<&'a gpu_bounds::FrustumPlanes>,
    pub(super) camera_eye: Vec3,
    pub(super) camera_forward: Vec3,
    pub(super) camera_is_perspective: bool,
    pub(super) has_outline_pass: bool,
    pub(super) target_size: [u32; 2],
    pub(super) hiz_depth_supported: bool,
}

pub(super) struct ShadowGpuCullRequest<'a> {
    pub(super) batches: &'a [Batch],
    pub(super) shadow_cull_frustums: &'a [gpu_cull::ShadowCullFrustum],
    pub(super) shadow_frustum_visible: &'a [(usize, bool)],
    pub(super) instance_world_bounds: &'a [(Vec3, Vec3)],
    pub(super) dirty_aabb_slots: Option<&'a [u32]>,
    pub(super) camera_eye: Vec3,
}

pub(super) struct ShadowFrustumBundleData<'a> {
    pub(super) frustum_idx: usize,
    pub(super) work: &'a ShadowFrustumWork,
    pub(super) visible_shadow: &'a [(usize, bool)],
    pub(super) batches: &'a [Batch],
    pub(super) instances: &'a [Instance],
    pub(super) instance_world_bounds: &'a [(Vec3, Vec3)],
}

pub(super) struct ShadowBundleScratch<'a> {
    pub(super) visible_instances: &'a mut Vec<u32>,
    pub(super) bundle_ops: &'a mut Vec<render_bundle::BundleDrawOp>,
    pub(super) bundle_op_batches: &'a mut Vec<usize>,
}

#[derive(Clone, Copy)]
pub(super) struct TransparentDrawTarget<'a> {
    pub(super) material: &'a MaterialKey,
    pub(super) material_slot: usize,
    pub(super) soft: &'a wgpu::BindGroup,
    pub(super) weighted: Option<oit::Phase>,
    pub(super) sample_count: u32,
}

struct IndirectDrawSpec {
    batch_index: usize,
    program: Option<interner::ProgramId>,
    permutation: program_shader::ShaderPermutation,
    cull_back: bool,
    bindless: bool,
    material_slot: usize,
    skin: Option<usize>,
    pre_skinned_vertex_offset: Option<u32>,
    geometry: Geometry,
    indirect_offset: u64,
}

#[inline]
fn push_indirect_op(
    ops: &mut Vec<render_bundle::BundleDrawOp>,
    op_batches: &mut Vec<usize>,
    spec: IndirectDrawSpec,
    geometry_source: impl Fn(Geometry) -> GeometryBufferSource,
    mdi_active: bool,
    coalesced_draws: &mut u32,
) {
    let IndirectDrawSpec {
        batch_index,
        program,
        permutation,
        cull_back,
        bindless,
        material_slot,
        skin,
        pre_skinned_vertex_offset,
        geometry,
        indirect_offset,
    } = spec;
    let stride = std::mem::size_of::<gpu_cull::DrawIndexedIndirectArgs>() as u64;
    if mdi_active
        && let Some(render_bundle::BundleDrawOp::Indirect {
            program: prev_program,
            permutation: prev_permutation,
            cull_back: prev_cull_back,
            bindless: prev_bindless,
            material_slot: prev_material_slot,
            skin: prev_skin,
            pre_skinned_vertex_offset: prev_pre_skinned_vertex_offset,
            geometry: prev_geometry,
            indirect_offset: prev_offset,
            draw_count,
        }) = ops.last_mut()
        && *prev_program == program
        && *prev_permutation == permutation
        && *prev_cull_back == cull_back
        && *prev_bindless == bindless
        && *prev_material_slot == material_slot
        && *prev_skin == skin
        && *prev_pre_skinned_vertex_offset == pre_skinned_vertex_offset
        && geometry_source(*prev_geometry) == geometry_source(geometry)
        && *prev_offset + u64::from(*draw_count) * stride == indirect_offset
    {
        *draw_count = draw_count.saturating_add(1);
        *coalesced_draws = coalesced_draws.saturating_add(1);
        return;
    }
    ops.push(render_bundle::BundleDrawOp::Indirect {
        program,
        permutation,
        cull_back,
        bindless,
        material_slot,
        skin,
        pre_skinned_vertex_offset,
        geometry,
        indirect_offset,
        draw_count: 1,
    });
    op_batches.push(batch_index);
}

macro_rules! record_opaque_ops_impl {
    ($kind:ident, $enc:expr, $renderer:expr, $programs:expr, $batches:expr, $mode:expr, $sample_count:expr, $ops:expr, $op_batches:expr) => {{
        let use_tiled = matches!(
            $mode,
            CameraOpaquePass::Color | CameraOpaquePass::ColorDepthEqual
        ) && $renderer.tiled_lighting_enabled();
        $enc.set_bind_group(0, $renderer.active_camera_group(), &[]);
        if !matches!($mode, CameraOpaquePass::DepthPrepass) {
            $enc.set_bind_group(
                1,
                if use_tiled {
                    $renderer.tiled_shadow_group()
                } else {
                    &$renderer.shadow_group
                },
                &[],
            );
        }
        let mut state = BatchPassState::default();
        let mut state_is_indirect: Option<bool> = None;
        let mut state_indirect_group3: Option<u8> = None;
        let mut state_indirect_vbuf: Option<u8> = None;
        for (&op, &batch_index) in $ops.iter().zip($op_batches.iter()) {
            let is_indirect = matches!(op, render_bundle::BundleDrawOp::Indirect { .. });
            let meshlet_slot = if is_indirect {
                $renderer
                    .gpu_cull
                    .as_ref()
                    .and_then(|c| c.meshlet_draw_slot(batch_index))
            } else {
                None
            };
            let (
                program,
                permutation,
                cull_back,
                bindless,
                material_slot,
                skin,
                pre_skinned_vertex_offset,
                morph,
                geometry,
                source,
            ) = match op {
                render_bundle::BundleDrawOp::Direct {
                    program,
                    permutation,
                    cull_back,
                    bindless,
                    material_slot,
                    skin,
                    pre_skinned_vertex_offset,
                    morph,
                    static_buf_id,
                    geometry,
                    ..
                } => (
                    program,
                    permutation,
                    cull_back,
                    bindless,
                    material_slot,
                    skin,
                    pre_skinned_vertex_offset,
                    morph,
                    geometry,
                    if static_buf_id == 0 {
                        InstanceBufferSource::Dynamic
                    } else {
                        InstanceBufferSource::Static(static_buf_id)
                    },
                ),
                render_bundle::BundleDrawOp::Indirect {
                    program,
                    permutation,
                    cull_back,
                    bindless,
                    material_slot,
                    skin,
                    pre_skinned_vertex_offset,
                    geometry,
                    ..
                } => (
                    program,
                    permutation,
                    cull_back,
                    bindless,
                    material_slot,
                    skin,
                    pre_skinned_vertex_offset,
                    None,
                    geometry,
                    InstanceBufferSource::GpuCulled,
                ),
            };
            let use_culled = matches!(
                $mode,
                CameraOpaquePass::Color | CameraOpaquePass::ColorDepthEqual
            ) && cull_back;
            let use_bindless = matches!(
                $mode,
                CameraOpaquePass::Color | CameraOpaquePass::ColorDepthEqual
            ) && bindless;
            let effective_perm = if matches!(
                $mode,
                CameraOpaquePass::Color | CameraOpaquePass::ColorDepthEqual
            ) {
                permutation
            } else {
                program_shader::ShaderPermutation::Monolithic
            };
            let mesh = $renderer.geometry(&geometry);
            let is_compact = pre_skinned_vertex_offset.is_none()
                && !matches!(geometry, Geometry::Morphed(..))
                && mesh.compact_vertices;
            if state_is_indirect != Some(is_indirect)
                || state.program != Some(program)
                || state.permutation != Some(effective_perm)
                || state.cull_back != Some(use_culled)
                || state.bindless != Some(use_bindless)
                || state.compact_vertex != Some(is_compact)
            {
                if state_is_indirect != Some(is_indirect) {
                    // Indirect pipelines use ObjectTable at @group(3) and 4-byte u32
                    // object_ids at slot 1, diverging from direct skin/morph + 96B Instance.
                    state.skin = None;
                    state.morph = None;
                    state_indirect_group3 = None;
                    state_indirect_vbuf = None;
                    state.instance_source = None;
                }
                if is_indirect {
                    let culler = $renderer
                        .gpu_cull
                        .as_ref()
                        .expect("indirect op requires active GPU culler");
                    let key = camera_indirect_pipeline_key(
                        $mode,
                        $renderer.active_accumulation.format(),
                        $sample_count,
                        program,
                        $programs.epoch,
                        effective_perm,
                        use_tiled,
                        use_bindless,
                        use_culled,
                        $renderer.use_specialized_mesh_permutations(),
                    );
                    $enc.set_pipeline(culler.indirect_pipeline(key, is_compact));
                } else {
                    #[cfg(not(target_arch = "wasm32"))]
                    if use_bindless {
                        let depth_equal = matches!($mode, CameraOpaquePass::ColorDepthEqual);
                        $enc.set_pipeline($renderer.bindless_pipelines.get(
                            $renderer.active_accumulation.format(),
                            $sample_count,
                            effective_perm,
                            use_tiled,
                            use_culled,
                            depth_equal,
                            is_compact,
                        ));
                    } else if matches!(
                        $mode,
                        CameraOpaquePass::Color | CameraOpaquePass::ColorDepthEqual
                    ) && program.is_none()
                        && $renderer.use_specialized_mesh_permutations()
                        && effective_perm != program_shader::ShaderPermutation::Monolithic
                        && let Some(specialized) = $renderer.specialized_pipelines.get(
                            $renderer.active_accumulation.format(),
                            $sample_count,
                            effective_perm,
                            use_tiled,
                            use_culled,
                            matches!($mode, CameraOpaquePass::ColorDepthEqual),
                            is_compact,
                        )
                    {
                        $enc.set_pipeline(specialized);
                    } else {
                        match $mode {
                            CameraOpaquePass::Color => {
                                if use_tiled {
                                    if let Some(id) = program {
                                        let pipelines =
                                            $programs.programs.by_id(id).surface_color_tiled(
                                                $renderer.active_accumulation,
                                                $sample_count,
                                            );
                                        $enc.set_pipeline(if use_culled {
                                            pipelines.opaque_culled.get(is_compact)
                                        } else {
                                            pipelines.opaque.get(is_compact)
                                        });
                                    } else {
                                        let scene = $renderer.tiled_mesh_pipelines($sample_count);
                                        $enc.set_pipeline(if use_culled {
                                            scene.opaque_culled.get(is_compact)
                                        } else {
                                            scene.opaque.get(is_compact)
                                        });
                                    }
                                } else if let Some(id) = program {
                                    let pipelines = $programs
                                        .programs
                                        .by_id(id)
                                        .surface_color($renderer.active_hdr, $sample_count);
                                    $enc.set_pipeline(if use_culled {
                                        pipelines.opaque_culled.get(is_compact)
                                    } else {
                                        pipelines.opaque.get(is_compact)
                                    });
                                } else if $sample_count == 4 {
                                    let scene = $renderer.msaa_scene_pipelines();
                                    $enc.set_pipeline(if use_culled {
                                        scene.opaque_culled.get(is_compact)
                                    } else {
                                        scene.opaque.get(is_compact)
                                    });
                                } else {
                                    let scene = $renderer.scene_pipelines();
                                    $enc.set_pipeline(if use_culled {
                                        scene.opaque_culled.get(is_compact)
                                    } else {
                                        scene.opaque.get(is_compact)
                                    });
                                }
                            }
                            CameraOpaquePass::ColorDepthEqual => {
                                if use_tiled {
                                    if let Some(id) = program {
                                        let pipelines =
                                            $programs.programs.by_id(id).surface_color_tiled(
                                                $renderer.active_accumulation,
                                                $sample_count,
                                            );
                                        $enc.set_pipeline(if use_culled {
                                            pipelines.opaque_culled.get(is_compact)
                                        } else {
                                            pipelines.opaque.get(is_compact)
                                        });
                                    } else if use_culled {
                                        $enc.set_pipeline(
                                            $renderer.z_prepass.color_equal_tiled_pipeline(
                                                $renderer.active_accumulation,
                                                $sample_count,
                                                is_compact,
                                            ),
                                        );
                                    } else {
                                        $enc.set_pipeline(
                                            $renderer
                                                .tiled_mesh_pipelines($sample_count)
                                                .opaque
                                                .get(is_compact),
                                        );
                                    }
                                } else if let Some(id) = program {
                                    let pipelines = $programs
                                        .programs
                                        .by_id(id)
                                        .surface_color($renderer.active_hdr, $sample_count);
                                    $enc.set_pipeline(if use_culled {
                                        pipelines.opaque_culled.get(is_compact)
                                    } else {
                                        pipelines.opaque.get(is_compact)
                                    });
                                } else if use_culled {
                                    $enc.set_pipeline($renderer.z_prepass.color_equal_pipeline(
                                        $renderer.active_accumulation,
                                        $sample_count,
                                        is_compact,
                                    ));
                                } else if $sample_count == 4 {
                                    $enc.set_pipeline(
                                        $renderer.msaa_scene_pipelines().opaque.get(is_compact),
                                    );
                                } else {
                                    $enc.set_pipeline(
                                        $renderer.scene_pipelines().opaque.get(is_compact),
                                    );
                                }
                            }
                            CameraOpaquePass::DepthPrepass => {
                                $enc.set_pipeline(
                                    $renderer
                                        .z_prepass
                                        .depth_pipeline($sample_count, is_compact),
                                );
                            }
                            CameraOpaquePass::SoftDepth => {
                                if let Some(id) = program {
                                    $enc.set_pipeline(
                                        $programs
                                            .programs
                                            .by_id(id)
                                            .surface()
                                            .soft_depth
                                            .get(is_compact),
                                    );
                                } else {
                                    $enc.set_pipeline(
                                        $renderer.scene_pipelines().soft_depth.get(is_compact),
                                    );
                                }
                            }
                            CameraOpaquePass::Outline { normals } => {
                                if let Some(id) = program {
                                    let surface = $programs.programs.by_id(id).surface();
                                    $enc.set_pipeline(if normals {
                                        surface.outline_normals.get(is_compact)
                                    } else {
                                        surface.outline_depth.get(is_compact)
                                    });
                                } else {
                                    let scene = $renderer.scene_pipelines();
                                    $enc.set_pipeline(if normals {
                                        scene.outline_normals.get(is_compact)
                                    } else {
                                        scene.outline_depth.get(is_compact)
                                    });
                                }
                            }
                        }
                    }
                    #[cfg(target_arch = "wasm32")]
                    {
                        let _ = use_bindless;
                        if matches!(
                            $mode,
                            CameraOpaquePass::Color | CameraOpaquePass::ColorDepthEqual
                        ) && program.is_none()
                            && $renderer.use_specialized_mesh_permutations()
                            && effective_perm != program_shader::ShaderPermutation::Monolithic
                            && let Some(specialized) = $renderer.specialized_pipelines.get(
                                $renderer.active_accumulation.format(),
                                $sample_count,
                                effective_perm,
                                use_tiled,
                                use_culled,
                                matches!($mode, CameraOpaquePass::ColorDepthEqual),
                                is_compact,
                            )
                        {
                            $enc.set_pipeline(specialized);
                        } else {
                            match $mode {
                                CameraOpaquePass::Color => {
                                    if use_tiled {
                                        if let Some(id) = program {
                                            let pipelines =
                                                $programs.programs.by_id(id).surface_color_tiled(
                                                    $renderer.active_accumulation,
                                                    $sample_count,
                                                );
                                            $enc.set_pipeline(if use_culled {
                                                pipelines.opaque_culled.get(is_compact)
                                            } else {
                                                pipelines.opaque.get(is_compact)
                                            });
                                        } else {
                                            let scene =
                                                $renderer.tiled_mesh_pipelines($sample_count);
                                            $enc.set_pipeline(if use_culled {
                                                scene.opaque_culled.get(is_compact)
                                            } else {
                                                scene.opaque.get(is_compact)
                                            });
                                        }
                                    } else if let Some(id) = program {
                                        let pipelines = $programs
                                            .programs
                                            .by_id(id)
                                            .surface_color($renderer.active_hdr, $sample_count);
                                        $enc.set_pipeline(if use_culled {
                                            pipelines.opaque_culled.get(is_compact)
                                        } else {
                                            pipelines.opaque.get(is_compact)
                                        });
                                    } else if $sample_count == 4 {
                                        let scene = $renderer.msaa_scene_pipelines();
                                        $enc.set_pipeline(if use_culled {
                                            scene.opaque_culled.get(is_compact)
                                        } else {
                                            scene.opaque.get(is_compact)
                                        });
                                    } else {
                                        let scene = $renderer.scene_pipelines();
                                        $enc.set_pipeline(if use_culled {
                                            scene.opaque_culled.get(is_compact)
                                        } else {
                                            scene.opaque.get(is_compact)
                                        });
                                    }
                                }
                                CameraOpaquePass::ColorDepthEqual => {
                                    if use_tiled {
                                        if let Some(id) = program {
                                            let pipelines =
                                                $programs.programs.by_id(id).surface_color_tiled(
                                                    $renderer.active_accumulation,
                                                    $sample_count,
                                                );
                                            $enc.set_pipeline(if use_culled {
                                                pipelines.opaque_culled.get(is_compact)
                                            } else {
                                                pipelines.opaque.get(is_compact)
                                            });
                                        } else if use_culled {
                                            $enc.set_pipeline(
                                                $renderer.z_prepass.color_equal_tiled_pipeline(
                                                    $renderer.active_accumulation,
                                                    $sample_count,
                                                    is_compact,
                                                ),
                                            );
                                        } else {
                                            $enc.set_pipeline(
                                                $renderer
                                                    .tiled_mesh_pipelines($sample_count)
                                                    .opaque
                                                    .get(is_compact),
                                            );
                                        }
                                    } else if let Some(id) = program {
                                        let pipelines = $programs
                                            .programs
                                            .by_id(id)
                                            .surface_color($renderer.active_hdr, $sample_count);
                                        $enc.set_pipeline(if use_culled {
                                            pipelines.opaque_culled.get(is_compact)
                                        } else {
                                            pipelines.opaque.get(is_compact)
                                        });
                                    } else if use_culled {
                                        $enc.set_pipeline(
                                            $renderer.z_prepass.color_equal_pipeline(
                                                $renderer.active_accumulation,
                                                $sample_count,
                                                is_compact,
                                            ),
                                        );
                                    } else if $sample_count == 4 {
                                        $enc.set_pipeline(
                                            $renderer.msaa_scene_pipelines().opaque.get(is_compact),
                                        );
                                    } else {
                                        $enc.set_pipeline(
                                            $renderer.scene_pipelines().opaque.get(is_compact),
                                        );
                                    }
                                }
                                CameraOpaquePass::DepthPrepass => {
                                    $enc.set_pipeline(
                                        $renderer
                                            .z_prepass
                                            .depth_pipeline($sample_count, is_compact),
                                    );
                                }
                                CameraOpaquePass::SoftDepth => {
                                    if let Some(id) = program {
                                        $enc.set_pipeline(
                                            $programs
                                                .programs
                                                .by_id(id)
                                                .surface()
                                                .soft_depth
                                                .get(is_compact),
                                        );
                                    } else {
                                        $enc.set_pipeline(
                                            $renderer.scene_pipelines().soft_depth.get(is_compact),
                                        );
                                    }
                                }
                                CameraOpaquePass::Outline { normals } => {
                                    if let Some(id) = program {
                                        let surface = $programs.programs.by_id(id).surface();
                                        $enc.set_pipeline(if normals {
                                            surface.outline_normals.get(is_compact)
                                        } else {
                                            surface.outline_depth.get(is_compact)
                                        });
                                    } else {
                                        let scene = $renderer.scene_pipelines();
                                        $enc.set_pipeline(if normals {
                                            scene.outline_normals.get(is_compact)
                                        } else {
                                            scene.outline_depth.get(is_compact)
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
                state_is_indirect = Some(is_indirect);
                state.program = Some(program);
                state.permutation = Some(effective_perm);
                state.cull_back = Some(use_culled);
                state.bindless = Some(use_bindless);
                state.compact_vertex = Some(is_compact);
            }
            if !matches!($mode, CameraOpaquePass::DepthPrepass) {
                #[cfg(not(target_arch = "wasm32"))]
                if use_bindless {
                    if state.material_slot != Some(usize::MAX) {
                        let bindless_group = $renderer
                            .bindless_textures
                            .material_bind_group()
                            .expect("bindless material bind group initialized before drawing");
                        $enc.set_bind_group(2, bindless_group, &[]);
                        state.material_slot = Some(usize::MAX);
                    }
                } else if state.material_slot != Some(material_slot) {
                    $enc.set_bind_group(2, &$renderer.materials.binding(material_slot).group, &[]);
                    state.material_slot = Some(material_slot);
                }
                #[cfg(target_arch = "wasm32")]
                if state.material_slot != Some(material_slot) {
                    $enc.set_bind_group(2, &$renderer.materials.binding(material_slot).group, &[]);
                    state.material_slot = Some(material_slot);
                }
            }
            if is_indirect {
                let desired_g3 = if meshlet_slot.is_some() { 2u8 } else { 1u8 };
                if state_indirect_group3 != Some(desired_g3) {
                    let culler = $renderer
                        .gpu_cull
                        .as_ref()
                        .expect("indirect op requires active GPU culler");
                    let bg = if meshlet_slot.is_some() {
                        culler.meshlet_object_table_bind_group()
                    } else {
                        culler.camera_object_table_bind_group()
                    };
                    $enc.set_bind_group(3, bg, &[]);
                    state_indirect_group3 = Some(desired_g3);
                }
                let desired_vb = if meshlet_slot.is_some() { 2u8 } else { 1u8 };
                if state_indirect_vbuf != Some(desired_vb) {
                    let culler = $renderer
                        .gpu_cull
                        .as_ref()
                        .expect("indirect op requires active GPU culler");
                    let id_buf = if meshlet_slot.is_some() {
                        culler.meshlet_visible_object_ids()
                    } else {
                        culler.visible_object_ids()
                    };
                    $enc.set_vertex_buffer(1, id_buf.slice(..));
                    state_indirect_vbuf = Some(desired_vb);
                    state.instance_source = Some(InstanceBufferSource::GpuCulled);
                }
            } else {
                let effective_skin = if pre_skinned_vertex_offset.is_some() {
                    None
                } else {
                    skin
                };
                if state.skin != Some(effective_skin) || state.morph != Some(morph) {
                    let skin_offset =
                        effective_skin.map_or(0u32, |i| $renderer.skin_pool.dynamic_offset(i));
                    let (morph_table, morph_offset) = match morph {
                        Some(b) => (Some(b.table_id), $renderer.morph_gpu.dynamic_offset(b.slot)),
                        None => (None, 0u32),
                    };
                    $enc.set_bind_group(
                        3,
                        $renderer.morph_gpu.bind_group(morph_table),
                        &[skin_offset, morph_offset],
                    );
                    state.skin = Some(effective_skin);
                    state.morph = Some(morph);
                }
                if state.instance_source != Some(source) {
                    match source {
                        InstanceBufferSource::Dynamic => {
                            $enc.set_vertex_buffer(1, $renderer.instance_buffer.slice(..));
                        }
                        InstanceBufferSource::Static(_) => {
                            let static_buf = $batches[batch_index]
                                .static_instances
                                .as_ref()
                                .expect("static batch has instance buffer");
                            $enc.set_vertex_buffer(1, static_buf.slice(..));
                        }
                        InstanceBufferSource::GpuCulled => {
                            unreachable!("direct op never uses GpuCulled source");
                        }
                    }
                    state.instance_source = Some(source);
                }
            }
            let mega_alloc = (pre_skinned_vertex_offset.is_none()
                && !matches!(geometry, Geometry::Morphed(..)))
            .then_some(mesh.mega_alloc)
            .flatten();
            let geom_source = if pre_skinned_vertex_offset.is_some() {
                GeometryBufferSource::PreSkinned(geometry)
            } else if mega_alloc.is_some() {
                GeometryBufferSource::MegaBuffer
            } else {
                GeometryBufferSource::PerMesh(geometry)
            };
            if state.geometry_source != Some(geom_source) {
                match geom_source {
                    GeometryBufferSource::PreSkinned(_) => {
                        let deformed = $renderer
                            .gpu_pre_skinning
                            .deformed_buffer()
                            .expect("pre-skinned draw requires initialized deformed buffer");
                        $enc.set_vertex_buffer(0, deformed.slice(..));
                        $enc.set_index_buffer(
                            mesh.indices
                                .as_ref()
                                .expect("pre-skinned mesh has index buffer")
                                .slice(..),
                            wgpu::IndexFormat::Uint32,
                        );
                    }
                    GeometryBufferSource::MegaBuffer => {
                        let (vb, ib) = $renderer
                            .mega_buffer
                            .buffers()
                            .expect("mega-buffer allocation requires initialized GPU buffers");
                        $enc.set_vertex_buffer(0, vb.slice(..));
                        $enc.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                    }
                    GeometryBufferSource::PerMesh(_) => {
                        $enc.set_vertex_buffer(0, $renderer.vertex_buffer(&geometry).slice(..));
                        $enc.set_index_buffer(
                            mesh.indices
                                .as_ref()
                                .expect("per-mesh fallback has index buffer")
                                .slice(..),
                            wgpu::IndexFormat::Uint32,
                        );
                    }
                }
                state.geometry_source = Some(geom_source);
            }
            match op {
                render_bundle::BundleDrawOp::Direct {
                    index_count,
                    first_instance,
                    instance_count,
                    ..
                } => {
                    let (index_start, base_vertex) = if let Some(offset) = pre_skinned_vertex_offset
                    {
                        (0u32, offset as i32)
                    } else if let Some(alloc) = mega_alloc {
                        (alloc.index_offset, alloc.vertex_offset)
                    } else {
                        (0u32, 0i32)
                    };
                    $enc.draw_indexed(
                        index_start..index_start + index_count,
                        base_vertex,
                        first_instance..first_instance + instance_count,
                    );
                }
                render_bundle::BundleDrawOp::Indirect {
                    indirect_offset,
                    draw_count,
                    ..
                } => {
                    let culler = $renderer
                        .gpu_cull
                        .as_ref()
                        .expect("indirect op requires active GPU culler");
                    if let Some(mslot) = meshlet_slot {
                        emit_meshlet_indirect_draw!($kind, $enc, $renderer, culler, mslot);
                    } else {
                        emit_indirect_draw!(
                            $kind,
                            $enc,
                            culler.indirect_args(),
                            indirect_offset,
                            draw_count
                        );
                    }
                }
            }
        }
    }};
}

macro_rules! record_shadow_ops_impl {
    ($kind:ident, $enc:expr, $renderer:expr, $programs:expr, $batches:expr, $slot:expr, $ops:expr, $op_batches:expr) => {{
        $enc.set_bind_group(0, $renderer.shadow_camera_group($slot), &[]);
        let mut state = BatchPassState::default();
        let mut state_is_indirect: Option<bool> = None;
        let mut state_indirect_group3: bool = false;
        for (&op, &batch_index) in $ops.iter().zip($op_batches.iter()) {
            let is_indirect = matches!(op, render_bundle::BundleDrawOp::Indirect { .. });
            let (
                program,
                depth_only,
                material_slot,
                skin,
                pre_skinned_vertex_offset,
                morph,
                geometry,
                source,
            ) = match op {
                render_bundle::BundleDrawOp::Direct {
                    program,
                    cull_back,
                    material_slot,
                    skin,
                    pre_skinned_vertex_offset,
                    morph,
                    static_buf_id,
                    geometry,
                    ..
                } => (
                    program,
                    cull_back,
                    material_slot,
                    skin,
                    pre_skinned_vertex_offset,
                    morph,
                    geometry,
                    if static_buf_id == 0 {
                        InstanceBufferSource::Dynamic
                    } else {
                        InstanceBufferSource::Static(static_buf_id)
                    },
                ),
                render_bundle::BundleDrawOp::Indirect {
                    program,
                    cull_back,
                    material_slot,
                    skin,
                    pre_skinned_vertex_offset,
                    geometry,
                    ..
                } => (
                    program,
                    cull_back,
                    material_slot,
                    skin,
                    pre_skinned_vertex_offset,
                    None,
                    geometry,
                    InstanceBufferSource::GpuCulled,
                ),
            };
            let mesh = $renderer.geometry(&geometry);
            let is_compact = pre_skinned_vertex_offset.is_none()
                && !matches!(geometry, Geometry::Morphed(..))
                && mesh.compact_vertices;
            if state_is_indirect != Some(is_indirect)
                || state.program != Some(program)
                || state.cull_back != Some(depth_only)
                || state.compact_vertex != Some(is_compact)
            {
                if state.cull_back != Some(depth_only) || state_is_indirect != Some(is_indirect) {
                    // `shadow_depth_only_pipeline` omits `@group(2)`, and indirect pipelines
                    // replace `@group(3)` skin/morph with ObjectTable + 4B object_ids.
                    state.material_slot = None;
                    state.skin = None;
                    state.morph = None;
                    state_indirect_group3 = false;
                    if state_is_indirect != Some(is_indirect) {
                        state.instance_source = None;
                    }
                }
                if is_indirect {
                    let culler = $renderer
                        .gpu_cull
                        .as_ref()
                        .expect("indirect shadow op requires active GPU culler");
                    let key = shadow_indirect_pipeline_key(depth_only, program, $programs.epoch);
                    $enc.set_pipeline(culler.indirect_pipeline(key, is_compact));
                } else if depth_only {
                    $enc.set_pipeline($renderer.shadow_depth_only_pipeline.get(is_compact));
                } else if let Some(id) = program {
                    $enc.set_pipeline(
                        $programs
                            .programs
                            .by_id(id)
                            .surface()
                            .shadow
                            .get(is_compact),
                    );
                } else {
                    $enc.set_pipeline($renderer.shadow_pipeline.get(is_compact));
                }
                state_is_indirect = Some(is_indirect);
                state.program = Some(program);
                state.cull_back = Some(depth_only);
                state.compact_vertex = Some(is_compact);
            }
            if !depth_only && state.material_slot != Some(material_slot) {
                $enc.set_bind_group(2, &$renderer.materials.binding(material_slot).group, &[]);
                state.material_slot = Some(material_slot);
            }
            if is_indirect {
                if !state_indirect_group3 {
                    let culler = $renderer
                        .gpu_cull
                        .as_ref()
                        .expect("indirect shadow op requires active GPU culler");
                    $enc.set_bind_group(3, culler.shadow_object_table_bind_group(), &[]);
                    state_indirect_group3 = true;
                }
                if state.instance_source != Some(InstanceBufferSource::GpuCulled) {
                    let culler = $renderer
                        .gpu_cull
                        .as_ref()
                        .expect("indirect shadow op requires active GPU culler");
                    $enc.set_vertex_buffer(1, culler.shadow_visible_object_ids().slice(..));
                    state.instance_source = Some(InstanceBufferSource::GpuCulled);
                }
            } else {
                let effective_skin = if pre_skinned_vertex_offset.is_some() {
                    None
                } else {
                    skin
                };
                if state.skin != Some(effective_skin) || state.morph != Some(morph) {
                    let skin_offset =
                        effective_skin.map_or(0u32, |i| $renderer.skin_pool.dynamic_offset(i));
                    let (morph_table, morph_offset) = match morph {
                        Some(b) => (Some(b.table_id), $renderer.morph_gpu.dynamic_offset(b.slot)),
                        None => (None, 0u32),
                    };
                    $enc.set_bind_group(
                        3,
                        $renderer.morph_gpu.bind_group(morph_table),
                        &[skin_offset, morph_offset],
                    );
                    state.skin = Some(effective_skin);
                    state.morph = Some(morph);
                }
                if state.instance_source != Some(source) {
                    match source {
                        InstanceBufferSource::Dynamic => {
                            $enc.set_vertex_buffer(1, $renderer.instance_buffer.slice(..));
                        }
                        InstanceBufferSource::Static(_) => {
                            let static_buf = $batches[batch_index]
                                .static_instances
                                .as_ref()
                                .expect("static batch has instance buffer");
                            $enc.set_vertex_buffer(1, static_buf.slice(..));
                        }
                        InstanceBufferSource::GpuCulled => {
                            unreachable!("direct shadow op never uses GpuCulled source");
                        }
                    }
                    state.instance_source = Some(source);
                }
            }
            let mega_alloc = (pre_skinned_vertex_offset.is_none()
                && !matches!(geometry, Geometry::Morphed(..)))
            .then_some(mesh.mega_alloc)
            .flatten();
            let geom_source = if pre_skinned_vertex_offset.is_some() {
                GeometryBufferSource::PreSkinned(geometry)
            } else if mega_alloc.is_some() {
                GeometryBufferSource::MegaBuffer
            } else {
                GeometryBufferSource::PerMesh(geometry)
            };
            if state.geometry_source != Some(geom_source) {
                match geom_source {
                    GeometryBufferSource::PreSkinned(_) => {
                        let deformed = $renderer
                            .gpu_pre_skinning
                            .deformed_buffer()
                            .expect("pre-skinned shadow draw requires initialized deformed buffer");
                        $enc.set_vertex_buffer(0, deformed.slice(..));
                        $enc.set_index_buffer(
                            mesh.indices
                                .as_ref()
                                .expect("pre-skinned mesh has index buffer")
                                .slice(..),
                            wgpu::IndexFormat::Uint32,
                        );
                    }
                    GeometryBufferSource::MegaBuffer => {
                        let (vb, ib) = $renderer
                            .mega_buffer
                            .buffers()
                            .expect("mega-buffer allocation requires initialized GPU buffers");
                        $enc.set_vertex_buffer(0, vb.slice(..));
                        $enc.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                    }
                    GeometryBufferSource::PerMesh(_) => {
                        $enc.set_vertex_buffer(0, $renderer.vertex_buffer(&geometry).slice(..));
                        $enc.set_index_buffer(
                            mesh.indices
                                .as_ref()
                                .expect("per-mesh fallback has index buffer")
                                .slice(..),
                            wgpu::IndexFormat::Uint32,
                        );
                    }
                }
                state.geometry_source = Some(geom_source);
            }
            match op {
                render_bundle::BundleDrawOp::Direct {
                    index_count,
                    first_instance,
                    instance_count,
                    ..
                } => {
                    let (index_start, base_vertex) = if let Some(offset) = pre_skinned_vertex_offset
                    {
                        (0u32, offset as i32)
                    } else if let Some(alloc) = mega_alloc {
                        (alloc.index_offset, alloc.vertex_offset)
                    } else {
                        (0u32, 0i32)
                    };
                    $enc.draw_indexed(
                        index_start..index_start + index_count,
                        base_vertex,
                        first_instance..first_instance + instance_count,
                    );
                }
                render_bundle::BundleDrawOp::Indirect {
                    indirect_offset,
                    draw_count,
                    ..
                } => {
                    let culler = $renderer
                        .gpu_cull
                        .as_ref()
                        .expect("indirect shadow op requires active GPU culler");
                    emit_indirect_draw!(
                        $kind,
                        $enc,
                        culler.shadow_indirect_args(),
                        indirect_offset,
                        draw_count
                    );
                }
            }
        }
    }};
}

/// Returns true when every instance in an opaque batch is single-sided, non-cutout,
/// positive-determinant, and non-LOD-fading so hardware backface culling and early-Z apply.
pub(in crate::renderer) fn batch_cull_back(material: &MaterialKey, instances: &[Instance]) -> bool {
    material.parameters[4] == 0
        && instances
            .iter()
            .all(|inst| inst.material[3] == 0. && inst.meta[0] == 0.)
}

/// Returns true when a shadow-casting batch can use the hardware Z-only opaque shadow pipeline
/// (`fragment: None`, `cull_mode: Back`, no `@group(2)` material bind group).
#[inline]
pub(in crate::renderer) fn is_depth_only_shadow_batch(batch: &Batch) -> bool {
    !batch.blended
        && batch.cull_back
        && batch.material.parameters[4] == 0
        && batch.material.program.is_none()
}

/// Compute a batch's conservative world AABB once per frame. For multi-instance
/// dynamic batches, populate `instance_world_bounds[start..end]` (parallelized
/// when `>= 1024` instances) so color, soft-depth, outline, and shadow passes
/// reuse precomputed per-instance world bounds without recomputing `transform_aabb`.
pub(in crate::renderer) fn compute_batch_world_bounds(
    local_bounds: (Vec3, Vec3),
    instances: &[Instance],
    start: usize,
    end: usize,
    instance_world_bounds: &mut Vec<(Vec3, Vec3)>,
) -> (Vec3, Vec3) {
    let (lmin, lmax) = local_bounds;
    let center = (lmin + lmax) * 0.5;
    let half = (lmax - lmin).abs() * 0.5;
    let slice = &instances[start..end];
    if slice.len() == 1 {
        return gpu_bounds::transform_aabb_center_half(center, half, &slice[0].model_rows);
    }
    if instance_world_bounds.len() < end {
        instance_world_bounds.resize(end, (Vec3::ZERO, Vec3::ZERO));
    }
    let out = &mut instance_world_bounds[start..end];
    if slice.len() >= 4_096 && crate::parallel::worker_count() > 1 {
        crate::parallel::for_each_chunk_mut(out, 1_024, |offset, chunk| {
            for (i, dst) in chunk.iter_mut().enumerate() {
                *dst = gpu_bounds::transform_aabb_center_half(
                    center,
                    half,
                    &slice[offset + i].model_rows,
                );
            }
        });
    } else {
        for (dst, inst) in out.iter_mut().zip(slice) {
            *dst = gpu_bounds::transform_aabb_center_half(center, half, &inst.model_rows);
        }
    }
    let mut bmin = Vec3::splat(f32::INFINITY);
    let mut bmax = Vec3::splat(f32::NEG_INFINITY);
    for &(imin, imax) in out.iter() {
        bmin = bmin.min(imin);
        bmax = bmax.max(imax);
    }
    (bmin, bmax)
}

#[inline(always)]
fn f32_total_key(v: f32) -> u32 {
    let bits = v.to_bits();
    let mask = (((bits as i32) >> 31) as u32) | 0x8000_0000;
    bits ^ mask
}

#[inline]
fn batch_nearest_dist_sq(bounds: Option<(Vec3, Vec3)>, eye: Vec3) -> f32 {
    let Some((bmin, bmax)) = bounds else {
        return f32::INFINITY;
    };
    if !bmin.is_finite() || !bmax.is_finite() || !eye.is_finite() {
        return f32::INFINITY;
    }
    let closest = eye.clamp(bmin, bmax);
    let dist_sq = (eye - closest).length_squared();
    if dist_sq.is_finite() {
        dist_sq
    } else {
        f32::INFINITY
    }
}

/// Bucketed front-to-back sort grouping bindless mega-buffer opaque batches into contiguous
/// pipeline/cull buckets (`opaque_culled`, `opaque_double_sided`, `alpha_mask` × `PbrBasic` /
/// `PbrAdvanced`), sorted front-to-back within each bucket so distinct meshes with different
/// PBR materials coalesce into 1–3 `multi_draw_indexed_indirect` calls total.
pub(in crate::renderer) fn order_visible_opaque_batches_bucketed_with_scratch(
    batches: &[Batch],
    eye: Vec3,
    visible: &mut [(usize, bool)],
    sort_keys: &mut Vec<u64>,
    is_mega_buffer: impl Fn(Geometry) -> bool,
) {
    if visible.len() <= 1 {
        return;
    }
    let bindless_mega_count = visible
        .iter()
        .filter(|&&(batch_idx, _)| {
            let b = &batches[batch_idx];
            b.bindless_material_slot.is_some()
                && b.lod_chain.is_none()
                && b.skin.is_none()
                && b.morph.is_none()
                && is_mega_buffer(b.geometry)
        })
        .count();
    if bindless_mega_count < 2 {
        order_visible_opaque_batches_front_to_back_with_scratch(batches, eye, visible, sort_keys);
        return;
    }
    debug_assert!(batches.len() < (1usize << 29));
    sort_keys.clear();
    sort_keys.reserve(visible.len());
    for &(batch_idx, is_inside) in visible.iter() {
        let batch = &batches[batch_idx];
        let bucket: u64 = if batch.bindless_material_slot.is_some()
            && batch.lod_chain.is_none()
            && batch.skin.is_none()
            && batch.morph.is_none()
            && is_mega_buffer(batch.geometry)
        {
            let adv = u64::from(
                SceneRenderer::batch_shader_permutation(batch)
                    == program_shader::ShaderPermutation::PbrAdvanced,
            );
            if batch.cull_back {
                adv // 0: opaque_culled PbrBasic, 1: opaque_culled PbrAdvanced
            } else if batch.material.parameters[4] == 1.0f32.to_bits() {
                4 + adv // 4: alpha_mask PbrBasic, 5: alpha_mask PbrAdvanced
            } else {
                2 + adv // 2: opaque_double_sided PbrBasic, 3: opaque_double_sided PbrAdvanced
            }
        } else {
            6
        };
        let mut d = batch_nearest_dist_sq(batch.world_bounds, eye);
        if batch.skin.is_some() && d.is_finite() {
            let band = (d.sqrt() * 0.25).floor();
            d = band * band * 16.0;
        }
        // Non-negative f32 bits (`0..=0x7FFF_FFFF`) preserve exact IEEE-754 total_cmp order.
        let dist_key = u64::from(d.max(0.0).to_bits() & 0x7FFF_FFFF);
        let packed =
            (bucket << 61) | (dist_key << 30) | ((batch_idx as u64) << 1) | u64::from(is_inside);
        sort_keys.push(packed);
    }
    sort_keys.sort_unstable();
    for (dst, &packed) in visible.iter_mut().zip(sort_keys.iter()) {
        let low = packed & ((1u64 << 30) - 1);
        *dst = ((low >> 1) as usize, (low & 1) != 0);
    }
}

/// Sort a pre-culled visible opaque batch list front-to-back by squared distance from `eye`
/// to each batch's nearest AABB point, preserving original batch index order on ties.
/// Precomputes compact 64-bit sort keys `(f32_total_key(dist) << 32) | (batch_idx << 1) | inside`
/// into reusable `sort_keys` so the O(N log N) sort runs entirely in L1 cache with zero indirect
/// `Batch` lookups, zero `sqrt()` calls inside the comparator, and zero heap allocations.
pub(in crate::renderer) fn order_visible_opaque_batches_front_to_back_with_scratch(
    batches: &[Batch],
    eye: Vec3,
    visible: &mut [(usize, bool)],
    sort_keys: &mut Vec<u64>,
) {
    if visible.len() <= 1 {
        return;
    }
    debug_assert!(batches.len() <= (1usize << 31));
    sort_keys.clear();
    sort_keys.reserve(visible.len());
    for &(batch_idx, is_inside) in visible.iter() {
        let batch = &batches[batch_idx];
        let mut d = batch_nearest_dist_sq(batch.world_bounds, eye);
        if batch.skin.is_some() && d.is_finite() {
            let band = (d.sqrt() * 0.25).floor();
            d = band * band * 16.0;
        }
        let packed =
            (u64::from(f32_total_key(d)) << 32) | ((batch_idx as u64) << 1) | u64::from(is_inside);
        sort_keys.push(packed);
    }
    sort_keys.sort_unstable();
    for (dst, &packed) in visible.iter_mut().zip(sort_keys.iter()) {
        *dst = (((packed as u32) >> 1) as usize, (packed & 1) != 0);
    }
}

/// Compute deterministic front-to-back indices over opaque (`!blended`) 3D batches,
/// ordered ascending by squared distance from `eye` to each batch's nearest AABB point.
/// Batches without finite `world_bounds` sort deterministically at `f32::INFINITY`,
/// and equal-distance ties always preserve original batch index order.
#[cfg(test)]
pub(in crate::renderer) fn order_opaque_batches_front_to_back(
    batches: &[Batch],
    eye: Vec3,
    out_indices: &mut Vec<usize>,
) {
    out_indices.clear();
    out_indices.extend(
        batches
            .iter()
            .enumerate()
            .filter_map(|(index, batch)| (!batch.blended).then_some(index)),
    );
    if out_indices.len() > 1 {
        out_indices.sort_unstable_by(|&a, &b| {
            let da = batch_nearest_dist_sq(batches[a].world_bounds, eye);
            let db = batch_nearest_dist_sq(batches[b].world_bounds, eye);
            da.total_cmp(&db).then_with(|| a.cmp(&b))
        });
    }
}

impl SceneRenderer {
    pub(in crate::renderer) fn quad_texture(
        &self,
        batch: &sprites::QuadBatch<'_>,
    ) -> &wgpu::BindGroup {
        match batch.texture {
            Some(id) if batch.linear => &self.textures.get(id).unwrap().sprite_linear,
            Some(id) => &self.textures.get(id).unwrap().sprite_nearest,
            None => &self.white_sprite,
        }
    }

    fn draw_mesh_batch_stateful(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        batch: &Batch,
        sample_count: u32,
        weighted: Option<oit::Phase>,
        state: &mut BatchPassState,
    ) {
        self.draw_mesh_batch_range_stateful(
            pass,
            batch,
            sample_count,
            weighted,
            state,
            batch.start..batch.end,
        );
    }

    fn draw_mesh_batch_range_stateful(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        batch: &Batch,
        sample_count: u32,
        weighted: Option<oit::Phase>,
        state: &mut BatchPassState,
        range: std::ops::Range<u32>,
    ) {
        if range.is_empty() {
            return;
        }
        let use_culled = !batch.blended && weighted.is_none() && batch.cull_back;
        let use_tiled = self.tiled_lighting_enabled();
        let pre_skinned_vertex_offset =
            self.pre_skinned_vertex_offset(batch.geometry, batch.skin, batch.morph);
        let is_compact = pre_skinned_vertex_offset.is_none()
            && !matches!(batch.geometry, Geometry::Morphed(..))
            && self.geometry(&batch.geometry).compact_vertices;
        if state.program != Some(batch.material.program)
            || state.cull_back != Some(use_culled)
            || state.compact_vertex != Some(is_compact)
        {
            if use_tiled {
                if let Some(id) = batch.material.program {
                    let programs = self.programs.borrow();
                    let prog = programs.programs.by_id(id);
                    pass.set_pipeline(if let Some(phase) = weighted {
                        prog.surface()
                            .tiled_oit
                            .as_ref()
                            .unwrap()
                            .get(phase, is_compact)
                    } else {
                        let pipelines =
                            prog.surface_color_tiled(self.active_accumulation, sample_count);
                        if batch.blended {
                            pipelines.blend.get(is_compact)
                        } else if use_culled {
                            pipelines.opaque_culled.get(is_compact)
                        } else {
                            pipelines.opaque.get(is_compact)
                        }
                    });
                } else {
                    pass.set_pipeline(if let Some(phase) = weighted {
                        self.tiled_oit_mesh.as_ref().unwrap().get(phase, is_compact)
                    } else {
                        let scene = self.tiled_mesh_pipelines(sample_count);
                        if batch.blended {
                            scene.blend.get(is_compact)
                        } else if use_culled {
                            scene.opaque_culled.get(is_compact)
                        } else {
                            scene.opaque.get(is_compact)
                        }
                    });
                }
            } else if let Some(id) = batch.material.program {
                let programs = self.programs.borrow();
                let prog = programs.programs.by_id(id);
                pass.set_pipeline(if let Some(phase) = weighted {
                    prog.surface().oit.as_ref().unwrap().get(phase, is_compact)
                } else {
                    let pipelines = prog.surface_color(self.active_hdr, sample_count);
                    if batch.blended {
                        pipelines.blend.get(is_compact)
                    } else if use_culled {
                        pipelines.opaque_culled.get(is_compact)
                    } else {
                        pipelines.opaque.get(is_compact)
                    }
                });
            } else {
                pass.set_pipeline(if let Some(phase) = weighted {
                    self.oit.as_ref().unwrap().mesh.get(phase, is_compact)
                } else if sample_count == 4 {
                    let scene = self.msaa_scene_pipelines();
                    if batch.blended {
                        scene.blend.get(is_compact)
                    } else if use_culled {
                        scene.opaque_culled.get(is_compact)
                    } else {
                        scene.opaque.get(is_compact)
                    }
                } else {
                    let scene = self.scene_pipelines();
                    if batch.blended {
                        scene.blend.get(is_compact)
                    } else if use_culled {
                        scene.opaque_culled.get(is_compact)
                    } else {
                        scene.opaque.get(is_compact)
                    }
                });
            }
            state.program = Some(batch.material.program);
            state.cull_back = Some(use_culled);
            state.compact_vertex = Some(is_compact);
        }
        self.draw_geometry_batch_range_stateful(pass, batch, state, range);
    }

    fn ensure_geometry_meshlets(&mut self, geometry: Geometry) {
        let mesh = match geometry {
            Geometry::Procedural(id) => self.procedural_meshes.by_id(id),
            Geometry::Cube => &self.cube,
            Geometry::Sphere => &self.sphere,
            Geometry::Curved(kind) => &self.curved[kind as usize],
            Geometry::Terrain(id, tier) => &self.terrain_meshes.by_id(id)[tier],
            Geometry::Asset(id, index) => &self.assets.by_id(id).parts[index],
            Geometry::Morphed(..) => return,
        };
        let Some(alloc) = mesh.mega_alloc else {
            return;
        };
        if mesh.triangles.len() / 3 < crate::mega_buffer::MESHLET_MIN_TRIANGLES {
            return;
        }
        if self.mega_buffer.meshlet_range(alloc).is_some() {
            return;
        }
        self.mega_buffer.ensure_meshlets(
            &self.device,
            &self.queue,
            alloc,
            &mesh.cpu_positions,
            &mesh.triangles,
        );
    }

    fn ensure_indirect_pipelines_for_camera_ops(
        &mut self,
        mode: CameraOpaquePass,
        sample_count: u32,
        ops: &[render_bundle::BundleDrawOp],
    ) {
        let Some(mut culler) = self.gpu_cull.take() else {
            return;
        };
        let is_color = matches!(
            mode,
            CameraOpaquePass::Color | CameraOpaquePass::ColorDepthEqual
        );
        let use_tiled = is_color && self.tiled_lighting_enabled();
        let use_specialized = self.use_specialized_mesh_permutations();
        let accumulation_format = self.active_accumulation.format();
        #[cfg(not(target_arch = "wasm32"))]
        let bindless_layout = self
            .bindless_textures
            .ensure_material_bind_group_layout(&self.device)
            .cloned();
        #[cfg(target_arch = "wasm32")]
        let bindless_layout: Option<wgpu::BindGroupLayout> = None;
        #[cfg(not(target_arch = "wasm32"))]
        let bindless_capacity = self.bindless_textures.capacity();
        #[cfg(target_arch = "wasm32")]
        let bindless_capacity = 0u32;

        let programs = self.programs.borrow();
        let programs_epoch = programs.epoch;
        for op in ops {
            let render_bundle::BundleDrawOp::Indirect {
                program,
                permutation,
                cull_back,
                bindless,
                ..
            } = *op
            else {
                continue;
            };
            let use_culled = is_color && cull_back;
            let use_bindless = is_color && bindless;
            let key = camera_indirect_pipeline_key(
                mode,
                accumulation_format,
                sample_count,
                program,
                programs_epoch,
                permutation,
                use_tiled,
                use_bindless,
                use_culled,
                use_specialized,
            );
            let program_wgsl = program.map(|id| programs.programs.by_id(id).compiled.wgsl.as_str());
            culler.ensure_indirect_pipeline(
                gpu_cull::IndirectPipelineInputs {
                    device: &self.device,
                    shader_cache: &mut self.shader_cache,
                    camera_layout: &self.camera_layout,
                    shadow_layout: &self.shadow_layout,
                    tiled_shadow_layout: self.tiled_shadow_layout.as_ref(),
                    material_layout: &self.material_layout,
                    bindless_material_layout: bindless_layout.as_ref(),
                    bindless_capacity,
                    pipeline_cache: self.pipeline_cache.as_ref(),
                    program_wgsl,
                },
                key,
            );
        }
        drop(programs);
        self.gpu_cull = Some(culler);
    }

    fn ensure_indirect_pipelines_for_shadow_ops(&mut self, ops: &[render_bundle::BundleDrawOp]) {
        let Some(mut culler) = self.gpu_cull.take() else {
            return;
        };
        let programs = self.programs.borrow();
        let programs_epoch = programs.epoch;
        for op in ops {
            let render_bundle::BundleDrawOp::Indirect {
                program,
                cull_back: depth_only,
                ..
            } = *op
            else {
                continue;
            };
            let key = shadow_indirect_pipeline_key(depth_only, program, programs_epoch);
            let program_wgsl = if depth_only {
                None
            } else {
                program.map(|id| programs.programs.by_id(id).compiled.wgsl.as_str())
            };
            culler.ensure_indirect_pipeline(
                gpu_cull::IndirectPipelineInputs {
                    device: &self.device,
                    shader_cache: &mut self.shader_cache,
                    camera_layout: &self.camera_layout,
                    shadow_layout: &self.shadow_layout,
                    tiled_shadow_layout: None,
                    material_layout: &self.material_layout,
                    bindless_material_layout: None,
                    bindless_capacity: 0,
                    pipeline_cache: self.pipeline_cache.as_ref(),
                    program_wgsl,
                },
                key,
            );
        }
        drop(programs);
        self.gpu_cull = Some(culler);
    }

    /// Prepare GPU compute frustum/Hi-Z/LOD and 64-triangle MegaBuffer meshlet culling for
    /// eligible opaque batches in this view, writing 4-byte `u32` `object_id`s and populating
    /// `DrawIndexedIndirectArgs` on GPU. Automatically no-ops on WebGL2 or constrained adapters.
    pub(super) fn prepare_gpu_cull(
        &mut self,
        open_encoder: &mut Option<wgpu::CommandEncoder>,
        prior_view_in_encoder: &mut bool,
        request: CameraGpuCullRequest<'_>,
    ) {
        let Some(mut culler) = self.gpu_cull.take() else {
            return;
        };
        if culler.enabled && culler.meshlet_cull_enabled && request.frustum.is_some() {
            for &(batch_index, _) in request.visible_opaque {
                let b = &request.batches[batch_index];
                if !b.blended
                    && b.lod_chain.is_none()
                    && b.skin.is_none()
                    && b.morph.is_none()
                    && b.static_instances.is_none()
                {
                    self.ensure_geometry_meshlets(b.geometry);
                }
            }
        }
        let hiz_active = self.active_camera_slot == 0
            && request.hiz_depth_supported
            && self.hi_z.cull_binding(request.target_size).is_some();
        let default_min_batch_instances = if hiz_active {
            1
        } else {
            gpu_cull::GPU_CULL_MIN_BATCH_INSTANCES
        };
        if *prior_view_in_encoder
            && culler.enabled
            && request.frustum.is_some()
            && request
                .visible_opaque
                .iter()
                .any(|&(batch_index, is_inside)| {
                    let b = &request.batches[batch_index];
                    let has_lod = b.lod_chain.is_some();
                    let is_mega = !has_lod
                        && self.geometry_buffer_source(b.geometry)
                            == GeometryBufferSource::MegaBuffer;
                    let has_meshlets = culler.meshlet_cull_enabled
                        && is_mega
                        && b.skin.is_none()
                        && b.morph.is_none()
                        && b.static_instances.is_none()
                        && self
                            .geometry(&b.geometry)
                            .mega_alloc
                            .and_then(|alloc| self.mega_buffer.meshlet_range(alloc))
                            .is_some();
                    let min_instances = if is_mega {
                        1
                    } else {
                        default_min_batch_instances
                    };
                    (has_meshlets
                        || !is_inside
                        || has_lod
                        || hiz_active
                        || (is_mega && culler.mdi_enabled))
                        && !b.blended
                        && b.morph.is_none()
                        && b.world_bounds.is_some()
                        && b.end.saturating_sub(b.start) >= min_instances
                })
        {
            self.flush_open_encoder(open_encoder);
            *prior_view_in_encoder = false;
        }
        let hiz_binding = (self.active_camera_slot == 0 && request.hiz_depth_supported)
            .then(|| self.hi_z.cull_binding(request.target_size))
            .flatten();
        let encoder = open_encoder.get_or_insert_with(|| {
            self.device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("Scene frame"),
                })
        });
        let meshlet_buffer = self.mega_buffer.meshlet_buffer();
        let meshlet_generation = self.mega_buffer.meshlet_generation();
        let mut profiler = std::mem::replace(
            &mut self.gpu_profiler,
            crate::gpu_profiler::GpuProfiler::disabled(),
        );
        culler.prepare_view(
            &self.device,
            &self.queue,
            encoder,
            gpu_cull::ViewCullInput {
                batches: request.batches,
                visible_opaque: request.visible_opaque,
                dynamic: gpu_cull::DynamicInstanceSource {
                    buffer: &self.instance_buffer,
                    generation: self.instance_buffer_generation,
                    data_revision: self.opaque_instance_data_revision,
                    world_bounds: request.instance_world_bounds,
                    dirty_aabb_slots: request.dirty_aabb_slots,
                },
                frustum: request.frustum,
                camera_eye: request.camera_eye,
                camera_forward: request.camera_forward,
                camera_is_perspective: request.camera_is_perspective,
                has_outline_pass: request.has_outline_pass,
                hiz: hiz_binding,
                meshlet_buffer,
                meshlet_generation,
            },
            Some(&mut profiler),
            |geometry, skin| self.geometry_draw_range(&geometry, skin),
            |geometry| self.geometry_buffer_source(geometry) == GeometryBufferSource::MegaBuffer,
            |geometry, skin| {
                skin.is_some()
                    && self
                        .pre_skinned_vertex_offset(geometry, skin, None)
                        .is_none()
            },
            |geometry| {
                if matches!(geometry, Geometry::Morphed(..)) {
                    return None;
                }
                let alloc = self.geometry(&geometry).mega_alloc?;
                self.mega_buffer.meshlet_range(alloc)
            },
        );
        self.gpu_profiler = profiler;
        self.gpu_cull = Some(culler);
    }

    /// Draw pre-culled visible opaque/cutout 3D batches for the camera color, soft-depth, or
    /// outline pass in `ctx.visible`, using GPU compute `draw_indexed_indirect` for large
    /// intersecting batches when supported, CPU `InstanceBvhForest` fallback otherwise, and
    /// cached `wgpu::RenderBundle` execution across all backends (native, WebGPU, WebGL2).
    /// Returns `(drawn_batches, culled_draws, culled_instances)` for per-instance culling.
    pub(super) fn draw_camera_opaque_batches(
        &mut self,
        pass: &mut wgpu::RenderPass<'_>,
        ctx: &OpaquePassContext<'_>,
        visible_instances: &mut Vec<u32>,
        bundle_ops: &mut Vec<render_bundle::BundleDrawOp>,
        bundle_op_batches: &mut Vec<usize>,
    ) -> (u32, u32, u32) {
        bundle_ops.clear();
        bundle_op_batches.clear();
        let mdi_active = self.gpu_cull_caps.multi_draw_indirect
            && self
                .gpu_cull
                .as_ref()
                .is_some_and(|culler| culler.enabled && culler.mdi_enabled);
        let is_depth_prepass = matches!(ctx.mode, CameraOpaquePass::DepthPrepass);
        let is_color_pass = matches!(
            ctx.mode,
            CameraOpaquePass::Color | CameraOpaquePass::ColorDepthEqual
        );
        #[cfg(not(target_arch = "wasm32"))]
        let use_bindless_pass = is_color_pass
            && self.bindless_textures.is_enabled()
            && self.material_table.is_supported();
        #[cfg(target_arch = "wasm32")]
        let use_bindless_pass = false;
        let mut drawn_batches = 0u32;
        let mut culled_draws = 0u32;
        let mut culled_instances = 0u32;
        let mut coalesced_draws = 0u32;
        let mut vis_i = 0usize;
        while vis_i < ctx.visible.len() {
            let (batch_index, is_inside) = ctx.visible[vis_i];
            let batch = &ctx.batches[batch_index];
            if is_depth_prepass && !z_prepass::ZPrepassState::is_batch_eligible(batch) {
                vis_i += 1;
                continue;
            }
            let index_count = self.geometry(&batch.geometry).count;
            let pre_skinned_vertex_offset =
                self.pre_skinned_vertex_offset(batch.geometry, batch.skin, batch.morph);
            let batch_bindless = use_bindless_pass && batch.bindless_material_slot.is_some();
            let op_material_slot = if is_depth_prepass || batch_bindless {
                usize::MAX
            } else {
                batch.material_slot
            };
            let op_permutation = if is_color_pass {
                Self::batch_shader_permutation(batch)
            } else {
                program_shader::ShaderPermutation::Monolithic
            };
            let push_direct = |ops: &mut Vec<render_bundle::BundleDrawOp>,
                               op_batches: &mut Vec<usize>,
                               range: std::ops::Range<u32>| {
                if range.is_empty() {
                    return;
                }
                ops.push(render_bundle::BundleDrawOp::Direct {
                    program: batch.material.program,
                    permutation: op_permutation,
                    cull_back: batch.cull_back,
                    bindless: batch_bindless,
                    material_slot: op_material_slot,
                    skin: batch.skin,
                    pre_skinned_vertex_offset,
                    morph: batch.morph,
                    static_buf_id: batch.static_buffer_id,
                    geometry: batch.geometry,
                    index_count,
                    first_instance: range.start,
                    instance_count: range.end - range.start,
                });
                op_batches.push(batch_index);
            };
            if let Some(mslot) = self
                .gpu_cull
                .as_ref()
                .and_then(|culler| culler.meshlet_draw_slot(batch_index))
            {
                bundle_ops.push(render_bundle::BundleDrawOp::Indirect {
                    program: batch.material.program,
                    permutation: op_permutation,
                    cull_back: batch.cull_back,
                    bindless: batch_bindless,
                    material_slot: op_material_slot,
                    skin: batch.skin,
                    pre_skinned_vertex_offset,
                    geometry: batch.geometry,
                    indirect_offset: mslot.indirect_offset,
                    draw_count: mslot.max_draws,
                });
                bundle_op_batches.push(batch_index);
                drawn_batches = drawn_batches.saturating_add(1);
                vis_i += 1;
                continue;
            }
            if let Some(slots) = self
                .gpu_cull
                .as_ref()
                .and_then(|culler| culler.indirect_slots(batch_index))
            {
                if slots.lod_count > 1
                    && let Some(chain) = batch.lod_chain
                {
                    let mut run_end = vis_i + 1;
                    while run_end < ctx.visible.len() {
                        let next_batch_idx = ctx.visible[run_end].0;
                        if is_depth_prepass
                            && !z_prepass::ZPrepassState::is_batch_eligible(
                                &ctx.batches[next_batch_idx],
                            )
                        {
                            break;
                        }
                        let next_has_slots = self
                            .gpu_cull
                            .as_ref()
                            .and_then(|c| c.indirect_slots(next_batch_idx))
                            .is_some_and(|s| s.lod_count == slots.lod_count);
                        if !next_has_slots
                            || !gpu_cull::lod_batches_mdi_compatible(
                                batch,
                                &ctx.batches[next_batch_idx],
                                false,
                            )
                        {
                            break;
                        }
                        run_end += 1;
                    }
                    for lod in 0..chain.count as usize {
                        let geom = chain.geometries[lod];
                        for &(run_batch_idx, _) in &ctx.visible[vis_i..run_end] {
                            let run_batch = &ctx.batches[run_batch_idx];
                            let run_slots = self
                                .gpu_cull
                                .as_ref()
                                .and_then(|c| c.indirect_slots(run_batch_idx))
                                .expect("run batch has indirect slots");
                            let run_pre_skinned_vertex_offset = self.pre_skinned_vertex_offset(
                                geom,
                                run_batch.skin,
                                run_batch.morph,
                            );
                            let run_bindless =
                                use_bindless_pass && run_batch.bindless_material_slot.is_some();
                            let run_permutation = if is_color_pass {
                                Self::batch_shader_permutation(run_batch)
                            } else {
                                program_shader::ShaderPermutation::Monolithic
                            };
                            push_indirect_op(
                                bundle_ops,
                                bundle_op_batches,
                                IndirectDrawSpec {
                                    batch_index: run_batch_idx,
                                    program: run_batch.material.program,
                                    permutation: run_permutation,
                                    cull_back: run_batch.cull_back,
                                    bindless: run_bindless,
                                    material_slot: if is_depth_prepass || run_bindless {
                                        usize::MAX
                                    } else {
                                        run_batch.material_slot
                                    },
                                    skin: run_batch.skin,
                                    pre_skinned_vertex_offset: run_pre_skinned_vertex_offset,
                                    geometry: geom,
                                    indirect_offset: run_slots.offsets[lod],
                                },
                                |g| self.geometry_buffer_source(g),
                                mdi_active,
                                &mut coalesced_draws,
                            );
                        }
                    }
                    drawn_batches = drawn_batches.saturating_add((run_end - vis_i) as u32);
                    vis_i = run_end;
                    continue;
                }
                push_indirect_op(
                    bundle_ops,
                    bundle_op_batches,
                    IndirectDrawSpec {
                        batch_index,
                        program: batch.material.program,
                        permutation: op_permutation,
                        cull_back: batch.cull_back,
                        bindless: batch_bindless,
                        material_slot: op_material_slot,
                        skin: batch.skin,
                        pre_skinned_vertex_offset,
                        geometry: batch.geometry,
                        indirect_offset: slots.offsets[0],
                    },
                    |g| self.geometry_buffer_source(g),
                    mdi_active,
                    &mut coalesced_draws,
                );
                drawn_batches = drawn_batches.saturating_add(1);
                vis_i += 1;
                continue;
            }
            vis_i += 1;
            let Some(frustum) = ctx.frustum else {
                push_direct(bundle_ops, bundle_op_batches, batch.start..batch.end);
                drawn_batches = drawn_batches.saturating_add(1);
                continue;
            };
            if is_inside
                || batch.world_bounds.is_none()
                || batch.static_instances.is_some()
                || batch.end.saturating_sub(batch.start) <= 1
            {
                push_direct(bundle_ops, bundle_op_batches, batch.start..batch.end);
                drawn_batches = drawn_batches.saturating_add(1);
                continue;
            }
            if self.scene_bvh.query_batch_instances(
                batch_index,
                frustum,
                ctx.instance_world_bounds,
                visible_instances,
            ) {
                let batch_len = batch.end.saturating_sub(batch.start);
                culled_instances = culled_instances
                    .saturating_add(batch_len.saturating_sub(visible_instances.len() as u32));
                if visible_instances.is_empty() {
                    culled_draws = culled_draws.saturating_add(1);
                } else {
                    let mut run_start = visible_instances[0];
                    let mut run_end = run_start + 1;
                    for &idx in &visible_instances[1..] {
                        if idx == run_end {
                            run_end += 1;
                        } else {
                            push_direct(bundle_ops, bundle_op_batches, run_start..run_end);
                            run_start = idx;
                            run_end = idx + 1;
                        }
                    }
                    push_direct(bundle_ops, bundle_op_batches, run_start..run_end);
                    drawn_batches = drawn_batches.saturating_add(1);
                }
            } else {
                let mut run_start: Option<u32> = None;
                let mut drew_any = false;
                let fallback_bounds = (batch.end as usize > ctx.instance_world_bounds.len())
                    .then(|| self.geometry(&batch.geometry).local_bounds);
                for idx in batch.start..batch.end {
                    let (imin, imax) = ctx
                        .instance_world_bounds
                        .get(idx as usize)
                        .copied()
                        .unwrap_or_else(|| {
                            let (lmin, lmax) = fallback_bounds.unwrap();
                            gpu_bounds::transform_aabb(
                                lmin,
                                lmax,
                                ctx.instances[idx as usize].model_mat4(),
                            )
                        });
                    if frustum.intersects_aabb(imin, imax) {
                        if run_start.is_none() {
                            run_start = Some(idx);
                        }
                    } else {
                        culled_instances = culled_instances.saturating_add(1);
                        if let Some(start) = run_start.take() {
                            push_direct(bundle_ops, bundle_op_batches, start..idx);
                            drew_any = true;
                        }
                    }
                }
                if let Some(start) = run_start {
                    push_direct(bundle_ops, bundle_op_batches, start..batch.end);
                    drew_any = true;
                }
                if drew_any {
                    drawn_batches = drawn_batches.saturating_add(1);
                } else {
                    culled_draws = culled_draws.saturating_add(1);
                }
            }
        }
        if matches!(
            ctx.mode,
            CameraOpaquePass::Color | CameraOpaquePass::ColorDepthEqual
        ) && let Some(culler) = self.gpu_cull.as_mut()
        {
            let mut mdi_calls = 0u32;
            let mut mdi_count_calls = 0u32;
            let uses_mdi_count = self.gpu_cull_caps.multi_draw_indirect_count
                && self
                    .device
                    .features()
                    .contains(wgpu::Features::MULTI_DRAW_INDIRECT_COUNT);
            for (op, &bi) in bundle_ops.iter().zip(bundle_op_batches.iter()) {
                if let render_bundle::BundleDrawOp::Indirect { draw_count, .. } = *op {
                    if culler.meshlet_draw_slot(bi).is_some() {
                        if uses_mdi_count {
                            mdi_count_calls = mdi_count_calls.saturating_add(1);
                        }
                    } else if draw_count > 1 {
                        mdi_calls = mdi_calls.saturating_add(1);
                    }
                }
            }
            culler.note_camera_mdi(mdi_calls, coalesced_draws);
            if mdi_count_calls > 0 {
                culler.note_mdi_count_calls(mdi_count_calls);
            }
        }
        if bundle_ops.is_empty() {
            return (drawn_batches, culled_draws, culled_instances);
        }
        let shared_draws = self.count_mega_buffer_draws(bundle_ops);
        self.mega_buffer.record_shared_draws(shared_draws);
        let pre_skinned_draws = Self::count_pre_skinned_draws(bundle_ops);
        self.gpu_pre_skinning
            .record_reused_pass_draws(pre_skinned_draws);
        let pass_sample_count = if matches!(
            ctx.mode,
            CameraOpaquePass::Color
                | CameraOpaquePass::ColorDepthEqual
                | CameraOpaquePass::DepthPrepass
        ) {
            ctx.sample_count
        } else {
            1
        };
        let use_tiled = is_color_pass && self.tiled_lighting_enabled();
        let need_equal = matches!(ctx.mode, CameraOpaquePass::ColorDepthEqual);
        #[cfg(not(target_arch = "wasm32"))]
        if use_bindless_pass {
            let mut bindless_draws = 0u64;
            let mut need_basic = false;
            let mut need_advanced = false;
            for op in bundle_ops.iter() {
                match *op {
                    render_bundle::BundleDrawOp::Direct {
                        bindless: true,
                        permutation,
                        ..
                    } => {
                        bindless_draws += 1;
                        if permutation == program_shader::ShaderPermutation::PbrAdvanced {
                            need_advanced = true;
                        } else {
                            need_basic = true;
                        }
                    }
                    render_bundle::BundleDrawOp::Indirect {
                        bindless: true,
                        permutation,
                        draw_count,
                        ..
                    } => {
                        bindless_draws += u64::from(draw_count);
                        if permutation == program_shader::ShaderPermutation::PbrAdvanced {
                            need_advanced = true;
                        } else {
                            need_basic = true;
                        }
                    }
                    _ => {}
                }
            }
            if bindless_draws > 0 {
                let ready = self.ensure_bindless_material_pass_resources(
                    self.active_accumulation.format(),
                    pass_sample_count,
                    use_tiled,
                    need_equal,
                    need_basic,
                    need_advanced,
                );
                debug_assert!(
                    ready,
                    "bindless material resources must be ready when bindless ops are emitted"
                );
                if ready {
                    self.bindless_textures.record_material_draws(bindless_draws);
                }
            }
        }
        if is_color_pass && self.use_specialized_mesh_permutations() {
            let mut spec_mask = 0u8;
            for op in bundle_ops.iter() {
                let (program, bindless, permutation) = match *op {
                    render_bundle::BundleDrawOp::Direct {
                        program,
                        bindless,
                        permutation,
                        ..
                    }
                    | render_bundle::BundleDrawOp::Indirect {
                        program,
                        bindless,
                        permutation,
                        ..
                    } => (program, bindless, permutation),
                };
                if program.is_none() && !bindless {
                    let bit = match permutation {
                        program_shader::ShaderPermutation::PbrBasic => 1 << 0,
                        program_shader::ShaderPermutation::PbrAdvanced => 1 << 1,
                        program_shader::ShaderPermutation::SplatmapTerrain => 1 << 2,
                        program_shader::ShaderPermutation::Toon => 1 << 3,
                        program_shader::ShaderPermutation::Unlit => 1 << 4,
                        program_shader::ShaderPermutation::Monolithic => 0,
                    };
                    spec_mask |= bit;
                }
            }
            if spec_mask != 0 {
                let perms = [
                    program_shader::ShaderPermutation::PbrBasic,
                    program_shader::ShaderPermutation::PbrAdvanced,
                    program_shader::ShaderPermutation::SplatmapTerrain,
                    program_shader::ShaderPermutation::Toon,
                    program_shader::ShaderPermutation::Unlit,
                ];
                let fmt = self.active_accumulation.format();
                for (bit_idx, perm) in perms.into_iter().enumerate() {
                    if (spec_mask & (1 << bit_idx)) != 0 {
                        self.ensure_specialized_mesh_pipeline(
                            fmt,
                            pass_sample_count,
                            perm,
                            use_tiled,
                            need_equal,
                        );
                    }
                }
            }
        }
        self.ensure_indirect_pipelines_for_camera_ops(ctx.mode, pass_sample_count, bundle_ops);
        // When coalesced multi-draw indirect ops are present (`draw_count > 1`), bypass
        // `OpaqueBundleCache` so `RenderPass::multi_draw_indexed_indirect` executes directly
        // without unrolling into N separate `draw_indexed_indirect` commands inside a bundle.
        let has_coalesced_mdi = mdi_active
            && bundle_ops.iter().any(|op| {
                matches!(
                    op,
                    render_bundle::BundleDrawOp::Indirect { draw_count, .. } if *draw_count > 1
                )
            });
        if self.opaque_bundles.enabled && !has_coalesced_mdi {
            let pass_mode = match ctx.mode {
                CameraOpaquePass::Color => {
                    render_bundle::BundlePassMode::Color(self.active_accumulation)
                }
                CameraOpaquePass::ColorDepthEqual => {
                    render_bundle::BundlePassMode::ColorDepthEqual(self.active_accumulation)
                }
                CameraOpaquePass::DepthPrepass => render_bundle::BundlePassMode::DepthPrepass,
                CameraOpaquePass::SoftDepth => render_bundle::BundlePassMode::SoftDepth,
                CameraOpaquePass::Outline { normals } => {
                    render_bundle::BundlePassMode::Outline { normals }
                }
            };
            let debug_overlay_flags = u8::from(self.grid)
                | (u8::from(self.gizmos) << 1)
                | (u8::from(ctx.has_debug_lines) << 2);
            let header = render_bundle::BundleHeader {
                mode: pass_mode,
                camera_slot: self.active_camera_slot,
                sample_count: pass_sample_count,
                surface_generation: self.surface_generation,
                shadow_group_generation: self.shadow_group_generation,
                tiled_lighting_generation: if matches!(
                    ctx.mode,
                    CameraOpaquePass::Color | CameraOpaquePass::ColorDepthEqual
                ) {
                    self.tiled_lighting_bundle_generation()
                } else {
                    0
                },
                instance_buffer_generation: self.instance_buffer_generation,
                materials_generation: self.materials.generation(),
                bindless_generation: if use_bindless_pass {
                    self.bindless_bundle_generation()
                } else {
                    0
                },
                skin_pool_generation: self.skin_pool_generation,
                gpu_pre_skin_buffer_generation: if pre_skinned_draws > 0 {
                    self.gpu_pre_skinning.deformed_buffer_generation()
                } else {
                    0
                },
                morph_pool_generation: self.morph_pool_generation,
                geometry_generation: self.geometry_generation,
                programs_epoch: self.programs.borrow().epoch,
                instance_set_generation: self.instance_set_generation,
                gpu_cull_generation: self
                    .gpu_cull
                    .as_ref()
                    .map_or(0, gpu_cull::GpuCuller::output_generation),
                light_projection_hash: 0,
                debug_overlay_flags,
            };
            let slot = match self.opaque_bundles.find_hit_or_hash(&header, bundle_ops) {
                Ok(hit) => hit,
                Err(ops_hash) => {
                    let bundle = {
                        let programs = self.programs.borrow();
                        let mut bundle_encoder = self.device.create_render_bundle_encoder(
                            &wgpu::RenderBundleEncoderDescriptor {
                                label: Some("Cached static opaque scene bundle"),
                                color_formats: pass_mode.color_formats(),
                                depth_stencil: pass_mode.depth_stencil(),
                                sample_count: header.sample_count,
                                multiview: None,
                            },
                        );
                        record_opaque_ops_impl!(
                            bundle,
                            bundle_encoder,
                            self,
                            programs,
                            ctx.batches,
                            ctx.mode,
                            pass_sample_count,
                            bundle_ops,
                            bundle_op_batches
                        );
                        bundle_encoder.finish(&wgpu::RenderBundleDescriptor {
                            label: Some("Cached static opaque scene bundle"),
                        })
                    };
                    self.opaque_bundles
                        .insert_with_hash(header, bundle_ops, ops_hash, bundle)
                }
            };
            pass.execute_bundles(std::iter::once(self.opaque_bundles.bundle(slot)));
        } else {
            let programs = self.programs.borrow();
            record_opaque_ops_impl!(
                pass,
                pass,
                self,
                programs,
                ctx.batches,
                ctx.mode,
                pass_sample_count,
                bundle_ops,
                bundle_op_batches
            );
        }
        (drawn_batches, culled_draws, culled_instances)
    }

    /// Transparent and OIT mesh passes bind the same immutable vertex sample,
    /// material and palette. A caller selects only its pipeline and camera.
    fn draw_geometry_batch_range_stateful(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        batch: &Batch,
        state: &mut BatchPassState,
        range: std::ops::Range<u32>,
    ) {
        if range.is_empty() {
            return;
        }
        if state.material_slot != Some(batch.material_slot) {
            pass.set_bind_group(2, &self.materials.binding(batch.material_slot).group, &[]);
            state.material_slot = Some(batch.material_slot);
        }
        let pre_skinned_vertex_offset =
            self.pre_skinned_vertex_offset(batch.geometry, batch.skin, batch.morph);
        let effective_skin = if pre_skinned_vertex_offset.is_some() {
            None
        } else {
            batch.skin
        };
        if state.skin != Some(effective_skin) || state.morph != Some(batch.morph) {
            let skin_offset = effective_skin.map_or(0u32, |i| self.skin_pool.dynamic_offset(i));
            let (morph_table, morph_offset) = match batch.morph {
                Some(b) => (Some(b.table_id), self.morph_gpu.dynamic_offset(b.slot)),
                None => (None, 0u32),
            };
            pass.set_bind_group(
                3,
                self.morph_gpu.bind_group(morph_table),
                &[skin_offset, morph_offset],
            );
            state.skin = Some(effective_skin);
            state.morph = Some(batch.morph);
        }
        if let Some(static_buf) = batch.static_instances.as_ref() {
            let source = InstanceBufferSource::Static(batch.static_buffer_id);
            if state.instance_source != Some(source) {
                pass.set_vertex_buffer(1, static_buf.slice(..));
                state.instance_source = Some(source);
            }
        } else if state.instance_source != Some(InstanceBufferSource::Dynamic) {
            pass.set_vertex_buffer(1, self.instance_buffer.slice(..));
            state.instance_source = Some(InstanceBufferSource::Dynamic);
        }
        let mesh = self.geometry(&batch.geometry);
        let mega_alloc = (pre_skinned_vertex_offset.is_none()
            && !matches!(batch.geometry, Geometry::Morphed(..)))
        .then_some(mesh.mega_alloc)
        .flatten();
        let geom_source = if pre_skinned_vertex_offset.is_some() {
            GeometryBufferSource::PreSkinned(batch.geometry)
        } else if mega_alloc.is_some() {
            GeometryBufferSource::MegaBuffer
        } else {
            GeometryBufferSource::PerMesh(batch.geometry)
        };
        if state.geometry_source != Some(geom_source) {
            match geom_source {
                GeometryBufferSource::PreSkinned(_) => {
                    let deformed = self.gpu_pre_skinning.deformed_buffer().expect(
                        "pre-skinned transparent draw requires initialized deformed buffer",
                    );
                    pass.set_vertex_buffer(0, deformed.slice(..));
                    pass.set_index_buffer(
                        mesh.indices
                            .as_ref()
                            .expect("pre-skinned mesh has index buffer")
                            .slice(..),
                        wgpu::IndexFormat::Uint32,
                    );
                }
                GeometryBufferSource::MegaBuffer => {
                    let (vb, ib) = self
                        .mega_buffer
                        .buffers()
                        .expect("mega-buffer allocation requires initialized GPU buffers");
                    pass.set_vertex_buffer(0, vb.slice(..));
                    pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                }
                GeometryBufferSource::PerMesh(_) => {
                    pass.set_vertex_buffer(0, self.vertex_buffer(&batch.geometry).slice(..));
                    pass.set_index_buffer(
                        mesh.indices
                            .as_ref()
                            .expect("per-mesh fallback has index buffer")
                            .slice(..),
                        wgpu::IndexFormat::Uint32,
                    );
                }
            }
            state.geometry_source = Some(geom_source);
        }
        let (index_start, index_count, base_vertex) =
            if let Some(offset) = pre_skinned_vertex_offset {
                self.gpu_pre_skinning.record_reused_pass_draw();
                (0u32, mesh.count, offset as i32)
            } else if let Some(alloc) = mega_alloc {
                self.mega_buffer.record_shared_draws(1);
                (alloc.index_offset, alloc.index_count, alloc.vertex_offset)
            } else {
                (0u32, mesh.count, 0i32)
            };
        pass.draw_indexed(index_start..index_start + index_count, base_vertex, range);
    }

    fn shadow_camera_group(&self, slot: render_bundle::ShadowBundleSlot) -> &wgpu::BindGroup {
        match slot {
            render_bundle::ShadowBundleSlot::DirectionalCascade0 => self.active_camera_group(),
            render_bundle::ShadowBundleSlot::DirectionalCascade1 => {
                &self
                    .far_shadow_uniforms
                    .as_ref()
                    .expect("far cascade group exists when cascade 1 is encoded")
                    .1
            }
            render_bundle::ShadowBundleSlot::LocalFace(index) => {
                &self.local_shadow_uniforms[index as usize].1
            }
        }
    }

    /// Prepare unified GPU compute frustum culling for all active directional cascades and
    /// local shadow-atlas faces before any shadow render pass opens.
    /// Automatically no-ops on WebGL2 or constrained adapters lacking compute/indirect support.
    pub(super) fn prepare_shadow_gpu_cull(
        &mut self,
        open_encoder: &mut Option<wgpu::CommandEncoder>,
        prior_view_in_encoder: &mut bool,
        request: ShadowGpuCullRequest<'_>,
    ) {
        let ShadowGpuCullRequest {
            batches,
            shadow_cull_frustums,
            shadow_frustum_visible,
            instance_world_bounds,
            dirty_aabb_slots,
            camera_eye,
        } = request;
        let Some(mut culler) = self.gpu_cull.take() else {
            return;
        };
        if *prior_view_in_encoder
            && culler.enabled
            && !shadow_cull_frustums.is_empty()
            && shadow_frustum_visible
                .iter()
                .any(|&(batch_index, is_inside)| {
                    let b = &batches[batch_index];
                    let has_lod = b.lod_chain.is_some();
                    let is_mega = !has_lod
                        && b.skin.is_none()
                        && b.morph.is_none()
                        && self.geometry_buffer_source(b.geometry)
                            == GeometryBufferSource::MegaBuffer;
                    let joined = is_mega && culler.mdi_enabled && culler.join_small_shadows;
                    let min_instances = if joined {
                        1
                    } else {
                        gpu_cull::GPU_CULL_MIN_BATCH_INSTANCES
                    };
                    (!is_inside || has_lod || joined)
                        && !b.blended
                        && b.casts_shadow
                        && b.world_bounds.is_some()
                        && b.end.saturating_sub(b.start) >= min_instances
                })
        {
            self.flush_open_encoder(open_encoder);
            *prior_view_in_encoder = false;
        }
        let encoder = open_encoder.get_or_insert_with(|| {
            self.device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("Scene frame"),
                })
        });
        let mut profiler = std::mem::replace(
            &mut self.gpu_profiler,
            crate::gpu_profiler::GpuProfiler::disabled(),
        );
        culler.prepare_shadow_passes(
            &self.device,
            &self.queue,
            encoder,
            gpu_cull::ShadowCullInput {
                batches,
                shadow_frustums: shadow_cull_frustums,
                visible_shadow: shadow_frustum_visible,
                dynamic: gpu_cull::DynamicInstanceSource {
                    buffer: &self.instance_buffer,
                    generation: self.instance_buffer_generation,
                    data_revision: self.opaque_instance_data_revision,
                    world_bounds: instance_world_bounds,
                    dirty_aabb_slots,
                },
                camera_eye,
            },
            Some(&mut profiler),
            |geometry, skin| self.geometry_draw_range(&geometry, skin),
            |geometry| self.geometry_buffer_source(geometry) == GeometryBufferSource::MegaBuffer,
            |geometry, skin| {
                skin.is_some()
                    && self
                        .pre_skinned_vertex_offset(geometry, skin, None)
                        .is_none()
            },
        );
        self.gpu_profiler = profiler;
        self.gpu_cull = Some(culler);
    }

    /// Record all shadow-casting batches for one pre-queried shadow frustum (directional
    /// cascade or local light face) using GPU compute `draw_indexed_indirect` for large
    /// intersecting batches when supported, CPU `InstanceBvhForest` fallback otherwise, and
    /// cached `wgpu::RenderBundle` execution across all backends (native, WebGPU, WebGL2).
    /// Returns `(culled_draws, culled_instances)` including `work.bvh_culled_*`.
    pub(super) fn draw_shadow_frustum_with_bundle(
        &mut self,
        pass: &mut wgpu::RenderPass<'_>,
        data: ShadowFrustumBundleData<'_>,
        scratch: ShadowBundleScratch<'_>,
    ) -> (u32, u32) {
        let ShadowFrustumBundleData {
            frustum_idx,
            work,
            visible_shadow,
            batches,
            instances,
            instance_world_bounds,
        } = data;
        let ShadowBundleScratch {
            visible_instances,
            bundle_ops,
            bundle_op_batches,
        } = scratch;
        bundle_ops.clear();
        bundle_op_batches.clear();
        let mdi_active = self.gpu_cull_caps.multi_draw_indirect
            && self
                .gpu_cull
                .as_ref()
                .is_some_and(|culler| culler.enabled && culler.mdi_enabled);
        #[cfg(test)]
        let allow_depth_only = !self.force_full_shadow_pipeline;
        #[cfg(not(test))]
        let allow_depth_only = true;
        let mut culled_draws = work.bvh_culled_draws;
        let mut culled_instances = work.bvh_culled_instances;
        let mut coalesced_draws = 0u32;
        let frustum = &work.frustum;
        let frustum_slice = &visible_shadow[work.visible_start..work.visible_end];
        let mut vis_i = 0usize;
        while vis_i < frustum_slice.len() {
            let (batch_index, is_inside) = frustum_slice[vis_i];
            let batch = &batches[batch_index];
            let index_count = self.geometry(&batch.geometry).count;
            let pre_skinned_vertex_offset =
                self.pre_skinned_vertex_offset(batch.geometry, batch.skin, batch.morph);
            let depth_only = allow_depth_only && is_depth_only_shadow_batch(batch);
            let op_material_slot = if depth_only {
                usize::MAX
            } else {
                batch.material_slot
            };
            let push_direct = |ops: &mut Vec<render_bundle::BundleDrawOp>,
                               op_batches: &mut Vec<usize>,
                               range: std::ops::Range<u32>| {
                if range.is_empty() {
                    return;
                }
                ops.push(render_bundle::BundleDrawOp::Direct {
                    program: batch.material.program,
                    permutation: program_shader::ShaderPermutation::Monolithic,
                    cull_back: depth_only,
                    bindless: false,
                    material_slot: op_material_slot,
                    skin: batch.skin,
                    pre_skinned_vertex_offset,
                    morph: batch.morph,
                    static_buf_id: batch.static_buffer_id,
                    geometry: batch.geometry,
                    index_count,
                    first_instance: range.start,
                    instance_count: range.end - range.start,
                });
                op_batches.push(batch_index);
            };
            if let Some(slots) = self
                .gpu_cull
                .as_ref()
                .and_then(|culler| culler.shadow_indirect_slots(frustum_idx, batch_index))
            {
                if slots.lod_count > 1
                    && let Some(chain) = batch.lod_chain
                {
                    let mut run_end = vis_i + 1;
                    while run_end < frustum_slice.len() {
                        let next_batch_idx = frustum_slice[run_end].0;
                        let next_has_slots = self
                            .gpu_cull
                            .as_ref()
                            .and_then(|c| c.shadow_indirect_slots(frustum_idx, next_batch_idx))
                            .is_some_and(|s| s.lod_count == slots.lod_count);
                        if !next_has_slots
                            || !gpu_cull::lod_batches_mdi_compatible(
                                batch,
                                &batches[next_batch_idx],
                                true,
                            )
                        {
                            break;
                        }
                        run_end += 1;
                    }
                    for lod in 0..chain.count as usize {
                        let geom = chain.geometries[lod];
                        for &(run_batch_idx, _) in &frustum_slice[vis_i..run_end] {
                            let run_batch = &batches[run_batch_idx];
                            let run_slots = self
                                .gpu_cull
                                .as_ref()
                                .and_then(|c| c.shadow_indirect_slots(frustum_idx, run_batch_idx))
                                .expect("shadow run batch has indirect slots");
                            let run_pre_skinned_vertex_offset = self.pre_skinned_vertex_offset(
                                geom,
                                run_batch.skin,
                                run_batch.morph,
                            );
                            let run_depth_only =
                                allow_depth_only && is_depth_only_shadow_batch(run_batch);
                            push_indirect_op(
                                bundle_ops,
                                bundle_op_batches,
                                IndirectDrawSpec {
                                    batch_index: run_batch_idx,
                                    program: run_batch.material.program,
                                    permutation: program_shader::ShaderPermutation::Monolithic,
                                    cull_back: run_depth_only,
                                    bindless: false,
                                    material_slot: if run_depth_only {
                                        usize::MAX
                                    } else {
                                        run_batch.material_slot
                                    },
                                    skin: run_batch.skin,
                                    pre_skinned_vertex_offset: run_pre_skinned_vertex_offset,
                                    geometry: geom,
                                    indirect_offset: run_slots.offsets[lod],
                                },
                                |g| self.geometry_buffer_source(g),
                                mdi_active,
                                &mut coalesced_draws,
                            );
                        }
                    }
                    vis_i = run_end;
                    continue;
                }
                push_indirect_op(
                    bundle_ops,
                    bundle_op_batches,
                    IndirectDrawSpec {
                        batch_index,
                        program: batch.material.program,
                        permutation: program_shader::ShaderPermutation::Monolithic,
                        cull_back: depth_only,
                        bindless: false,
                        material_slot: op_material_slot,
                        skin: batch.skin,
                        pre_skinned_vertex_offset,
                        geometry: batch.geometry,
                        indirect_offset: slots.offsets[0],
                    },
                    |g| self.geometry_buffer_source(g),
                    mdi_active,
                    &mut coalesced_draws,
                );
                vis_i += 1;
                continue;
            }
            vis_i += 1;
            if is_inside
                || batch.world_bounds.is_none()
                || batch.static_instances.is_some()
                || batch.end.saturating_sub(batch.start) <= 1
            {
                push_direct(bundle_ops, bundle_op_batches, batch.start..batch.end);
                continue;
            }
            if self.scene_bvh.query_batch_instances(
                batch_index,
                frustum,
                instance_world_bounds,
                visible_instances,
            ) {
                let batch_len = batch.end.saturating_sub(batch.start);
                culled_instances = culled_instances
                    .saturating_add(batch_len.saturating_sub(visible_instances.len() as u32));
                if visible_instances.is_empty() {
                    culled_draws = culled_draws.saturating_add(1);
                } else {
                    let mut run_start = visible_instances[0];
                    let mut run_end = run_start + 1;
                    for &idx in &visible_instances[1..] {
                        if idx == run_end {
                            run_end += 1;
                        } else {
                            push_direct(bundle_ops, bundle_op_batches, run_start..run_end);
                            run_start = idx;
                            run_end = idx + 1;
                        }
                    }
                    push_direct(bundle_ops, bundle_op_batches, run_start..run_end);
                }
            } else {
                let mut run_start: Option<u32> = None;
                let mut drew_any = false;
                let fallback_bounds = (batch.end as usize > instance_world_bounds.len())
                    .then(|| self.geometry(&batch.geometry).local_bounds);
                for idx in batch.start..batch.end {
                    let (imin, imax) = instance_world_bounds
                        .get(idx as usize)
                        .copied()
                        .unwrap_or_else(|| {
                            let (lmin, lmax) = fallback_bounds.unwrap();
                            gpu_bounds::transform_aabb(
                                lmin,
                                lmax,
                                instances[idx as usize].model_mat4(),
                            )
                        });
                    if frustum.intersects_aabb(imin, imax) {
                        if run_start.is_none() {
                            run_start = Some(idx);
                        }
                    } else {
                        culled_instances = culled_instances.saturating_add(1);
                        if let Some(start) = run_start.take() {
                            push_direct(bundle_ops, bundle_op_batches, start..idx);
                            drew_any = true;
                        }
                    }
                }
                if let Some(start) = run_start {
                    push_direct(bundle_ops, bundle_op_batches, start..batch.end);
                    drew_any = true;
                }
                if !drew_any {
                    culled_draws = culled_draws.saturating_add(1);
                }
            }
        }

        if let Some(culler) = self.gpu_cull.as_mut() {
            let mdi_calls = bundle_ops
                .iter()
                .filter(|op| {
                    matches!(
                        op,
                        render_bundle::BundleDrawOp::Indirect { draw_count, .. } if *draw_count > 1
                    )
                })
                .count() as u32;
            if mdi_calls > 0 || coalesced_draws > 0 {
                culler.note_shadow_mdi(mdi_calls, coalesced_draws);
            }
        }
        if bundle_ops.is_empty() {
            return (culled_draws, culled_instances);
        }
        let shared_draws = self.count_mega_buffer_draws(bundle_ops);
        self.mega_buffer.record_shared_draws(shared_draws);
        let pre_skinned_draws = Self::count_pre_skinned_draws(bundle_ops);
        self.gpu_pre_skinning
            .record_reused_pass_draws(pre_skinned_draws);
        let depth_only_draws = Self::count_depth_only_shadow_draws(bundle_ops);
        self.depth_only_shadow_draws = self
            .depth_only_shadow_draws
            .saturating_add(depth_only_draws);

        self.ensure_indirect_pipelines_for_shadow_ops(bundle_ops);
        let has_coalesced_mdi = mdi_active
            && bundle_ops.iter().any(|op| {
                matches!(
                    op,
                    render_bundle::BundleDrawOp::Indirect { draw_count, .. } if *draw_count > 1
                )
            });
        if self.opaque_bundles.enabled && !has_coalesced_mdi {
            let pass_mode = render_bundle::BundlePassMode::Shadow(work.slot);
            let camera_slot = if matches!(
                work.slot,
                render_bundle::ShadowBundleSlot::DirectionalCascade0
            ) {
                self.active_camera_slot
            } else {
                0
            };
            let header = render_bundle::BundleHeader {
                mode: pass_mode,
                camera_slot,
                sample_count: 1,
                surface_generation: self.surface_generation,
                shadow_group_generation: self.shadow_group_generation,
                tiled_lighting_generation: 0,
                instance_buffer_generation: self.instance_buffer_generation,
                materials_generation: self.materials.generation(),
                bindless_generation: 0,
                skin_pool_generation: self.skin_pool_generation,
                gpu_pre_skin_buffer_generation: if pre_skinned_draws > 0 {
                    self.gpu_pre_skinning.deformed_buffer_generation()
                } else {
                    0
                },
                morph_pool_generation: self.morph_pool_generation,
                geometry_generation: self.geometry_generation,
                programs_epoch: self.programs.borrow().epoch,
                instance_set_generation: self.instance_set_generation,
                gpu_cull_generation: self
                    .gpu_cull
                    .as_ref()
                    .map_or(0, gpu_cull::GpuCuller::shadow_output_generation),
                light_projection_hash: render_bundle::hash_mat4(work.projection),
                debug_overlay_flags: 0,
            };
            let slot = match self.opaque_bundles.find_hit_or_hash(&header, bundle_ops) {
                Ok(hit) => hit,
                Err(ops_hash) => {
                    let bundle = {
                        let programs = self.programs.borrow();
                        let mut bundle_encoder = self.device.create_render_bundle_encoder(
                            &wgpu::RenderBundleEncoderDescriptor {
                                label: Some("Cached shadow caster bundle"),
                                color_formats: pass_mode.color_formats(),
                                depth_stencil: pass_mode.depth_stencil(),
                                sample_count: header.sample_count,
                                multiview: None,
                            },
                        );
                        record_shadow_ops_impl!(
                            bundle,
                            bundle_encoder,
                            self,
                            programs,
                            batches,
                            work.slot,
                            bundle_ops,
                            bundle_op_batches
                        );
                        bundle_encoder.finish(&wgpu::RenderBundleDescriptor {
                            label: Some("Cached shadow caster bundle"),
                        })
                    };
                    self.opaque_bundles
                        .insert_with_hash(header, bundle_ops, ops_hash, bundle)
                }
            };
            pass.execute_bundles(std::iter::once(self.opaque_bundles.bundle(slot)));
        } else {
            let programs = self.programs.borrow();
            record_shadow_ops_impl!(
                pass,
                pass,
                self,
                programs,
                batches,
                work.slot,
                bundle_ops,
                bundle_op_batches
            );
        }
        (culled_draws, culled_instances)
    }
    #[inline]
    fn pre_skinned_vertex_offset(
        &self,
        geometry: Geometry,
        skin: Option<usize>,
        morph: Option<crate::morph_gpu::GpuMorphBinding>,
    ) -> Option<u32> {
        if morph.is_some() {
            return None;
        }
        let skin_slot = u32::try_from(skin?).ok()?;
        self.pre_skinned_slices
            .get(&(geometry, skin_slot))
            .map(|slice| slice.vertex_offset)
    }

    fn count_pre_skinned_draws(ops: &[render_bundle::BundleDrawOp]) -> u64 {
        let mut total = 0u64;
        for op in ops {
            match *op {
                render_bundle::BundleDrawOp::Direct {
                    pre_skinned_vertex_offset: Some(_),
                    ..
                } => {
                    total = total.saturating_add(1);
                }
                render_bundle::BundleDrawOp::Indirect {
                    pre_skinned_vertex_offset: Some(_),
                    draw_count,
                    ..
                } => {
                    total = total.saturating_add(u64::from(draw_count));
                }
                _ => {}
            }
        }
        total
    }

    fn count_depth_only_shadow_draws(ops: &[render_bundle::BundleDrawOp]) -> u64 {
        let mut total = 0u64;
        for op in ops {
            match *op {
                render_bundle::BundleDrawOp::Direct {
                    cull_back: true, ..
                } => {
                    total = total.saturating_add(1);
                }
                render_bundle::BundleDrawOp::Indirect {
                    cull_back: true,
                    draw_count,
                    ..
                } => {
                    total = total.saturating_add(u64::from(draw_count));
                }
                _ => {}
            }
        }
        total
    }

    fn geometry_draw_range(&self, geometry: &Geometry, skin: Option<usize>) -> (u32, u32, i32) {
        let mesh = self.geometry(geometry);
        if let Some(offset) = self.pre_skinned_vertex_offset(*geometry, skin, None) {
            (mesh.count, 0, offset as i32)
        } else if !matches!(geometry, Geometry::Morphed(..))
            && let Some(alloc) = mesh.mega_alloc
        {
            (alloc.index_count, alloc.index_offset, alloc.vertex_offset)
        } else {
            (mesh.count, 0, 0)
        }
    }

    #[inline]
    pub(super) fn geometry_buffer_source(&self, geometry: Geometry) -> GeometryBufferSource {
        if !matches!(geometry, Geometry::Morphed(..))
            && self.geometry(&geometry).mega_alloc.is_some()
        {
            GeometryBufferSource::MegaBuffer
        } else {
            GeometryBufferSource::PerMesh(geometry)
        }
    }

    fn count_mega_buffer_draws(&self, ops: &[render_bundle::BundleDrawOp]) -> u64 {
        let mut total = 0u64;
        for op in ops {
            let (geometry, draws) = match *op {
                render_bundle::BundleDrawOp::Direct { geometry, .. } => (geometry, 1u64),
                render_bundle::BundleDrawOp::Indirect {
                    geometry,
                    draw_count,
                    ..
                } => (geometry, u64::from(draw_count)),
            };
            if self.geometry_buffer_source(geometry) == GeometryBufferSource::MegaBuffer {
                total = total.saturating_add(draws);
            }
        }
        total
    }

    fn vertex_buffer(&self, geometry: &Geometry) -> &wgpu::Buffer {
        match geometry {
            Geometry::Morphed(_, _, slot) => &self.morph_pool[*slot as usize].1,
            _ => self
                .geometry(geometry)
                .vertices
                .as_ref()
                .expect("per-mesh fallback has vertex buffer"),
        }
    }
    pub(super) fn geometry(&self, key: &Geometry) -> &Mesh {
        match key {
            Geometry::Procedural(id) => self.procedural_meshes.by_id(*id),
            Geometry::Cube => &self.cube,
            Geometry::Sphere => &self.sphere,
            Geometry::Curved(kind) => &self.curved[*kind as usize],
            Geometry::Terrain(id, tier) => &self.terrain_meshes.by_id(*id)[*tier],
            Geometry::Asset(id, index) | Geometry::Morphed(id, index, _) => {
                &self.assets.by_id(*id).parts[*index]
            }
        }
    }
    pub(super) fn upload_morph(&mut self, slot: usize, vertices: &[Vertex]) -> u32 {
        let data: &[u8] = bytemuck::cast_slice(vertices);
        let needed = data.len();
        if let Some((capacity, buffer, cache)) = self.morph_pool.get_mut(slot)
            && *capacity >= needed
        {
            if cache.write_if_changed(&self.queue, buffer, vertices, false) {
                self.morph_data_revision = self.morph_data_revision.wrapping_add(1);
            }
            return slot as u32;
        }
        let alloc_size = if needed <= 1024 * 1024 {
            needed.next_power_of_two().max(256)
        } else {
            needed
        };
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Reusable actor morph vertices"),
            size: alloc_size as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut cache = UploadCache::default();
        cache.write_if_changed(&self.queue, &buffer, vertices, true);
        if slot < self.morph_pool.len() {
            self.morph_pool[slot] = (alloc_size, buffer, cache);
        } else {
            self.morph_pool.push((alloc_size, buffer, cache));
        }
        self.morph_pool_generation = self.morph_pool_generation.wrapping_add(1);
        self.morph_data_revision = self.morph_data_revision.wrapping_add(1);
        slot as u32
    }
    fn cmp_texture_key(&self, a: TextureKey, b: TextureKey) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        if a == b {
            return Ordering::Equal;
        }
        match (a, b) {
            (TextureKey::External(ia), TextureKey::External(ib)) => {
                self.textures.key_of(ia).cmp(self.textures.key_of(ib))
            }
            (TextureKey::Embedded(ma, pa), TextureKey::Embedded(mb, pb)) => self
                .assets
                .key_of(ma)
                .cmp(self.assets.key_of(mb))
                .then_with(|| pa.cmp(&pb)),
            (TextureKey::View(va), TextureKey::View(vb)) => self.view_textures[va.0 as usize]
                .0
                .cmp(&self.view_textures[vb.0 as usize].0),
            _ => a.cmp(&b),
        }
    }
    pub(super) fn cmp_geometry(&self, a: Geometry, b: Geometry) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        if a == b {
            return Ordering::Equal;
        }
        match (a, b) {
            (Geometry::Asset(ma, pa), Geometry::Asset(mb, pb)) => self
                .assets
                .key_of(ma)
                .cmp(self.assets.key_of(mb))
                .then_with(|| pa.cmp(&pb)),
            (Geometry::Morphed(ma, pa, sa), Geometry::Morphed(mb, pb, sb)) => self
                .assets
                .key_of(ma)
                .cmp(self.assets.key_of(mb))
                .then_with(|| pa.cmp(&pb))
                .then_with(|| sa.cmp(&sb)),
            (Geometry::Terrain(ta, la), Geometry::Terrain(tb, lb)) => self
                .terrain_meshes
                .key_of(ta)
                .cmp(self.terrain_meshes.key_of(tb))
                .then_with(|| la.cmp(&lb)),
            (Geometry::Procedural(pa), Geometry::Procedural(pb)) => self
                .procedural_meshes
                .key_of(pa)
                .cmp(self.procedural_meshes.key_of(pb)),
            _ => a.cmp(&b),
        }
    }
    pub(super) fn cmp_material_key_after_program(
        &self,
        a: &MaterialKey,
        b: &MaterialKey,
    ) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        for (ta, tb) in a.textures.iter().zip(&b.textures) {
            let ord = self.cmp_texture_key(*ta, *tb);
            if ord != Ordering::Equal {
                return ord;
            }
        }
        let ord = a.parameters.cmp(&b.parameters);
        if ord != Ordering::Equal {
            return ord;
        }
        if a.program.is_some() || a.program_parameters[32] != 0 || b.program_parameters[32] != 0 {
            let ord = a.program_parameters.cmp(&b.program_parameters);
            if ord != Ordering::Equal {
                return ord;
            }
        }
        for (ta, tb) in a.program_textures.iter().zip(&b.program_textures) {
            let ord = self.cmp_texture_key(*ta, *tb);
            if ord != Ordering::Equal {
                return ord;
            }
        }
        let ord = a.program_data.cmp(&b.program_data);
        if ord != Ordering::Equal {
            return ord;
        }
        let ord = self.cmp_texture_key(a.environment_texture, b.environment_texture);
        if ord != Ordering::Equal {
            return ord;
        }
        let ord = self.cmp_texture_key(a.lightmap_texture, b.lightmap_texture);
        if ord != Ordering::Equal {
            return ord;
        }
        if a.environment_texture != TextureKey::White || a.lightmap_texture != TextureKey::White {
            let ord = a.environment_parameters.cmp(&b.environment_parameters);
            if ord != Ordering::Equal {
                return ord;
            }
        }
        let ord = a.toon_parameters.cmp(&b.toon_parameters);
        if ord != Ordering::Equal {
            return ord;
        }
        self.cmp_texture_key(a.toon_palette, b.toon_palette)
    }
    pub(super) fn draw_trail_batch<'a>(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        chunk: &trails::Batch<'a>,
        target: TransparentDrawTarget<'_>,
        state: &mut TransparentPassState<'a>,
    ) {
        let TransparentDrawTarget {
            material,
            material_slot,
            soft,
            weighted,
            sample_count,
        } = target;
        let pipeline_key = TransparentPipelineKey::Trail {
            program: material.program,
            dimension: chunk.dimension,
            additive: chunk.additive,
        };
        if state.pipeline != Some(pipeline_key) {
            if let Some(id) = material.program {
                let programs = self.programs.borrow();
                let prog = programs.programs.by_id(id);
                pass.set_pipeline(if let Some(phase) = weighted {
                    prog.surface()
                        .effects_oit
                        .as_ref()
                        .unwrap()
                        .trails
                        .get(phase)
                } else {
                    let effects = &prog.surface_color(self.active_hdr, sample_count).effects;
                    match (chunk.dimension, chunk.additive) {
                        (engine_features::TrailDimension::Xy, false) => &effects.trails_xy,
                        (engine_features::TrailDimension::Xy, true) => &effects.additive_trails_xy,
                        (engine_features::TrailDimension::Billboard, false) => &effects.trails,
                        (engine_features::TrailDimension::Billboard, true) => {
                            &effects.additive_trails
                        }
                    }
                });
            } else {
                pass.set_pipeline(if let Some(phase) = weighted {
                    self.oit.as_ref().unwrap().trails.get(phase)
                } else if sample_count == 4 {
                    let pipelines = self.msaa_scene_pipelines();
                    match (chunk.dimension, chunk.additive) {
                        (engine_features::TrailDimension::Xy, false) => &pipelines.trails_xy,
                        (engine_features::TrailDimension::Xy, true) => {
                            &pipelines.additive_trails_xy
                        }
                        (engine_features::TrailDimension::Billboard, false) => &pipelines.trails,
                        (engine_features::TrailDimension::Billboard, true) => {
                            &pipelines.additive_trails
                        }
                    }
                } else {
                    let pipelines = self.scene_pipelines();
                    match (chunk.dimension, chunk.additive) {
                        (engine_features::TrailDimension::Xy, false) => &pipelines.trails_xy,
                        (engine_features::TrailDimension::Xy, true) => {
                            &pipelines.additive_trails_xy
                        }
                        (engine_features::TrailDimension::Billboard, false) => &pipelines.trails,
                        (engine_features::TrailDimension::Billboard, true) => {
                            &pipelines.additive_trails
                        }
                    }
                });
            }
            state.pipeline = Some(pipeline_key);
        }
        if !state.camera_bound {
            pass.set_bind_group(0, self.active_camera_group(), &[]);
            state.camera_bound = true;
        }
        let tex_key = TransparentGroup1::Texture {
            id: chunk.texture,
            linear: true,
        };
        if state.group1 != Some(tex_key) {
            let texture = chunk.texture.map_or(&self.white_sprite, |id| {
                &self.textures.get(id).unwrap().sprite_linear
            });
            pass.set_bind_group(1, texture, &[]);
            state.group1 = Some(tex_key);
        }
        if state.material_slot != Some(material_slot) {
            pass.set_bind_group(2, &self.materials.binding(material_slot).group, &[]);
            state.material_slot = Some(material_slot);
        }
        if !state.soft_bound {
            pass.set_bind_group(3, soft, &[]);
            state.soft_bound = true;
        }
        if state.vertex0 != Some(TransparentVertex0::Trails) {
            pass.set_vertex_buffer(0, self.trail_buffer.slice(..));
            state.vertex0 = Some(TransparentVertex0::Trails);
        }
        pass.draw(chunk.start..chunk.end, 0..1);
    }
    pub(super) fn draw_transparent_mesh_range<'a>(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        batch: &Batch,
        range: std::ops::Range<u32>,
        weighted: Option<oit::Phase>,
        sample_count: u32,
        state: &mut TransparentPassState<'a>,
    ) {
        if range.is_empty() {
            return;
        }
        if state.pipeline != Some(TransparentPipelineKey::Mesh) {
            state.mesh_state = BatchPassState::default();
            state.pipeline = Some(TransparentPipelineKey::Mesh);
        }
        if !state.camera_bound {
            pass.set_bind_group(0, self.active_camera_group(), &[]);
            state.camera_bound = true;
        }
        if state.group1 != Some(TransparentGroup1::Shadow) {
            pass.set_bind_group(
                1,
                if self.tiled_lighting_enabled() {
                    self.tiled_shadow_group()
                } else {
                    &self.shadow_group
                },
                &[],
            );
            state.group1 = Some(TransparentGroup1::Shadow);
        }
        self.draw_mesh_batch_range_stateful(
            pass,
            batch,
            sample_count,
            weighted,
            &mut state.mesh_state,
            range,
        );
        state.material_slot = state.mesh_state.material_slot;
        state.soft_bound = false;
        state.vertex0 = Some(TransparentVertex0::Mesh);
    }

    pub(super) fn draw_transparent<'a>(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        draw: &TransparentDraw<'a>,
        batches: &[Batch],
        target: TransparentDrawTarget<'_>,
        state: &mut TransparentPassState<'a>,
    ) {
        let TransparentDrawTarget {
            material,
            material_slot,
            soft,
            weighted,
            sample_count,
        } = target;
        match draw {
            TransparentDraw::Trail(batch) => self.draw_trail_batch(pass, batch, target, state),
            TransparentDraw::Mesh(index) => {
                if state.pipeline != Some(TransparentPipelineKey::Mesh) {
                    state.mesh_state = BatchPassState::default();
                    state.pipeline = Some(TransparentPipelineKey::Mesh);
                }
                if !state.camera_bound {
                    pass.set_bind_group(0, self.active_camera_group(), &[]);
                    state.camera_bound = true;
                }
                if state.group1 != Some(TransparentGroup1::Shadow) {
                    pass.set_bind_group(
                        1,
                        if self.tiled_lighting_enabled() {
                            self.tiled_shadow_group()
                        } else {
                            &self.shadow_group
                        },
                        &[],
                    );
                    state.group1 = Some(TransparentGroup1::Shadow);
                }
                self.draw_mesh_batch_stateful(
                    pass,
                    &batches[*index],
                    sample_count,
                    weighted,
                    &mut state.mesh_state,
                );
                state.material_slot = state.mesh_state.material_slot;
                state.soft_bound = false;
                state.vertex0 = Some(TransparentVertex0::Mesh);
            }
            TransparentDraw::Particles(batch) => {
                let pipeline_key = TransparentPipelineKey::Particles {
                    program: material.program,
                    additive: batch.additive,
                };
                if state.pipeline != Some(pipeline_key) {
                    if let Some(id) = material.program {
                        let programs = self.programs.borrow();
                        let prog = programs.programs.by_id(id);
                        pass.set_pipeline(if let Some(phase) = weighted {
                            prog.surface()
                                .effects_oit
                                .as_ref()
                                .unwrap()
                                .particles
                                .get(phase)
                        } else {
                            let color = prog.surface_color(self.active_hdr, sample_count);
                            if batch.additive {
                                &color.effects.additive_particles
                            } else {
                                &color.effects.particles
                            }
                        });
                    } else {
                        pass.set_pipeline(if let Some(phase) = weighted {
                            self.oit.as_ref().unwrap().particles.get(phase)
                        } else if sample_count == 4 {
                            let pipelines = self.msaa_scene_pipelines();
                            if batch.additive {
                                &pipelines.additive_particles
                            } else {
                                &pipelines.particles
                            }
                        } else if batch.additive {
                            &self.scene_pipelines().additive_particles
                        } else {
                            &self.scene_pipelines().particles
                        });
                    }
                    state.pipeline = Some(pipeline_key);
                }
                if !state.camera_bound {
                    pass.set_bind_group(0, self.active_camera_group(), &[]);
                    state.camera_bound = true;
                }
                let tex_key = TransparentGroup1::Texture {
                    id: batch.texture,
                    linear: batch.linear,
                };
                if state.group1 != Some(tex_key) {
                    pass.set_bind_group(1, self.quad_texture(batch), &[]);
                    state.group1 = Some(tex_key);
                }
                if state.material_slot != Some(material_slot) {
                    pass.set_bind_group(2, &self.materials.binding(material_slot).group, &[]);
                    state.material_slot = Some(material_slot);
                }
                if !state.soft_bound {
                    pass.set_bind_group(3, soft, &[]);
                    state.soft_bound = true;
                }
                if state.vertex0 != Some(TransparentVertex0::Particles) {
                    pass.set_vertex_buffer(0, self.particle_buffer.slice(..));
                    state.vertex0 = Some(TransparentVertex0::Particles);
                }
                pass.draw(0..6, batch.start..batch.end);
            }
        }
    }
}
