//! GPU Vertex Animation Textures (VAT) for high-density instanced animated crowds.
//!
//! Bakes skinned skeletal animation clips into compact 2D `Rgba32Float` or `Rgba16Float`
//! vertex animation textures storing `(pos.xyz, 1.0)` + `(nrm.xyz, 0.0)` per `(vertex, frame)`.
//! A single instanced draw call renders 1,000+ animated skinned characters with smooth
//! inter-frame linear interpolation in the vertex shader — bypassing `MAX_SKIN_BINDINGS = 512`
//! with zero per-instance CPU bone evaluation and full WebGPU + WebGL2 (GLSL ES 300) support.
use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3};
use wgpu::util::DeviceExt;

/// Dedicated WGSL source for GPU VAT instanced crowd rendering.
pub const VAT_CROWD_WGSL: &str = include_str!("vat_crowd.wgsl");

/// Default WebGL2-safe maximum 2D texture dimension for baked VAT atlases.
pub const VAT_DEFAULT_MAX_TEXTURE_DIM: u32 = 2048;

/// Texel precision for a baked Vertex Animation Texture atlas.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VatPrecision {
    /// 32-bit IEEE float RGBA (`16 bytes/texel`, highest accuracy).
    #[default]
    Rgba32Float,
    /// 16-bit IEEE half-float RGBA (`8 bytes/texel`, 50% VRAM savings).
    Rgba16Float,
}

impl VatPrecision {
    #[inline]
    pub fn texture_format(self) -> wgpu::TextureFormat {
        match self {
            Self::Rgba32Float => wgpu::TextureFormat::Rgba32Float,
            Self::Rgba16Float => wgpu::TextureFormat::Rgba16Float,
        }
    }

    #[inline]
    pub fn bytes_per_texel(self) -> u32 {
        match self {
            Self::Rgba32Float => 16,
            Self::Rgba16Float => 8,
        }
    }
}

/// Authoring specification for a single animation clip packed into a [`VatBakedAtlas`].
#[derive(Clone, Debug, PartialEq)]
pub struct VatClipSpec {
    pub name: String,
    pub frame_count: u32,
    pub fps: f32,
    pub looping: bool,
}

/// Resolved clip metadata inside a [`VatBakedAtlas`].
#[derive(Clone, Debug, PartialEq)]
pub struct VatPackedClip {
    pub name: String,
    pub row_offset: u32,
    pub frame_count: u32,
    pub fps: f32,
    pub looping: bool,
}

/// Skinned source vertex consumed by [`VatBaker::bake_from_poses`].
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct VatMeshVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub joints: [u16; 4],
    pub weights: [f32; 4],
}

/// Compact GPU vertex buffer layout (`32 bytes`) for [`VatCrowdPipeline`].
/// Bind-pose position/normal act as reference metadata; deformed poses are fetched by `@builtin(vertex_index)`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct VatGpuVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
}

const _: () = assert!(std::mem::size_of::<VatGpuVertex>() == 32);

impl From<&VatMeshVertex> for VatGpuVertex {
    #[inline]
    fn from(v: &VatMeshVertex) -> Self {
        Self {
            position: v.position,
            normal: v.normal,
            uv: v.uv,
        }
    }
}

/// Per-instance crowd payload (`96 bytes`) streamed into [`VatCrowdPipeline`] for single-draw rendering.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct VatCrowdInstance {
    pub model_matrix: [[f32; 4]; 4],
    pub clip_row_offset: u32,
    pub frame_count: u32,
    pub phase: f32,
    /// `0.0` = seamless looping wrap; `1.0` = clamp at final frame.
    pub loop_mode: f32,
    pub tint: [f32; 4],
}

const _: () = assert!(std::mem::size_of::<VatCrowdInstance>() == 96);

impl VatCrowdInstance {
    #[inline]
    pub fn new(
        model_matrix: Mat4,
        clip_row_offset: u32,
        frame_count: u32,
        phase: f32,
        tint: [f32; 4],
    ) -> Self {
        Self {
            model_matrix: model_matrix.to_cols_array_2d(),
            clip_row_offset,
            frame_count,
            phase,
            loop_mode: 0.0,
            tint,
        }
    }

    #[inline]
    pub fn with_looping(mut self, looping: bool) -> Self {
        self.loop_mode = if looping { 0.0 } else { 1.0 };
        self
    }
}

/// Camera and lighting uniform block (`112 bytes`) bound at `@group(0) @binding(0)` of [`VatCrowdPipeline`].
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct VatCameraUniforms {
    pub view_projection: [[f32; 4]; 4],
    /// `xyz` = normalized directional light vector, `w` = ambient intensity.
    pub light_direction: [f32; 4],
    /// `rgb` = directional light color, `w` = exposure multiplier.
    pub light_color: [f32; 4],
    /// `rgb` = hemisphere ambient color, `w` = debug mode (`0.0` = lit, `1.0` = normal debug).
    pub ambient_color: [f32; 4],
}

const _: () = assert!(std::mem::size_of::<VatCameraUniforms>() == 112);

impl Default for VatCameraUniforms {
    fn default() -> Self {
        Self {
            view_projection: Mat4::IDENTITY.to_cols_array_2d(),
            light_direction: [0.4, 0.85, 0.35, 0.35],
            light_color: [1.0, 0.98, 0.95, 1.0],
            ambient_color: [0.55, 0.62, 0.72, 0.0],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
struct VatAtlasUniforms {
    meta: [u32; 4],
}

/// Pure-Rust IEEE-754 binary32 -> binary16 encoder (round-to-nearest-even, zero dependencies).
#[inline]
pub fn f32_to_f16_bits(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32;
    let mant = bits & 0x007f_ffff;

    if exp == 0xff {
        if mant == 0 {
            return sign | 0x7c00; // Inf
        }
        return sign | 0x7c00 | ((mant >> 13) as u16).max(1); // NaN
    }
    let half_exp = exp - 127 + 15;
    if half_exp >= 31 {
        return sign | 0x7c00; // Overflow -> Inf
    }
    if half_exp <= 0 {
        if half_exp < -10 {
            return sign; // Underflow -> signed zero
        }
        let shifted_mant = (mant | 0x0080_0000) >> (1 - half_exp);
        let round_bit = 1u32 << 12;
        let rounded = if (shifted_mant & round_bit) != 0
            && ((shifted_mant & (round_bit - 1)) != 0 || (shifted_mant & (round_bit << 1)) != 0)
        {
            shifted_mant + round_bit
        } else {
            shifted_mant
        };
        return sign | (rounded >> 13) as u16;
    }
    let round_bit = 1u32 << 12;
    let rounded_mant = if (mant & round_bit) != 0
        && ((mant & (round_bit - 1)) != 0 || (mant & (round_bit << 1)) != 0)
    {
        mant + round_bit
    } else {
        mant
    };
    if (rounded_mant & 0x0080_0000) != 0 {
        let next_exp = half_exp + 1;
        if next_exp >= 31 {
            return sign | 0x7c00;
        }
        return sign | ((next_exp as u16) << 10);
    }
    sign | ((half_exp as u16) << 10) | ((rounded_mant >> 13) as u16)
}

/// Pure-Rust IEEE-754 binary16 -> binary32 decoder.
#[inline]
pub fn f16_bits_to_f32(bits: u16) -> f32 {
    let sign = u32::from(bits & 0x8000) << 16;
    let exp = u32::from((bits >> 10) & 0x1f);
    let mant = u32::from(bits & 0x03ff);
    if exp == 0 {
        if mant == 0 {
            return f32::from_bits(sign);
        }
        let mut m = mant;
        let mut e = -14i32;
        while (m & 0x0400) == 0 {
            m <<= 1;
            e -= 1;
        }
        m &= 0x03ff;
        let f_exp = ((e + 127) as u32) << 23;
        return f32::from_bits(sign | f_exp | (m << 13));
    }
    if exp == 31 {
        let f_mant = if mant == 0 {
            0
        } else {
            (mant << 13) | 0x0040_0000
        };
        return f32::from_bits(sign | 0x7f80_0000 | f_mant);
    }
    let f_exp = (exp + 112) << 23;
    f32::from_bits(sign | f_exp | (mant << 13))
}

/// Deterministic baked Vertex Animation Texture atlas storing 1..N packed clips.
///
/// Layout: each `(frame_row, vertex_index)` stores two RGBA texels:
/// - lane 0: `(pos.x, pos.y, pos.z, 1.0)`
/// - lane 1: `(nrm.x, nrm.y, nrm.z, 0.0)`
///
/// When `vertex_count * 2 <= max_texture_dim`, `rows_per_frame == 1` and each animation frame
/// occupies a single contiguous texture row. Larger meshes wrap cleanly across `rows_per_frame`
/// rows so WebGL2's `2048` texture dimension limit is always respected.
#[derive(Clone, Debug)]
pub struct VatBakedAtlas {
    pub precision: VatPrecision,
    pub vertex_count: u32,
    pub total_frames: u32,
    pub width: u32,
    pub height: u32,
    pub rows_per_frame: u32,
    pub clips: Vec<VatPackedClip>,
    pub texels_f32: Vec<[f32; 4]>,
}

impl VatBakedAtlas {
    pub fn clip(&self, name: &str) -> Option<&VatPackedClip> {
        self.clips.iter().find(|c| c.name == name)
    }

    pub fn gpu_bytes(&self) -> usize {
        self.width as usize * self.height as usize * self.precision.bytes_per_texel() as usize
    }

    /// Encode the atlas texels into packed `Rgba16Float` little-endian bytes (`8 bytes/texel`).
    pub fn encode_rgba16f_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.texels_f32.len() * 8);
        for texel in &self.texels_f32 {
            for &c in texel {
                out.extend_from_slice(&f32_to_f16_bits(c).to_le_bytes());
            }
        }
        out
    }

    #[inline]
    fn load_texel(&self, vertex_index: u32, frame_row: u32, lane: u32) -> [f32; 4] {
        let clamped_row = frame_row.min(self.total_frames.saturating_sub(1));
        let linear_x = vertex_index * 2 + lane;
        let tx = linear_x % self.width;
        let ty = clamped_row * self.rows_per_frame + (linear_x / self.width);
        let raw = self.texels_f32[(ty * self.width + tx) as usize];
        match self.precision {
            VatPrecision::Rgba32Float => raw,
            VatPrecision::Rgba16Float => raw.map(|v| f16_bits_to_f32(f32_to_f16_bits(v))),
        }
    }

    /// Deterministic CPU mirror of `vat_crowd.wgsl::vat_sample_pose` for parity verification,
    /// picking, and bounding-box queries.
    pub fn sample_cpu(
        &self,
        vertex_index: u32,
        clip_row_offset: u32,
        frame_count: u32,
        phase: f32,
        looping: bool,
    ) -> Result<([f32; 3], [f32; 3]), String> {
        if vertex_index >= self.vertex_count {
            return Err("VAT vertex_index out of bounds".into());
        }
        if frame_count == 0 || clip_row_offset.saturating_add(frame_count) > self.total_frames {
            return Err("VAT clip row range out of bounds".into());
        }
        if !phase.is_finite() {
            return Err("VAT animation phase must be finite".into());
        }
        let fc = frame_count.max(1);
        let (f0, f1, alpha) = if fc == 1 {
            (0u32, 0u32, 0.0f32)
        } else if !looping {
            let p = phase.clamp(0.0, 1.0);
            let scaled = p * (fc - 1) as f32;
            let f0 = (scaled.floor() as u32).min(fc - 1);
            let f1 = (f0 + 1).min(fc - 1);
            (f0, f1, scaled - f0 as f32)
        } else {
            let p = phase - phase.floor();
            let scaled = p * fc as f32;
            let f0 = (scaled.floor() as u32) % fc;
            let f1 = (f0 + 1) % fc;
            (f0, f1, scaled - scaled.floor())
        };

        let pos0 = Vec3::from_slice(&self.load_texel(vertex_index, clip_row_offset + f0, 0)[..3]);
        let pos1 = Vec3::from_slice(&self.load_texel(vertex_index, clip_row_offset + f1, 0)[..3]);
        let nrm0 = Vec3::from_slice(&self.load_texel(vertex_index, clip_row_offset + f0, 1)[..3]);
        let nrm1 = Vec3::from_slice(&self.load_texel(vertex_index, clip_row_offset + f1, 1)[..3]);

        let pos = pos0.lerp(pos1, alpha);
        let nrm_mix = nrm0.lerp(nrm1, alpha);
        let nrm_len2 = nrm_mix.dot(nrm_mix);
        let nrm = if nrm_len2 > 1e-12 {
            nrm_mix / nrm_len2.sqrt()
        } else {
            nrm0
        };
        Ok((pos.to_array(), nrm.to_array()))
    }

    /// Upload the baked VAT atlas texture and metadata uniform buffer to the GPU once.
    pub fn upload(&self, device: &wgpu::Device, queue: &wgpu::Queue) -> VatGpuAtlas {
        let format = self.precision.texture_format();
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Baked VAT crowd animation atlas"),
            size: wgpu::Extent3d {
                width: self.width,
                height: self.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let f16_bytes;
        let data: &[u8] = match self.precision {
            VatPrecision::Rgba32Float => bytemuck::cast_slice(&self.texels_f32),
            VatPrecision::Rgba16Float => {
                f16_bytes = self.encode_rgba16f_bytes();
                &f16_bytes
            }
        };
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(self.width * self.precision.bytes_per_texel()),
                rows_per_image: Some(self.height),
            },
            wgpu::Extent3d {
                width: self.width,
                height: self.height,
                depth_or_array_layers: 1,
            },
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let info = VatAtlasUniforms {
            meta: [
                self.vertex_count,
                self.width,
                self.rows_per_frame,
                self.total_frames,
            ],
        };
        let info_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("VAT atlas metadata uniform"),
            contents: bytemuck::bytes_of(&info),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        VatGpuAtlas {
            _texture: texture,
            view,
            info_buffer,
            precision: self.precision,
            width: self.width,
            height: self.height,
            vertex_count: self.vertex_count,
            total_frames: self.total_frames,
            gpu_bytes: self.gpu_bytes(),
        }
    }
}

/// Per-frame pre-deformed `(position, normal)` vertex array baked into a [`VatBakedAtlas`].
pub type VatVertexFrame = Vec<([f32; 3], [f32; 3])>;

/// Clip specification paired with its pre-deformed vertex frames.
pub type VatDeformedClip = (VatClipSpec, Vec<VatVertexFrame>);

/// Deterministic offline/load-time baker converting skeletal poses into a [`VatBakedAtlas`].
pub struct VatBaker;

impl VatBaker {
    /// Bake 1..N skeletal animation clips from per-frame skinning matrices (`joint_world * inv_bind`)
    /// into a deterministic [`VatBakedAtlas`].
    pub fn bake_from_poses(
        vertices: &[VatMeshVertex],
        clips: &[(VatClipSpec, Vec<Vec<Mat4>>)],
        precision: VatPrecision,
        max_texture_dim: u32,
    ) -> Result<VatBakedAtlas, String> {
        if vertices.is_empty() {
            return Err("VAT baking requires at least one vertex".into());
        }
        if clips.is_empty() {
            return Err("VAT baking requires at least one animation clip".into());
        }
        let mut baked_frames: Vec<VatDeformedClip> = Vec::with_capacity(clips.len());

        for (spec, frame_palettes) in clips {
            if spec.frame_count == 0 || frame_palettes.len() != spec.frame_count as usize {
                return Err(format!(
                    "VAT clip '{}' frame_count ({}) must match supplied pose count ({})",
                    spec.name,
                    spec.frame_count,
                    frame_palettes.len()
                ));
            }
            if !spec.fps.is_finite() || spec.fps <= 0.0 {
                return Err(format!(
                    "VAT clip '{}' fps must be finite and positive",
                    spec.name
                ));
            }
            let mut frames = Vec::with_capacity(frame_palettes.len());
            for (frame_idx, palette) in frame_palettes.iter().enumerate() {
                if palette.is_empty() {
                    return Err(format!(
                        "VAT clip '{}' frame {} palette must not be empty",
                        spec.name, frame_idx
                    ));
                }
                for m in palette {
                    if !m.is_finite() {
                        return Err(format!(
                            "VAT clip '{}' frame {} contains non-finite bone matrix",
                            spec.name, frame_idx
                        ));
                    }
                }
                let mut verts_out = Vec::with_capacity(vertices.len());
                for v in vertices {
                    let skin = blend_skin_matrix(v, palette);
                    let p = Vec3::from_array(v.position);
                    let pos = skin.transform_point3(p);
                    if !pos.is_finite() {
                        return Err(format!(
                            "VAT clip '{}' frame {} produced non-finite vertex position",
                            spec.name, frame_idx
                        ));
                    }
                    let nrm = transform_skin_normal(skin, Vec3::from_array(v.normal))?;
                    verts_out.push((pos.to_array(), nrm.to_array()));
                }
                frames.push(verts_out);
            }
            baked_frames.push((spec.clone(), frames));
        }

        Self::bake_from_deformed_frames(
            vertices.len() as u32,
            &baked_frames,
            precision,
            max_texture_dim,
        )
    }

    /// Bake 1..N clips from pre-deformed `(position, normal)` vertex frames into a [`VatBakedAtlas`].
    pub fn bake_from_deformed_frames(
        vertex_count: u32,
        clips: &[VatDeformedClip],
        precision: VatPrecision,
        max_texture_dim: u32,
    ) -> Result<VatBakedAtlas, String> {
        if vertex_count == 0 {
            return Err("VAT baking requires vertex_count >= 1".into());
        }
        if clips.is_empty() {
            return Err("VAT baking requires at least one clip".into());
        }
        if max_texture_dim < 2 {
            return Err("VAT max_texture_dim must be >= 2".into());
        }

        let mut total_frames = 0u32;
        let mut packed_clips = Vec::with_capacity(clips.len());
        for (spec, frames) in clips {
            if spec.frame_count == 0 || frames.len() != spec.frame_count as usize {
                return Err(format!(
                    "VAT clip '{}' frame_count ({}) does not match frames ({})",
                    spec.name,
                    spec.frame_count,
                    frames.len()
                ));
            }
            if !spec.fps.is_finite() || spec.fps <= 0.0 {
                return Err(format!(
                    "VAT clip '{}' fps must be finite and positive",
                    spec.name
                ));
            }
            packed_clips.push(VatPackedClip {
                name: spec.name.clone(),
                row_offset: total_frames,
                frame_count: spec.frame_count,
                fps: spec.fps,
                looping: spec.looping,
            });
            total_frames = total_frames
                .checked_add(spec.frame_count)
                .ok_or_else(|| "VAT total frame count overflow".to_owned())?;
        }

        let texels_per_frame = vertex_count
            .checked_mul(2)
            .ok_or_else(|| "VAT vertex_count * 2 overflow".to_owned())?;
        let even_max = max_texture_dim & !1u32;
        let (width, rows_per_frame) = if texels_per_frame <= even_max {
            (texels_per_frame, 1u32)
        } else {
            (even_max, texels_per_frame.div_ceil(even_max))
        };
        let height = total_frames
            .checked_mul(rows_per_frame)
            .ok_or_else(|| "VAT texture height overflow".to_owned())?;
        if width > max_texture_dim || height > max_texture_dim {
            return Err(format!(
                "VAT atlas dimensions ({width}x{height}) exceed max_texture_dim ({max_texture_dim})"
            ));
        }

        let mut texels_f32 = vec![[0.0f32; 4]; width as usize * height as usize];
        let mut frame_row = 0u32;
        for (spec, frames) in clips {
            for (local_frame, verts) in frames.iter().enumerate() {
                if verts.len() != vertex_count as usize {
                    return Err(format!(
                        "VAT clip '{}' frame {} vertex count ({}) != expected ({vertex_count})",
                        spec.name,
                        local_frame,
                        verts.len()
                    ));
                }
                for (v_idx, &(pos, nrm)) in verts.iter().enumerate() {
                    if !pos[0].is_finite()
                        || !pos[1].is_finite()
                        || !pos[2].is_finite()
                        || !nrm[0].is_finite()
                        || !nrm[1].is_finite()
                        || !nrm[2].is_finite()
                    {
                        return Err(format!(
                            "VAT clip '{}' frame {} vertex {} contains non-finite value",
                            spec.name, local_frame, v_idx
                        ));
                    }
                    let linear_x = (v_idx as u32) * 2;
                    let tx0 = linear_x % width;
                    let ty0 = frame_row * rows_per_frame + (linear_x / width);
                    let tx1 = (linear_x + 1) % width;
                    let ty1 = frame_row * rows_per_frame + ((linear_x + 1) / width);
                    texels_f32[(ty0 * width + tx0) as usize] = [pos[0], pos[1], pos[2], 1.0];
                    texels_f32[(ty1 * width + tx1) as usize] = [nrm[0], nrm[1], nrm[2], 0.0];
                }
                frame_row += 1;
            }
        }

        Ok(VatBakedAtlas {
            precision,
            vertex_count,
            total_frames,
            width,
            height,
            rows_per_frame,
            clips: packed_clips,
            texels_f32,
        })
    }
}

#[inline]
fn blend_skin_matrix(vertex: &VatMeshVertex, palette: &[Mat4]) -> Mat4 {
    let fetch = |j: u16| palette.get(j as usize).copied().unwrap_or(Mat4::IDENTITY);
    fetch(vertex.joints[0]) * vertex.weights[0]
        + fetch(vertex.joints[1]) * vertex.weights[1]
        + fetch(vertex.joints[2]) * vertex.weights[2]
        + fetch(vertex.joints[3]) * vertex.weights[3]
}

#[inline]
fn transform_skin_normal(skin: Mat4, normal: Vec3) -> Result<Vec3, String> {
    let a = skin.x_axis.truncate();
    let b = skin.y_axis.truncate();
    let c = skin.z_axis.truncate();
    let c0 = b.cross(c);
    let c1 = c.cross(a);
    let c2 = a.cross(b);
    let det = a.dot(c0);
    if !det.is_finite() || det.abs() < 1e-12 {
        return Err("VAT skin blend matrix is singular (|det| < 1e-12)".into());
    }
    let transformed = (c0 * normal.x + c1 * normal.y + c2 * normal.z) / det;
    let len2 = transformed.dot(transformed);
    if !len2.is_finite() || len2 < 1e-12 {
        return Err("VAT skin normal collapsed to zero length".into());
    }
    Ok(transformed / len2.sqrt())
}

/// GPU-resident VAT atlas texture and metadata buffer created via [`VatBakedAtlas::upload`].
pub struct VatGpuAtlas {
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    info_buffer: wgpu::Buffer,
    precision: VatPrecision,
    width: u32,
    height: u32,
    vertex_count: u32,
    total_frames: u32,
    gpu_bytes: usize,
}

impl VatGpuAtlas {
    #[inline]
    pub fn view(&self) -> &wgpu::TextureView {
        &self.view
    }

    #[inline]
    pub fn precision(&self) -> VatPrecision {
        self.precision
    }

    #[inline]
    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    #[inline]
    pub fn vertex_count(&self) -> u32 {
        self.vertex_count
    }

    #[inline]
    pub fn total_frames(&self) -> u32 {
        self.total_frames
    }

    #[inline]
    pub fn gpu_bytes(&self) -> usize {
        self.gpu_bytes
    }
}

/// GPU vertex & index buffers for a VAT crowd mesh.
pub struct VatGpuMesh {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    index_count: u32,
    vertex_count: u32,
}

impl VatGpuMesh {
    #[inline]
    pub fn index_count(&self) -> u32 {
        self.index_count
    }

    #[inline]
    pub fn vertex_count(&self) -> u32 {
        self.vertex_count
    }
}

/// GPU instance buffer holding `VatCrowdInstance` entries for single-draw crowd rendering.
pub struct VatInstanceBuffer {
    buffer: wgpu::Buffer,
    capacity: u32,
}

impl VatInstanceBuffer {
    #[inline]
    pub fn capacity(&self) -> u32 {
        self.capacity
    }
}

/// Complete GPU render pipeline for instanced VAT crowds (1,000+ animated characters in 1 draw call).
pub struct VatCrowdPipeline {
    bind_group_layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    shadow_pipeline: Option<wgpu::RenderPipeline>,
    camera_buffer: wgpu::Buffer,
    color_format: wgpu::TextureFormat,
    depth_format: Option<wgpu::TextureFormat>,
}

impl VatCrowdPipeline {
    pub fn new(
        device: &wgpu::Device,
        color_format: wgpu::TextureFormat,
        depth_format: Option<wgpu::TextureFormat>,
    ) -> Self {
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("VAT crowd bind group layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(
                            std::mem::size_of::<VatCameraUniforms>() as u64,
                        ),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(
                            std::mem::size_of::<VatAtlasUniforms>() as u64,
                        ),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("VAT instanced crowd shader"),
            source: wgpu::ShaderSource::Wgsl(VAT_CROWD_WGSL.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("VAT crowd pipeline layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

        let vertex_attrs = wgpu::vertex_attr_array![
            0 => Float32x3,
            1 => Float32x3,
            2 => Float32x2
        ];
        let instance_attrs = wgpu::vertex_attr_array![
            3 => Float32x4,
            4 => Float32x4,
            5 => Float32x4,
            6 => Float32x4,
            7 => Uint32x2,
            8 => Float32x2,
            9 => Float32x4
        ];
        let buffers = [
            Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<VatGpuVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &vertex_attrs,
            }),
            Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<VatCrowdInstance>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &instance_attrs,
            }),
        ];

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("VAT crowd color pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_vat_crowd"),
                compilation_options: Default::default(),
                buffers: &buffers,
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_vat_crowd"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: color_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: depth_format.map(|format| wgpu::DepthStencilState {
                format,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let shadow_pipeline = depth_format.map(|format| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("VAT crowd shadow pipeline"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_vat_crowd_shadow"),
                    compilation_options: Default::default(),
                    buffers: &buffers,
                },
                fragment: None,
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: Default::default(),
                    bias: wgpu::DepthBiasState {
                        constant: 2,
                        slope_scale: 2.0,
                        clamp: 0.0,
                    },
                }),
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        });

        let camera_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("VAT crowd camera uniforms"),
            contents: bytemuck::bytes_of(&VatCameraUniforms::default()),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        Self {
            bind_group_layout,
            pipeline,
            shadow_pipeline,
            camera_buffer,
            color_format,
            depth_format,
        }
    }

    #[inline]
    pub fn color_format(&self) -> wgpu::TextureFormat {
        self.color_format
    }

    #[inline]
    pub fn depth_format(&self) -> Option<wgpu::TextureFormat> {
        self.depth_format
    }

    pub fn create_atlas_bind_group(
        &self,
        device: &wgpu::Device,
        atlas: &VatGpuAtlas,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("VAT crowd atlas bind group"),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.camera_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: atlas.info_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&atlas.view),
                },
            ],
        })
    }

    pub fn upload_mesh(
        &self,
        device: &wgpu::Device,
        vertices: &[VatGpuVertex],
        indices: &[u32],
    ) -> VatGpuMesh {
        let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("VAT crowd mesh vertices"),
            contents: bytemuck::cast_slice(vertices),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("VAT crowd mesh indices"),
            contents: bytemuck::cast_slice(indices),
            usage: wgpu::BufferUsages::INDEX,
        });
        VatGpuMesh {
            vertices: vertex_buffer,
            indices: index_buffer,
            index_count: indices.len() as u32,
            vertex_count: vertices.len() as u32,
        }
    }

    pub fn upload_instances(
        &self,
        device: &wgpu::Device,
        instances: &[VatCrowdInstance],
    ) -> VatInstanceBuffer {
        let capacity = instances.len().max(1) as u32;
        let buffer = if instances.is_empty() {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("VAT crowd instances"),
                size: std::mem::size_of::<VatCrowdInstance>() as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        } else {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("VAT crowd instances"),
                contents: bytemuck::cast_slice(instances),
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            })
        };
        VatInstanceBuffer { buffer, capacity }
    }

    pub fn update_instances(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &mut VatInstanceBuffer,
        instances: &[VatCrowdInstance],
    ) {
        if instances.is_empty() {
            return;
        }
        if instances.len() as u32 > target.capacity {
            *target = self.upload_instances(device, instances);
        } else {
            queue.write_buffer(&target.buffer, 0, bytemuck::cast_slice(instances));
        }
    }

    pub fn update_camera(&self, queue: &wgpu::Queue, camera: &VatCameraUniforms) {
        queue.write_buffer(&self.camera_buffer, 0, bytemuck::bytes_of(camera));
    }

    /// Render `instance_count` animated VAT crowd instances in ONE instanced GPU draw call.
    pub fn draw<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        atlas_bind_group: &'a wgpu::BindGroup,
        mesh: &'a VatGpuMesh,
        instances: &'a VatInstanceBuffer,
        instance_count: u32,
    ) {
        if instance_count == 0 || mesh.index_count == 0 {
            return;
        }
        let count = instance_count.min(instances.capacity);
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, atlas_bind_group, &[]);
        pass.set_vertex_buffer(0, mesh.vertices.slice(..));
        pass.set_vertex_buffer(1, instances.buffer.slice(..));
        pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..mesh.index_count, 0, 0..count);
    }

    /// Render `instance_count` animated VAT crowd instances into a depth-only shadow pass in ONE draw call.
    pub fn draw_shadow<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        atlas_bind_group: &'a wgpu::BindGroup,
        mesh: &'a VatGpuMesh,
        instances: &'a VatInstanceBuffer,
        instance_count: u32,
    ) {
        let Some(shadow_pipeline) = &self.shadow_pipeline else {
            return;
        };
        if instance_count == 0 || mesh.index_count == 0 {
            return;
        }
        let count = instance_count.min(instances.capacity);
        pass.set_pipeline(shadow_pipeline);
        pass.set_bind_group(0, atlas_bind_group, &[]);
        pass.set_vertex_buffer(0, mesh.vertices.slice(..));
        pass.set_vertex_buffer(1, instances.buffer.slice(..));
        pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..mesh.index_count, 0, 0..count);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_skinned_quad() -> (Vec<VatMeshVertex>, Vec<u32>) {
        let vertices = vec![
            VatMeshVertex {
                position: [-0.4, 0.0, 0.0],
                normal: [0.0, 0.0, 1.0],
                uv: [0.0, 0.0],
                joints: [0, 0, 0, 0],
                weights: [1.0, 0.0, 0.0, 0.0],
            },
            VatMeshVertex {
                position: [0.4, 0.0, 0.0],
                normal: [0.0, 0.0, 1.0],
                uv: [1.0, 0.0],
                joints: [0, 0, 0, 0],
                weights: [1.0, 0.0, 0.0, 0.0],
            },
            VatMeshVertex {
                position: [0.4, 1.2, 0.0],
                normal: [0.0, 0.0, 1.0],
                uv: [1.0, 1.0],
                joints: [0, 1, 0, 0],
                weights: [0.25, 0.75, 0.0, 0.0],
            },
            VatMeshVertex {
                position: [-0.4, 1.2, 0.0],
                normal: [0.0, 0.0, 1.0],
                uv: [0.0, 1.0],
                joints: [0, 1, 0, 0],
                weights: [0.25, 0.75, 0.0, 0.0],
            },
        ];
        let indices = vec![0, 1, 2, 0, 2, 3];
        (vertices, indices)
    }

    fn make_wave_clip(name: &str, frames: u32, amplitude: f32) -> (VatClipSpec, Vec<Vec<Mat4>>) {
        let mut poses = Vec::with_capacity(frames as usize);
        for f in 0..frames {
            let phase = (f as f32 / frames as f32) * std::f32::consts::TAU;
            let root = Mat4::IDENTITY;
            let upper = Mat4::from_translation(Vec3::new(
                phase.sin() * amplitude,
                (phase * 2.0).cos() * 0.15 * amplitude,
                0.0,
            )) * Mat4::from_rotation_z(phase.sin() * 0.35 * amplitude);
            poses.push(vec![root, upper]);
        }
        (
            VatClipSpec {
                name: name.to_owned(),
                frame_count: frames,
                fps: 30.0,
                looping: true,
            },
            poses,
        )
    }

    #[test]
    fn vat_crowd_wgsl_translates_cleanly_to_wgsl_and_webgl2_glsl_es_300() {
        let module = naga::front::wgsl::parse_str(VAT_CROWD_WGSL)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(VAT_CROWD_WGSL)));
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .expect("vat_crowd.wgsl must validate cleanly");

        let mut translated = 0usize;
        for entry in &module.entry_points {
            let mut out = String::new();
            let options = naga::back::glsl::Options {
                version: naga::back::glsl::Version::Embedded {
                    version: 300,
                    is_webgl: true,
                },
                writer_flags: naga::back::glsl::WriterFlags::ADJUST_COORDINATE_SPACE,
                binding_map: Default::default(),
                zero_initialize_workgroup_memory: true,
            };
            let pipeline = naga::back::glsl::PipelineOptions {
                shader_stage: entry.stage,
                entry_point: entry.name.clone(),
                multiview: None,
            };
            let mut writer = naga::back::glsl::Writer::new(
                &mut out,
                &module,
                &info,
                &options,
                &pipeline,
                naga::proc::BoundsCheckPolicies::default(),
            )
            .expect("GLSL ES 300 writer init for vat_crowd.wgsl");
            writer
                .write()
                .expect("GLSL ES 300 translation for vat_crowd.wgsl");
            assert!(
                out.contains("#version 300 es"),
                "expected GLSL ES 300 header for {}",
                entry.name
            );
            if entry.stage == naga::ShaderStage::Vertex {
                assert!(
                    out.contains("texelFetch"),
                    "expected vertex texelFetch in GLSL ES 300 for {}",
                    entry.name
                );
            }
            translated += 1;
        }
        assert_eq!(
            translated, 3,
            "expected vs_vat_crowd, vs_vat_crowd_shadow, fs_vat_crowd"
        );
    }

    #[test]
    fn vat_baker_deterministic_multi_clip_packing_and_f16_roundtrip() {
        let (verts, _) = sample_skinned_quad();
        let clips = vec![
            make_wave_clip("idle", 8, 0.25),
            make_wave_clip("run", 12, 0.8),
        ];
        let atlas_a =
            VatBaker::bake_from_poses(&verts, &clips, VatPrecision::Rgba32Float, 2048).unwrap();
        let atlas_b =
            VatBaker::bake_from_poses(&verts, &clips, VatPrecision::Rgba32Float, 2048).unwrap();
        assert_eq!(atlas_a.width, 8);
        assert_eq!(atlas_a.height, 20);
        assert_eq!(atlas_a.rows_per_frame, 1);
        assert_eq!(atlas_a.clips.len(), 2);
        assert_eq!(atlas_a.clip("idle").unwrap().row_offset, 0);
        assert_eq!(atlas_a.clip("run").unwrap().row_offset, 8);
        assert_eq!(atlas_a.texels_f32.len(), atlas_b.texels_f32.len());
        for (a, b) in atlas_a.texels_f32.iter().zip(&atlas_b.texels_f32) {
            assert_eq!(a.map(f32::to_bits), b.map(f32::to_bits));
        }

        // Verify exact inter-frame linear interpolation at midpoint between frame 0 and frame 1:
        let (p0, _) = atlas_a.sample_cpu(2, 8, 12, 0.0, true).unwrap();
        let (p1, _) = atlas_a.sample_cpu(2, 8, 12, 1.0 / 12.0, true).unwrap();
        let (pm, nm) = atlas_a.sample_cpu(2, 8, 12, 0.5 / 12.0, true).unwrap();
        for axis in 0..3 {
            let expected = 0.5 * (p0[axis] + p1[axis]);
            assert!((pm[axis] - expected).abs() < 1e-6);
        }
        let nlen = (nm[0] * nm[0] + nm[1] * nm[1] + nm[2] * nm[2]).sqrt();
        assert!((nlen - 1.0).abs() < 1e-5);

        // Verify Rgba16Float precision round-trip stays within half-float tolerance (< 2e-3).
        let atlas_f16 =
            VatBaker::bake_from_poses(&verts, &clips, VatPrecision::Rgba16Float, 2048).unwrap();
        assert_eq!(atlas_f16.gpu_bytes(), atlas_a.gpu_bytes() / 2);
        let (pm16, nm16) = atlas_f16.sample_cpu(2, 8, 12, 0.5 / 12.0, true).unwrap();
        for axis in 0..3 {
            assert!((pm16[axis] - pm[axis]).abs() < 2e-3);
            assert!((nm16[axis] - nm[axis]).abs() < 2e-3);
        }
    }

    #[test]
    fn vat_baker_wraps_large_meshes_within_webgl2_max_dimension() {
        let vertex_count = 1_500usize;
        let verts: Vec<VatMeshVertex> = (0..vertex_count)
            .map(|i| VatMeshVertex {
                position: [(i % 32) as f32 * 0.1, (i / 32) as f32 * 0.1, 0.0],
                normal: [0.0, 0.0, 1.0],
                uv: [0.0, 0.0],
                joints: [0, 0, 0, 0],
                weights: [1.0, 0.0, 0.0, 0.0],
            })
            .collect();
        let clips = vec![(
            VatClipSpec {
                name: "walk".into(),
                frame_count: 4,
                fps: 24.0,
                looping: true,
            },
            vec![
                vec![Mat4::from_translation(Vec3::new(0.0, 0.0, 0.0))],
                vec![Mat4::from_translation(Vec3::new(0.0, 1.0, 0.0))],
                vec![Mat4::from_translation(Vec3::new(0.0, 2.0, 0.0))],
                vec![Mat4::from_translation(Vec3::new(0.0, 1.0, 0.0))],
            ],
        )];
        let atlas =
            VatBaker::bake_from_poses(&verts, &clips, VatPrecision::Rgba32Float, 2048).unwrap();
        assert_eq!(atlas.width, 2048);
        assert_eq!(atlas.rows_per_frame, 2);
        assert_eq!(atlas.height, 8);
        let (pos, nrm) = atlas.sample_cpu(1499, 0, 4, 0.5, true).unwrap();
        let expected_y = verts[1499].position[1] + 2.0;
        assert!((pos[1] - expected_y).abs() < 1e-5);
        assert!((nrm[2] - 1.0).abs() < 1e-5);
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "native"))]
    mod gpu_tests {
        use super::*;

        fn headless_device_and_queue() -> (wgpu::Device, wgpu::Queue) {
            let instance =
                wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
            let adapter =
                pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::LowPower,
                    compatible_surface: None,
                    force_fallback_adapter: false,
                    apply_limit_buckets: false,
                }))
                .or_else(|_| {
                    pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                        power_preference: wgpu::PowerPreference::LowPower,
                        compatible_surface: None,
                        force_fallback_adapter: true,
                        apply_limit_buckets: false,
                    }))
                })
                .expect("native hardware or software adapter required for VAT GPU tests");
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("VAT headless test device"),
                required_features: wgpu::Features::empty(),
                required_limits:
                    wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits()),
                ..Default::default()
            }))
            .expect("request_device for VAT headless tests")
        }

        struct VatTestDraw<'a> {
            pipeline: &'a VatCrowdPipeline,
            atlas_bg: &'a wgpu::BindGroup,
            mesh: &'a VatGpuMesh,
            instances: &'a VatInstanceBuffer,
            instance_count: u32,
            size: [u32; 2],
        }

        fn render_and_readback_rgba8(
            device: &wgpu::Device,
            queue: &wgpu::Queue,
            draw: VatTestDraw<'_>,
        ) -> Vec<u8> {
            let [width, height] = draw.size;
            let color_tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("VAT test color target"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("VAT test depth target"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Depth24Plus,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            let color_view = color_tex.create_view(&wgpu::TextureViewDescriptor::default());
            let depth_view = depth_tex.create_view(&wgpu::TextureViewDescriptor::default());

            let bytes_per_row = (width * 4).div_ceil(256) * 256;
            let readback = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("VAT test readback"),
                size: (bytes_per_row * height) as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });

            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("VAT test encoder"),
            });
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("VAT crowd render pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &color_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                // Single instanced draw call for the entire crowd!
                draw.pipeline.draw(
                    &mut pass,
                    draw.atlas_bg,
                    draw.mesh,
                    draw.instances,
                    draw.instance_count,
                );
            }
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &color_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &readback,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(bytes_per_row),
                        rows_per_image: Some(height),
                    },
                },
                wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
            );
            queue.submit(std::iter::once(encoder.finish()));

            let slice = readback.slice(..);
            let (tx, rx) = std::sync::mpsc::channel();
            slice.map_async(wgpu::MapMode::Read, move |res| {
                let _ = tx.send(res);
            });
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
            rx.recv().unwrap().unwrap();
            let mapped = slice.get_mapped_range().unwrap();
            let mut pixels = Vec::with_capacity((width * height * 4) as usize);
            for y in 0..height as usize {
                let start = y * bytes_per_row as usize;
                pixels.extend_from_slice(&mapped[start..start + (width * 4) as usize]);
            }
            drop(mapped);
            readback.unmap();
            pixels
        }

        #[test]
        fn vat_crowd_renders_1024_animated_instances_in_single_draw_call_across_phases() {
            let (device, queue) = headless_device_and_queue();
            let (verts, indices) = sample_skinned_quad();
            let clips = vec![
                make_wave_clip("idle", 8, 0.35),
                make_wave_clip("run", 12, 0.9),
            ];
            let atlas =
                VatBaker::bake_from_poses(&verts, &clips, VatPrecision::Rgba32Float, 2048).unwrap();
            let gpu_atlas = atlas.upload(&device, &queue);
            let pipeline = VatCrowdPipeline::new(
                &device,
                wgpu::TextureFormat::Rgba8Unorm,
                Some(wgpu::TextureFormat::Depth24Plus),
            );
            let atlas_bg = pipeline.create_atlas_bind_group(&device, &gpu_atlas);
            let gpu_verts: Vec<VatGpuVertex> = verts.iter().map(VatGpuVertex::from).collect();
            let gpu_mesh = pipeline.upload_mesh(&device, &gpu_verts, &indices);

            let view = Mat4::look_at_rh(
                Vec3::new(0.0, 22.0, 42.0),
                Vec3::new(0.0, 0.5, 0.0),
                Vec3::Y,
            );
            let proj = Mat4::perspective_rh(0.85, 1.0, 0.5, 200.0);
            pipeline.update_camera(
                &queue,
                &VatCameraUniforms {
                    view_projection: (proj * view).to_cols_array_2d(),
                    light_direction: [0.35, 0.85, 0.4, 0.35],
                    light_color: [1.0, 0.96, 0.9, 1.0],
                    ambient_color: [0.5, 0.55, 0.65, 0.0],
                },
            );

            // 32 x 32 = 1,024 animated crowd instances (2x MAX_SKIN_BINDINGS = 512!) in 1 draw call.
            const CROWD_COUNT: usize = 1024;
            let build_crowd = |phase_offset: f32| -> Vec<VatCrowdInstance> {
                let idle = atlas.clip("idle").unwrap();
                let run = atlas.clip("run").unwrap();
                (0..CROWD_COUNT)
                    .map(|i| {
                        let gx = (i % 32) as f32 - 15.5;
                        let gz = (i / 32) as f32 - 15.5;
                        let model = Mat4::from_translation(Vec3::new(gx * 1.4, 0.0, gz * 1.4));
                        let clip = if i % 2 == 0 { idle } else { run };
                        let phase = ((i as f32 * 0.03125) + phase_offset).fract();
                        let tint = [
                            0.4 + 0.6 * ((i % 7) as f32 / 6.0),
                            0.35 + 0.55 * (((i / 7) % 5) as f32 / 4.0),
                            0.3 + 0.6 * (((i / 35) % 4) as f32 / 3.0),
                            1.0,
                        ];
                        VatCrowdInstance::new(model, clip.row_offset, clip.frame_count, phase, tint)
                    })
                    .collect()
            };

            let instances_t0 = build_crowd(0.0);
            let mut instance_buf = pipeline.upload_instances(&device, &instances_t0);
            let frame0 = render_and_readback_rgba8(
                &device,
                &queue,
                VatTestDraw {
                    pipeline: &pipeline,
                    atlas_bg: &atlas_bg,
                    mesh: &gpu_mesh,
                    instances: &instance_buf,
                    instance_count: CROWD_COUNT as u32,
                    size: [128, 128],
                },
            );
            let lit_pixels_0 = frame0
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|px| px[0] > 8 || px[1] > 8 || px[2] > 8)
                .count();
            assert!(
                lit_pixels_0 > 1_500,
                "expected substantial rendered crowd pixels for 1,024 instances, got {lit_pixels_0}"
            );

            // Advance crowd animation phase and re-render in 1 draw call; pixels must animate.
            let instances_t1 = build_crowd(0.37);
            pipeline.update_instances(&device, &queue, &mut instance_buf, &instances_t1);
            let frame1 = render_and_readback_rgba8(
                &device,
                &queue,
                VatTestDraw {
                    pipeline: &pipeline,
                    atlas_bg: &atlas_bg,
                    mesh: &gpu_mesh,
                    instances: &instance_buf,
                    instance_count: CROWD_COUNT as u32,
                    size: [128, 128],
                },
            );
            let changed_pixels = frame0
                .as_chunks::<4>()
                .0
                .iter()
                .zip(frame1.as_chunks::<4>().0.iter())
                .filter(|(a, b)| a != b)
                .count();
            assert!(
                changed_pixels > 200,
                "expected visible animation across phases, only {changed_pixels} pixels changed"
            );
        }

        #[test]
        fn vat_gpu_vertex_position_and_normal_reconstruction_matches_cpu_reference() {
            let (device, queue) = headless_device_and_queue();
            // Fullscreen-filling quad whose deformed position and normal are verified directly via
            // normal-debug mode (`ambient_color.w = 1.0`) and screen-space coverage.
            let vertices = vec![
                VatMeshVertex {
                    position: [-0.5, -0.5, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    uv: [0.0, 0.0],
                    joints: [0, 0, 0, 0],
                    weights: [1.0, 0.0, 0.0, 0.0],
                },
                VatMeshVertex {
                    position: [0.5, -0.5, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    uv: [1.0, 0.0],
                    joints: [0, 0, 0, 0],
                    weights: [1.0, 0.0, 0.0, 0.0],
                },
                VatMeshVertex {
                    position: [0.5, 0.5, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    uv: [1.0, 1.0],
                    joints: [0, 0, 0, 0],
                    weights: [1.0, 0.0, 0.0, 0.0],
                },
                VatMeshVertex {
                    position: [-0.5, 0.5, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    uv: [0.0, 1.0],
                    joints: [0, 0, 0, 0],
                    weights: [1.0, 0.0, 0.0, 0.0],
                },
            ];
            let indices = vec![0, 1, 2, 0, 2, 3];
            // Frame 0: shifted left (-0.4), rotated -30 deg around Y.
            // Frame 1: shifted right (+0.4), rotated +30 deg around Y.
            let pose0 =
                Mat4::from_translation(Vec3::new(-0.4, 0.0, 0.0)) * Mat4::from_rotation_y(-0.5);
            let pose1 =
                Mat4::from_translation(Vec3::new(0.4, 0.0, 0.0)) * Mat4::from_rotation_y(0.5);
            let clips = vec![(
                VatClipSpec {
                    name: "sweep".into(),
                    frame_count: 2,
                    fps: 30.0,
                    looping: false,
                },
                vec![vec![pose0], vec![pose1]],
            )];
            let atlas =
                VatBaker::bake_from_poses(&vertices, &clips, VatPrecision::Rgba32Float, 2048)
                    .unwrap();
            let gpu_atlas = atlas.upload(&device, &queue);
            let pipeline = VatCrowdPipeline::new(
                &device,
                wgpu::TextureFormat::Rgba8Unorm,
                Some(wgpu::TextureFormat::Depth24Plus),
            );
            let atlas_bg = pipeline.create_atlas_bind_group(&device, &gpu_atlas);
            let gpu_verts: Vec<VatGpuVertex> = vertices.iter().map(VatGpuVertex::from).collect();
            let gpu_mesh = pipeline.upload_mesh(&device, &gpu_verts, &indices);

            // Orthographic camera mapping [-1, 1] x [-1, 1] directly to the 64x64 viewport.
            let ortho = Mat4::orthographic_rh(-1.0, 1.0, -1.0, 1.0, -5.0, 5.0);
            pipeline.update_camera(
                &queue,
                &VatCameraUniforms {
                    view_projection: ortho.to_cols_array_2d(),
                    light_direction: [0.0, 0.0, 1.0, 0.0],
                    light_color: [1.0, 1.0, 1.0, 1.0],
                    // Mode 1.0 encodes reconstructed world normal directly as `n * 0.5 + 0.5`!
                    ambient_color: [0.0, 0.0, 0.0, 1.0],
                },
            );

            // Test exact interpolated pose at phase = 0.25 (non-looping -> alpha = 0.25 between frame 0 and 1).
            let phase = 0.25f32;
            let inst = [
                VatCrowdInstance::new(Mat4::IDENTITY, 0, 2, phase, [1.0; 4]).with_looping(false)
            ];
            let instance_buf = pipeline.upload_instances(&device, &inst);
            let pixels = render_and_readback_rgba8(
                &device,
                &queue,
                VatTestDraw {
                    pipeline: &pipeline,
                    atlas_bg: &atlas_bg,
                    mesh: &gpu_mesh,
                    instances: &instance_buf,
                    instance_count: 1,
                    size: [64, 64],
                },
            );

            // Compute exact CPU-reconstructed center position and normal from `sample_cpu`:
            let mut cpu_center = Vec3::ZERO;
            let mut cpu_normal = Vec3::ZERO;
            for v in 0..4u32 {
                let (p, n) = atlas.sample_cpu(v, 0, 2, phase, false).unwrap();
                cpu_center += Vec3::from_array(p) * 0.25;
                cpu_normal += Vec3::from_array(n) * 0.25;
            }
            cpu_normal = cpu_normal.normalize();

            // Sample the pixel at the CPU-predicted projected screen center of the deformed quad:
            let px_x = (((cpu_center.x + 1.0) * 0.5) * 64.0)
                .floor()
                .clamp(0.0, 63.0) as usize;
            let px_y = (((1.0 - cpu_center.y) * 0.5) * 64.0)
                .floor()
                .clamp(0.0, 63.0) as usize;
            let idx = (px_y * 64 + px_x) * 4;
            let got_nrm = Vec3::new(
                pixels[idx] as f32 / 255.0 * 2.0 - 1.0,
                pixels[idx + 1] as f32 / 255.0 * 2.0 - 1.0,
                pixels[idx + 2] as f32 / 255.0 * 2.0 - 1.0,
            );
            assert!(
                got_nrm.distance(cpu_normal) < 0.025,
                "GPU reconstructed normal {:?} diverged from CPU sample_cpu normal {:?}",
                got_nrm,
                cpu_normal
            );

            // Verify centroid of rendered quad pixels matches CPU-reconstructed quad center X!
            let mut sum_x = 0.0f32;
            let mut count = 0u32;
            for y in 0..64 {
                for x in 0..64 {
                    let i = (y * 64 + x) * 4;
                    if pixels[i + 3] > 0 {
                        sum_x += ((x as f32 + 0.5) / 64.0) * 2.0 - 1.0;
                        count += 1;
                    }
                }
            }
            assert!(
                count > 400,
                "expected deformed quad coverage, got {count} px"
            );
            let gpu_centroid_x = sum_x / count as f32;
            assert!(
                (gpu_centroid_x - cpu_center.x).abs() < 0.04,
                "GPU deformed quad centroid X ({gpu_centroid_x}) diverged from CPU sample_cpu ({})",
                cpu_center.x
            );
        }
    }
}
