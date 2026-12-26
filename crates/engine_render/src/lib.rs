//! Read-only scene rendering behind a one-way crate boundary.
//!
//! Hosts supply sampled presentation data. This crate cannot access their runtime,
//! input routing, application factory, checkpoint store, or simulation stepping.
//! Its source can therefore change independently of simulation compatibility.
#![forbid(unsafe_code)]

pub mod bindless_textures;
pub mod dynamic_resolution;
pub mod gpu_mipmaps;
pub mod gpu_profiler;
pub mod gpu_skinning;
#[path = "renderer_grass.rs"]
pub mod grass;
#[path = "renderer_ibl.rs"]
pub mod ibl;
pub mod material_table;
pub mod mega_buffer;
#[path = "renderer_morph_gpu.rs"]
pub mod morph_gpu;
pub mod parallel;
pub mod shader_cache;
mod source_stamp;
#[path = "renderer_sprite_programs.rs"]
pub(crate) mod sprite_programs;
#[path = "renderer_ssr.rs"]
pub mod ssr;
pub mod tiled_lighting;
#[path = "renderer_vat.rs"]
pub mod vat;
#[path = "renderer_volumetric_fog.rs"]
pub mod volumetric_fog;
#[path = "renderer_water.rs"]
pub mod water;

pub use bindless_textures::{
    BindlessSupport, BindlessTextureStats, BindlessTextureTable, FALLBACK_TEXTURE_SLOT,
    MAX_BINDLESS_TEXTURES, MIN_BINDLESS_TEXTURES, detect_bindless_support,
};
pub use dynamic_resolution::{DynamicResolutionConfig, DynamicResolutionStats};
pub use gpu_mipmaps::{GpuMipmapGenerator, GpuMipmapStats};
pub use gpu_profiler::GpuPassTimings;
pub use gpu_skinning::{
    GpuPreSkinner, GpuPreSkinningStats, GpuSkinVertex, PreSkinnedSlice, SKIN_COMPUTE_WGSL,
    SKIN_VERTEX_STRIDE, SKIN_WORKGROUP_SIZE, SkinDispatchHeader,
};
#[cfg(any(target_arch = "wasm32", feature = "native"))]
pub use grass::GrassRenderer;
pub use grass::{
    GRASS_SCATTER_WGSL, GrassBladeVertex, GrassFrameParams, GrassStats, GrassUniforms,
    build_grass_blade_mesh, compute_grass_grid_dims,
};
pub use material_table::{
    GpuMaterialEntry, GpuMaterialTable, GpuMaterialTableStats, MAX_MATERIAL_TABLE_ENTRIES,
};
pub use mega_buffer::{
    DEFAULT_INDEX_CAPACITY_BYTES, DEFAULT_VERTEX_CAPACITY_BYTES, DEFAULT_VERTEX_STRIDE,
    GeometryMegaBuffer, MegaBufferStats, MegaMeshAllocation, RangeAllocator,
};
pub use morph_gpu::{
    GpuMorphBinding, GpuMorphTable, GpuMorphUniforms, MAX_MORPH_TARGETS, PackedMorphAtlas,
};
pub use shader_cache::{DEFAULT_SHADER_CACHE_CAPACITY, ShaderModuleCache, ShaderModuleCacheStats};
pub use source_stamp::engine_shader_fingerprint;
pub use sprite_programs::{DEFAULT_SPRITE_PIPELINE_CACHE_CAPACITY, SpritePipelineCacheStats};
#[cfg(any(target_arch = "wasm32", feature = "native"))]
pub use ssr::SsrRenderer;
pub use ssr::{SSR_COMPUTE_WGSL, SsrFrameParams, SsrStats, SsrUniforms};
pub use tiled_lighting::{MAX_LIGHTS_PER_TILE, MAX_TILED_LIGHTS, TILE_SIZE, TiledLightingStats};
pub use vat::{
    MAX_VAT_ASSET_BYTES, VAT_ATLAS_BINARY_MAGIC, VAT_ATLAS_BINARY_VERSION, VAT_CROWD_WGSL,
    VAT_DEFAULT_MAX_TEXTURE_DIM, VatAtlasAsset, VatBakedAtlas, VatBaker, VatCameraUniforms,
    VatClipSpec, VatCrowdInstance, VatCrowdPipeline, VatDeformedClip, VatGpuAtlas, VatGpuMesh,
    VatGpuVertex, VatInstanceBuffer, VatMeshVertex, VatPackedClip, VatPrecision, VatVertexFrame,
    decode_vat_atlas_v1, encode_vat_atlas_v1,
};
#[cfg(any(target_arch = "wasm32", feature = "native"))]
pub use volumetric_fog::VolumetricFogRenderer;
pub use volumetric_fog::{
    VOLUMETRIC_FOG_WGSL, VolumetricFogFrameParams, VolumetricFogStats, VolumetricFogUniforms,
};
#[cfg(any(target_arch = "wasm32", feature = "native"))]
pub use water::WaterRenderer;
pub use water::{
    WATER_WGSL, WaterFrameParams, WaterGridVertex, WaterStats, WaterUniforms, build_water_grid_mesh,
};

#[cfg(any(target_arch = "wasm32", feature = "native"))]
mod platform;
#[cfg(any(target_arch = "wasm32", feature = "native"))]
mod renderer;
#[cfg(all(test, not(target_arch = "wasm32"), not(feature = "native")))]
mod renderer_tests;

#[cfg(any(target_arch = "wasm32", feature = "native"))]
pub use platform::{Admission, RenderError};
#[cfg(any(target_arch = "wasm32", feature = "native"))]
pub use renderer::retained_scene::{
    RetainedMobility, RetainedSceneStats, coalesce_dirty_ranges, entity_id_key,
    is_likely_dynamic_role,
};
#[cfg(any(target_arch = "wasm32", feature = "native"))]
pub use renderer::{
    BoneLocalTransform, BoneSocketAttachment, ClipBlendLayer, EvaluatedPose,
    MOLD_Z_UP_TO_KILN_Y_UP, MoldPackAnimBlender, MoldPackBatchCache, MoldPackBoneSockets,
    MoldPackImportedLod, MoldPackLiveActor, MoldPackLiveZone, MoldPackLodSelector, MoldPackLodSet,
    MoldPackPoseEvaluator, MoldPackReloadReport, MoldPackWindParams, MoldPackZoneInstance,
    PipelineCacheAttachment, PipelineCacheStatus, PreparedMesh, PreparedTexture, RenderAssetRefs,
    RenderFrameStats, RenderStatus, ResolvedSocketTransform, SceneRenderer, UiUploadMode,
    UploadProgress, build_moldpack_character_entities, moldpack_skinned_render_entity,
    moldpack_socket_render_entities,
};

#[cfg(target_arch = "wasm32")]
#[cold]
#[inline(never)]
fn error_str(message: &str) -> RenderError {
    wasm_bindgen::JsValue::from_str(message)
}

#[cfg(all(not(target_arch = "wasm32"), feature = "native"))]
#[cold]
#[inline(never)]
fn error_str(message: &str) -> RenderError {
    message.to_owned()
}

#[cfg(target_arch = "wasm32")]
#[cold]
#[inline(never)]
fn error_string(message: String) -> RenderError {
    wasm_bindgen::JsValue::from_str(&message)
}

#[cfg(all(not(target_arch = "wasm32"), feature = "native"))]
#[cold]
#[inline(never)]
fn error_string(message: String) -> RenderError {
    message
}

#[cfg(any(target_arch = "wasm32", feature = "native"))]
#[cold]
#[inline(never)]
fn error_dyn(message: &dyn std::fmt::Display) -> RenderError {
    error_string(message.to_string())
}

#[cfg(any(target_arch = "wasm32", feature = "native"))]
pub(crate) trait IntoRenderError {
    fn into_render_error(self) -> RenderError;
}

#[cfg(any(target_arch = "wasm32", feature = "native"))]
impl IntoRenderError for &str {
    #[cold]
    #[inline(always)]
    fn into_render_error(self) -> RenderError {
        error_str(self)
    }
}

#[cfg(any(target_arch = "wasm32", feature = "native"))]
impl IntoRenderError for String {
    #[cold]
    #[inline(always)]
    fn into_render_error(self) -> RenderError {
        error_string(self)
    }
}

#[cfg(any(target_arch = "wasm32", feature = "native"))]
impl IntoRenderError for &String {
    #[cold]
    #[inline(always)]
    fn into_render_error(self) -> RenderError {
        error_str(self.as_str())
    }
}

#[cfg(any(target_arch = "wasm32", feature = "native"))]
macro_rules! impl_display_render_error {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl IntoRenderError for $ty {
                #[cold]
                #[inline(never)]
                fn into_render_error(self) -> RenderError {
                    error_dyn(&self)
                }
            }
        )+
    };
}

#[cfg(any(target_arch = "wasm32", feature = "native"))]
impl_display_render_error!(
    serde_json::Error,
    wgpu::CreateSurfaceError,
    wgpu::RequestAdapterError,
    wgpu::RequestDeviceError,
    wgpu::BufferAsyncError,
    wgpu::PollError,
    wgpu::MapRangeError,
    image::ImageError,
    std::sync::mpsc::RecvTimeoutError,
);

#[cfg(any(target_arch = "wasm32", feature = "native"))]
#[cold]
#[inline(always)]
fn error<E: IntoRenderError>(message: E) -> RenderError {
    message.into_render_error()
}

#[cfg(all(not(target_arch = "wasm32"), feature = "native"))]
pub use renderer::{
    CapturedFrame, MAX_CAPTURE_PIXELS, MAX_CAPTURE_SIDE, MoldPackCaptureConfig, MoldPackFrameDelta,
    MoldPackVisualCapture, OutlinePrepass, compare_moldpack_captures,
};

#[cfg(feature = "allocation-tracing")]
pub mod allocation_probe;
