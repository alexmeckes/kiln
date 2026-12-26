//! Opt-in opaque depth pre-pass and `CompareFunction::Equal` opaque color pipelines
//! for hardware early-Z overdraw elimination on primary views.
use super::pipelines::VertexPipelinePair;
use super::post::Accumulation;
use super::{Batch, Instance, StaticVertex, Vertex};

fn vertex_buffer_layouts<'a>(
    vertex_stride: u64,
    vertex_attributes: &'a [wgpu::VertexAttribute; 6],
    instance_attributes: &'a [wgpu::VertexAttribute; 6],
) -> [Option<wgpu::VertexBufferLayout<'a>>; 2] {
    [
        Some(wgpu::VertexBufferLayout {
            array_stride: vertex_stride,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: vertex_attributes,
        }),
        Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Instance>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: instance_attributes,
        }),
    ]
}

fn build_depth_only_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    sample_count: u32,
    pipeline_cache: Option<&wgpu::PipelineCache>,
) -> VertexPipelinePair {
    let build = |compact_vertex: bool| {
        let (stride, vertex_attributes, entry_point) = if compact_vertex {
            (
                std::mem::size_of::<StaticVertex>() as u64,
                &super::pipelines::COMPACT_VERTEX_ATTRIBUTES,
                "_engine_vertex_main_static",
            )
        } else {
            (
                std::mem::size_of::<Vertex>() as u64,
                &super::pipelines::FULL_VERTEX_ATTRIBUTES,
                "_engine_vertex_main",
            )
        };
        let instance_attributes = super::pipelines::INSTANCE_ATTRIBUTES;
        let buffers = vertex_buffer_layouts(stride, vertex_attributes, &instance_attributes);
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Opaque Z-prepass depth-only pipeline"),
            layout: Some(layout),
            vertex: wgpu::VertexState {
                module: shader,
                entry_point: Some(entry_point),
                compilation_options: Default::default(),
                buffers: &buffers,
            },
            fragment: None,
            primitive: wgpu::PrimitiveState {
                cull_mode: Some(wgpu::Face::Back),
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth24Plus,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: sample_count,
                ..Default::default()
            },
            multiview_mask: None,
            cache: pipeline_cache,
        })
    };
    VertexPipelinePair {
        full: build(false),
        compact: build(true),
    }
}

fn build_equal_color_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    sample_count: u32,
    label: &'static str,
    pipeline_cache: Option<&wgpu::PipelineCache>,
) -> VertexPipelinePair {
    let build = |compact_vertex: bool| {
        let (stride, vertex_attributes, entry_point) = if compact_vertex {
            (
                std::mem::size_of::<StaticVertex>() as u64,
                &super::pipelines::COMPACT_VERTEX_ATTRIBUTES,
                "_engine_vertex_main_static",
            )
        } else {
            (
                std::mem::size_of::<Vertex>() as u64,
                &super::pipelines::FULL_VERTEX_ATTRIBUTES,
                "_engine_vertex_main",
            )
        };
        let instance_attributes = super::pipelines::INSTANCE_ATTRIBUTES;
        let buffers = vertex_buffer_layouts(stride, vertex_attributes, &instance_attributes);
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(layout),
            vertex: wgpu::VertexState {
                module: shader,
                entry_point: Some(entry_point),
                compilation_options: Default::default(),
                buffers: &buffers,
            },
            fragment: Some(wgpu::FragmentState {
                module: shader,
                entry_point: Some("_engine_fragment_opaque"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                cull_mode: Some(wgpu::Face::Back),
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth24Plus,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Equal),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: sample_count,
                ..Default::default()
            },
            multiview_mask: None,
            cache: pipeline_cache,
        })
    };
    VertexPipelinePair {
        full: build(false),
        compact: build(true),
    }
}

/// Lazily allocated Z-prepass state and pipeline variants owned by `SceneRenderer`.
#[derive(Default)]
pub(super) struct ZPrepassState {
    pub(super) enabled: bool,
    pub(super) draws: u64,
    pub(super) frames: u64,
    depth_pipeline_layout: Option<wgpu::PipelineLayout>,
    depth_1x: Option<VertexPipelinePair>,
    depth_4x: Option<VertexPipelinePair>,
    color_equal_ldr_1x: Option<VertexPipelinePair>,
    color_equal_hdr_1x: Option<VertexPipelinePair>,
    color_equal_ldr_4x: Option<VertexPipelinePair>,
    color_equal_hdr_4x: Option<VertexPipelinePair>,
    color_equal_tiled_layout: Option<wgpu::PipelineLayout>,
    color_equal_tiled_ldr_1x: Option<VertexPipelinePair>,
    color_equal_tiled_hdr_1x: Option<VertexPipelinePair>,
    color_equal_tiled_ldr_4x: Option<VertexPipelinePair>,
    color_equal_tiled_hdr_4x: Option<VertexPipelinePair>,
}

pub(super) struct ZPrepassDepthInputs<'a> {
    pub(super) device: &'a wgpu::Device,
    pub(super) shader: &'a wgpu::ShaderModule,
    pub(super) camera_layout: &'a wgpu::BindGroupLayout,
    pub(super) skin_layout: &'a wgpu::BindGroupLayout,
    pub(super) pipeline_cache: Option<&'a wgpu::PipelineCache>,
}

pub(super) struct ZPrepassTiledInputs<'a> {
    pub(super) device: &'a wgpu::Device,
    pub(super) shader_cache: &'a mut crate::shader_cache::ShaderModuleCache,
    pub(super) camera_layout: &'a wgpu::BindGroupLayout,
    pub(super) tiled_shadow_layout: &'a wgpu::BindGroupLayout,
    pub(super) material_layout: &'a wgpu::BindGroupLayout,
    pub(super) skin_layout: &'a wgpu::BindGroupLayout,
    pub(super) pipeline_cache: Option<&'a wgpu::PipelineCache>,
}

impl ZPrepassState {
    /// Returns `true` when `batch` is a solid, single-sided, non-cutout, non-LOD-fading,
    /// default-shader opaque batch that can run through the fragment-less depth-only pre-pass
    /// and subsequent `CompareFunction::Equal` opaque color pass without discard divergence.
    #[inline]
    pub(super) fn is_batch_eligible(batch: &Batch) -> bool {
        !batch.blended && batch.cull_back && batch.material.program.is_none()
    }

    /// Lazily compile the fragment-less depth-only pre-pass pipeline for `sample_count`.
    /// Returns the number of newly compiled pipelines.
    pub(super) fn ensure_depth_pipeline(
        &mut self,
        inputs: ZPrepassDepthInputs<'_>,
        sample_count: u32,
    ) -> u32 {
        let depth_layout = self.depth_pipeline_layout.get_or_insert_with(|| {
            inputs
                .device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("Opaque Z-prepass depth-only pipeline layout"),
                    bind_group_layouts: &[
                        Some(inputs.camera_layout),
                        None,
                        None,
                        Some(inputs.skin_layout),
                    ],
                    immediate_size: 0,
                })
        });
        let depth_slot = if sample_count == 4 {
            &mut self.depth_4x
        } else {
            &mut self.depth_1x
        };
        if depth_slot.is_none() {
            *depth_slot = Some(build_depth_only_pipeline(
                inputs.device,
                inputs.shader,
                depth_layout,
                sample_count,
                inputs.pipeline_cache,
            ));
            1
        } else {
            0
        }
    }

    /// Lazily compile the non-tiled `CompareFunction::Equal` opaque color pipeline for
    /// `(accumulation, sample_count)`. Returns the number of newly compiled pipelines.
    pub(super) fn ensure_color_equal_pipeline(
        &mut self,
        device: &wgpu::Device,
        shader: &wgpu::ShaderModule,
        material_pipeline_layout: &wgpu::PipelineLayout,
        accumulation: Accumulation,
        sample_count: u32,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> u32 {
        let format = accumulation.format();
        let color_slot = match (accumulation, sample_count == 4) {
            (Accumulation::Rgba16Float, false) => &mut self.color_equal_hdr_1x,
            (Accumulation::Rgba16Float, true) => &mut self.color_equal_hdr_4x,
            (_, false) => &mut self.color_equal_ldr_1x,
            (_, true) => &mut self.color_equal_ldr_4x,
        };
        if color_slot.is_none() {
            *color_slot = Some(build_equal_color_pipeline(
                device,
                shader,
                material_pipeline_layout,
                format,
                sample_count,
                "Opaque Z-prepass equal-depth color pipeline",
                pipeline_cache,
            ));
            1
        } else {
            0
        }
    }

    /// Lazily compile the Tiled Forward+ `CompareFunction::Equal` opaque color pipeline for
    /// `(accumulation, sample_count)` so Z-prepass and Tiled Forward+ compose simultaneously.
    /// Returns the number of newly compiled pipelines.
    pub(super) fn ensure_color_equal_tiled_pipeline(
        &mut self,
        inputs: ZPrepassTiledInputs<'_>,
        accumulation: Accumulation,
        sample_count: u32,
    ) -> u32 {
        let format = accumulation.format();
        let has_pipeline = match (accumulation, sample_count == 4) {
            (Accumulation::Rgba16Float, false) => self.color_equal_tiled_hdr_1x.is_some(),
            (Accumulation::Rgba16Float, true) => self.color_equal_tiled_hdr_4x.is_some(),
            (_, false) => self.color_equal_tiled_ldr_1x.is_some(),
            (_, true) => self.color_equal_tiled_ldr_4x.is_some(),
        };
        if has_pipeline {
            return 0;
        }
        let tiled_layout = self.color_equal_tiled_layout.get_or_insert_with(|| {
            inputs
                .device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("Opaque Z-prepass tiled equal-depth pipeline layout"),
                    bind_group_layouts: &[
                        Some(inputs.camera_layout),
                        Some(inputs.tiled_shadow_layout),
                        Some(inputs.material_layout),
                        Some(inputs.skin_layout),
                    ],
                    immediate_size: 0,
                })
        });
        let default_program = super::program_shader::default_program();
        let mesh_wgsl = super::program_shader::mesh_tiled(&default_program);
        let shader = inputs.shader_cache.get_or_compile(
            inputs.device,
            Some("Tiled Forward+ PBR scene"),
            &mesh_wgsl,
        );
        let built = build_equal_color_pipeline(
            inputs.device,
            &shader,
            tiled_layout,
            format,
            sample_count,
            "Opaque Z-prepass equal-depth tiled color pipeline",
            inputs.pipeline_cache,
        );
        match (accumulation, sample_count == 4) {
            (Accumulation::Rgba16Float, false) => self.color_equal_tiled_hdr_1x = Some(built),
            (Accumulation::Rgba16Float, true) => self.color_equal_tiled_hdr_4x = Some(built),
            (_, false) => self.color_equal_tiled_ldr_1x = Some(built),
            (_, true) => self.color_equal_tiled_ldr_4x = Some(built),
        }
        1
    }

    #[inline]
    pub(super) fn depth_pipeline(
        &self,
        sample_count: u32,
        compact_vertex: bool,
    ) -> &wgpu::RenderPipeline {
        if sample_count == 4 {
            self.depth_4x
                .as_ref()
                .expect("Z-prepass 4x depth pipeline initialized before drawing")
                .get(compact_vertex)
        } else {
            self.depth_1x
                .as_ref()
                .expect("Z-prepass 1x depth pipeline initialized before drawing")
                .get(compact_vertex)
        }
    }

    #[inline]
    pub(super) fn color_equal_pipeline(
        &self,
        accumulation: Accumulation,
        sample_count: u32,
        compact_vertex: bool,
    ) -> &wgpu::RenderPipeline {
        match (accumulation, sample_count == 4) {
            (Accumulation::Rgba16Float, false) => self
                .color_equal_hdr_1x
                .as_ref()
                .expect("Z-prepass 1x HDR color-equal pipeline initialized before drawing"),
            (Accumulation::Rgba16Float, true) => self
                .color_equal_hdr_4x
                .as_ref()
                .expect("Z-prepass 4x HDR color-equal pipeline initialized before drawing"),
            (_, false) => self
                .color_equal_ldr_1x
                .as_ref()
                .expect("Z-prepass 1x LDR color-equal pipeline initialized before drawing"),
            (_, true) => self
                .color_equal_ldr_4x
                .as_ref()
                .expect("Z-prepass 4x LDR color-equal pipeline initialized before drawing"),
        }
        .get(compact_vertex)
    }

    #[inline]
    pub(super) fn color_equal_tiled_pipeline(
        &self,
        accumulation: Accumulation,
        sample_count: u32,
        compact_vertex: bool,
    ) -> &wgpu::RenderPipeline {
        match (accumulation, sample_count == 4) {
            (Accumulation::Rgba16Float, false) => self
                .color_equal_tiled_hdr_1x
                .as_ref()
                .expect("Z-prepass 1x HDR tiled color-equal pipeline initialized before drawing"),
            (Accumulation::Rgba16Float, true) => self
                .color_equal_tiled_hdr_4x
                .as_ref()
                .expect("Z-prepass 4x HDR tiled color-equal pipeline initialized before drawing"),
            (_, false) => self
                .color_equal_tiled_ldr_1x
                .as_ref()
                .expect("Z-prepass 1x LDR tiled color-equal pipeline initialized before drawing"),
            (_, true) => self
                .color_equal_tiled_ldr_4x
                .as_ref()
                .expect("Z-prepass 4x LDR tiled color-equal pipeline initialized before drawing"),
        }
        .get(compact_vertex)
    }
}
