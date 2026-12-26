//! The project compiler supplies the digest of the observed renderer sources.
//! rustc tracks this value even when file modification times are preserved.
use sha2::{Digest, Sha256};
use std::sync::OnceLock;

const SOURCE_DIGEST: Option<&str> = option_env!("ENGINE_RENDER_SOURCE_DIGEST");

/// Deterministic SHA-256 hex fingerprint of all embedded `engine_render` WGSL shaders,
/// crate version, wgpu version, and optional build-time source stamp.
///
/// Used as part of the persistent disk `wgpu::PipelineCache` key so any shader or
/// renderer update automatically isolates its cache file without stale hits.
pub fn engine_shader_fingerprint() -> &'static str {
    static FINGERPRINT: OnceLock<String> = OnceLock::new();
    FINGERPRINT.get_or_init(|| {
        let mut hasher = Sha256::new();
        hasher.update(b"kiln-engine-shader-fingerprint-v1\0");
        hasher.update(env!("CARGO_PKG_VERSION").as_bytes());
        hasher.update(b"\0wgpu-30.0.1\0");
        if let Some(stamp) = SOURCE_DIGEST {
            hasher.update(stamp.as_bytes());
        }
        for (name, src) in [
            ("arena.wgsl", include_str!("arena.wgsl")),
            ("bloom_compute.wgsl", include_str!("bloom_compute.wgsl")),
            (
                "renderer_program_shader.rs",
                include_str!("renderer_program_shader.rs"),
            ),
            ("compose.wgsl", include_str!("compose.wgsl")),
            ("depth_pack.wgsl", include_str!("depth_pack.wgsl")),
            ("fullscreen.wgsl", include_str!("fullscreen.wgsl")),
            ("gpu_cull.wgsl", include_str!("gpu_cull.wgsl")),
            ("gpu_particles.wgsl", include_str!("gpu_particles.wgsl")),
            ("grass_scatter.wgsl", include_str!("grass_scatter.wgsl")),
            ("hiz_downsample.wgsl", include_str!("hiz_downsample.wgsl")),
            ("ibl_prefilter.wgsl", include_str!("ibl_prefilter.wgsl")),
            ("light_cull.wgsl", include_str!("light_cull.wgsl")),
            ("lut_unpack_3d.wgsl", include_str!("lut_unpack_3d.wgsl")),
            ("mipmap_blit.wgsl", include_str!("mipmap_blit.wgsl")),
            ("oit-output.wgsl", include_str!("oit-output.wgsl")),
            ("oit-resolve.wgsl", include_str!("oit-resolve.wgsl")),
            ("outline.wgsl", include_str!("outline.wgsl")),
            ("outline_prepass.wgsl", include_str!("outline_prepass.wgsl")),
            ("present.wgsl", include_str!("present.wgsl")),
            ("skin_compute.wgsl", include_str!("skin_compute.wgsl")),
            ("sky.wgsl", include_str!("sky.wgsl")),
            ("soft-depth.wgsl", include_str!("soft-depth.wgsl")),
            ("spd_hiz.wgsl", include_str!("spd_hiz.wgsl")),
            ("sprites.wgsl", include_str!("sprites.wgsl")),
            ("ssr_compute.wgsl", include_str!("ssr_compute.wgsl")),
            ("tone.wgsl", include_str!("tone.wgsl")),
            (
                "tone_fxaa_compute.wgsl",
                include_str!("tone_fxaa_compute.wgsl"),
            ),
            ("toon.wgsl", include_str!("toon.wgsl")),
            ("trails.wgsl", include_str!("trails.wgsl")),
            ("uber_post.wgsl", include_str!("uber_post.wgsl")),
            ("ui-overlay.wgsl", include_str!("ui-overlay.wgsl")),
            ("ui-views.wgsl", include_str!("ui-views.wgsl")),
            ("vat_crowd.wgsl", include_str!("vat_crowd.wgsl")),
            ("volumetric_fog.wgsl", include_str!("volumetric_fog.wgsl")),
            ("water.wgsl", include_str!("water.wgsl")),
            ("meshlet_cull.wgsl", include_str!("meshlet_cull.wgsl")),
        ] {
            hasher.update((name.len() as u64).to_le_bytes());
            hasher.update(name.as_bytes());
            hasher.update((src.len() as u64).to_le_bytes());
            hasher.update(src.as_bytes());
        }
        format!("{:x}", hasher.finalize())
    })
}
