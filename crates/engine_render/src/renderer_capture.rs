//! Native bounded GPU readback; no surface, window or simulation dependency.
use super::{SceneRenderer, outline};
use crate::{RenderError, error};
use sha2::{Digest, Sha256};
use std::{io::Cursor, sync::mpsc, time::Duration};

pub const MAX_CAPTURE_SIDE: u32 = 2048;
pub const MAX_CAPTURE_PIXELS: u64 = 4_194_304;
#[derive(Clone, Debug)]
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    /// Tightly packed top-left RGBA8, RGB encoded as sRGB.
    pub rgba: Vec<u8>,
}
impl CapturedFrame {
    pub fn pixel_sha256(&self) -> String {
        format!("{:x}", Sha256::digest(&self.rgba))
    }
    pub fn png_bytes(&self) -> Result<Vec<u8>, RenderError> {
        dimensions([self.width, self.height])?;
        if self.rgba.len() != self.width as usize * self.height as usize * 4 {
            return Err(error("Capture RGBA byte length does not match dimensions"));
        }
        let mut output = Cursor::new(Vec::new());
        image::write_buffer_with_format(
            &mut output,
            &self.rgba,
            self.width,
            self.height,
            image::ExtendedColorType::Rgba8,
            image::ImageFormat::Png,
        )
        .map_err(error)?;
        Ok(output.into_inner())
    }
}
pub(super) fn target(device: &wgpu::Device, size: [u32; 2]) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("Headless final display"),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: super::post::DISPLAY_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        })
        .create_view(&Default::default())
}
pub(super) fn dimensions(size: [u32; 2]) -> Result<(), RenderError> {
    if size.iter().any(|v| *v == 0 || *v > MAX_CAPTURE_SIDE)
        || u64::from(size[0]) * u64::from(size[1]) > MAX_CAPTURE_PIXELS
    {
        return Err(error(
            "Offscreen capture dimensions require 1..2048 per side and at most 4,194,304 pixels",
        ));
    }
    Ok(())
}
fn padded_row(width: u32) -> u32 {
    (width * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT
}
fn unpack_rows(bytes: &[u8], size: [u32; 2]) -> Vec<u8> {
    let row = (size[0] * 4) as usize;
    let padded = padded_row(size[0]) as usize;
    let mut rgba = Vec::with_capacity(row * size[1] as usize);
    for source in bytes.chunks_exact(padded).take(size[1] as usize) {
        rgba.extend_from_slice(&source[..row]);
    }
    rgba
}
impl SceneRenderer {
    /// Read the latest headless frame. Rendering and readback never advance a
    /// simulation; callers bind the returned pixels to their own tick/checkpoint.
    pub fn capture_rgba(&self) -> Result<CapturedFrame, RenderError> {
        if let Some(message) = self.lost_message() {
            return Err(error(message));
        }
        let view = self
            .offscreen_output
            .as_ref()
            .ok_or_else(|| error("capture_rgba requires create_native_offscreen"))?;
        if !self.offscreen_ready {
            return Err(error("Draw an admitted scene before capturing"));
        }
        self.read_texture(view.texture(), [self.config.width, self.config.height])
    }
    /// Read the pixel-mode internal display image of the last draw: the primary
    /// target, `(w + 2m) × (h + 2m)` texels with the overscan included, RGB encoded
    /// as sRGB. Before compose, so it shows the unscaled, unshifted internal grid.
    #[doc(hidden)]
    pub fn capture_internal_rgba(&self) -> Result<CapturedFrame, RenderError> {
        if let Some(message) = self.lost_message() {
            return Err(error(message));
        }
        if !self.offscreen_ready {
            return Err(error("Draw an admitted scene before capturing"));
        }
        let cache = self.render_cache.borrow();
        let active = cache
            .prepared
            .iter()
            .find(|entry| entry.key == cache.active_key)
            .ok_or_else(|| error("No drawn render targets to capture"))?;
        if cache.active_config.pixel.is_none() {
            return Err(error("The internal image exists only in pixel mode"));
        }
        self.read_texture(active.primary.tone.texture(), active.primary.size)
    }
    /// Read back the opaque outline prepass of the last draw (packed depth, identities
    /// and, when the scene allocated them, the octahedral normals) with the CPU
    /// reference of the edge tests. Native only.
    #[doc(hidden)]
    pub fn capture_outline_prepass(&self) -> Result<outline::OutlinePrepass, RenderError> {
        if let Some(message) = self.lost_message() {
            return Err(error(message));
        }
        if !self.offscreen_ready {
            return Err(error("Draw an admitted scene before capturing"));
        }
        let cache = self.render_cache.borrow();
        let active = cache
            .prepared
            .iter()
            .find(|entry| entry.key == cache.active_key)
            .ok_or_else(|| error("No drawn render targets to capture"))?;
        let (targets, params, table) = active
            .primary
            .outline
            .as_ref()
            .zip(self.outline_params)
            .zip(self.outline_frame.table())
            .map(|((targets, params), table)| (targets, params, table))
            .ok_or_else(|| error("The last draw has no outline prepass"))?;
        let size = active.primary.size;
        let read =
            |texture: &wgpu::Texture| Ok::<_, RenderError>(self.read_texture(texture, size)?.rgba);
        let depth = read(active.primary.soft_depth.texture())?;
        let ids = read(targets.ids.texture())?;
        let normals = match &targets.normals {
            Some(view) => read(view.texture())?
                .as_chunks::<4>()
                .0
                .iter()
                .map(|texel| [texel[0], texel[1]])
                .collect(),
            None => Vec::new(),
        };
        Ok(outline::OutlinePrepass {
            size,
            depth: depth
                .as_chunks::<4>()
                .0
                .iter()
                .map(|t| u32::from_be_bytes([0, t[0], t[1], t[2]]))
                .collect(),
            ids: ids
                .as_chunks::<4>()
                .0
                .iter()
                .map(|t| u32::from_be_bytes(*t))
                .collect(),
            normals,
            styles: table.to_vec(),
            params,
        })
    }
    fn read_texture(
        &self,
        texture: &wgpu::Texture,
        size: [u32; 2],
    ) -> Result<CapturedFrame, RenderError> {
        dimensions(size)?;
        let row = padded_row(size[0]);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Bounded offscreen RGBA readback"),
            size: u64::from(row) * u64::from(size[1]),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Offscreen texture to CPU"),
            });
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(size[1]),
                },
            },
            wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
        );
        let submission = self.queue.submit([encoder.finish()]);
        let (sender, receiver) = mpsc::sync_channel(1);
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let _ = sender.send(result);
            });
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(submission),
                timeout: Some(Duration::from_secs(10)),
            })
            .map_err(error)?;
        receiver
            .recv_timeout(Duration::from_secs(1))
            .map_err(error)?
            .map_err(error)?;
        let mapped = buffer.slice(..).get_mapped_range().map_err(error)?;
        let rgba = unpack_rows(&mapped, size);
        drop(mapped);
        buffer.unmap();
        if let Some(failure) = self.gpu_failure() {
            return Err(error(failure));
        }
        Ok(CapturedFrame {
            width: size[0],
            height: size[1],
            rgba,
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn odd_width_rows_remove_only_gpu_alignment_padding() {
        let size = [65, 3];
        let stride = padded_row(size[0]) as usize;
        assert_eq!(stride, 512);
        let mut bytes = vec![255; stride * 3];
        for row in 0..3 {
            for col in 0..260 {
                bytes[row * stride + col] = (row + col) as u8;
            }
        }
        let pixels = unpack_rows(&bytes, size);
        assert_eq!(pixels.len(), 780);
        for row in 0..3 {
            assert_eq!(
                &pixels[row * 260..(row + 1) * 260],
                &bytes[row * stride..row * stride + 260]
            );
        }
        assert!(dimensions([0, 10]).is_err());
        assert!(dimensions([2049, 10]).is_err());
        assert!(dimensions([2048, 2048]).is_ok());
    }
}
