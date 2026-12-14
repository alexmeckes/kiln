//! Deterministic single-page packing. No asset writes, source names as identity,
//! rotation, scaling or implicit animation policy.
use image::{ImageEncoder, RgbaImage};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AtlasOptions {
    pub max_size: u32,
    pub padding: u32,
    pub trim: bool,
    pub pixels_per_unit: f32,
}
impl Default for AtlasOptions {
    fn default() -> Self {
        Self {
            max_size: 2048,
            padding: 2,
            trim: true,
            pixels_per_unit: 100.,
        }
    }
}
pub struct AtlasInput {
    pub bytes: Vec<u8>,
    pub pivot: [f32; 2],
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AtlasFrame {
    pub original_size: [u32; 2],
    pub trim_rect: [u32; 4],
    pub pixel_rect: [u32; 4],
    pub uv_rect: [f32; 4],
    pub pivot: [f32; 2],
    pub size: [f32; 2],
}
pub struct PackedAtlas {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub frames: BTreeMap<String, AtlasFrame>,
}
struct Item {
    name: String,
    image: RgbaImage,
    rect: [u32; 4],
    pivot: [f32; 2],
}
pub fn pack(
    inputs: BTreeMap<String, AtlasInput>,
    options: &AtlasOptions,
) -> Result<PackedAtlas, String> {
    if inputs.is_empty()
        || inputs.len() > 256
        || !(1..=2048).contains(&options.max_size)
        || !options.max_size.is_power_of_two()
        || options.padding > 8
        || !options.pixels_per_unit.is_finite()
        || !(0.01..=4096.).contains(&options.pixels_per_unit)
    {
        return Err("Atlas needs1..256 images, power-of-two max_size1..2048, padding0..8 and pixels_per_unit0.01..4096".into());
    }
    if inputs.values().map(|v| v.bytes.len() as u64).sum::<u64>() > 32 * 1024 * 1024 {
        return Err("Atlas sources exceed32MiB encoded".into());
    }
    let mut items = Vec::with_capacity(inputs.len());
    let mut pixels = 0u64;
    for (name, input) in inputs {
        if name.is_empty()
            || name.len() > 96
            || name.chars().any(char::is_control)
            || !input
                .pivot
                .iter()
                .all(|v| v.is_finite() && (0. ..=1.).contains(v))
        {
            return Err("Invalid atlas frame name or normalized pivot".into());
        }
        let (_, image) = crate::texture_inspect::decode_texture(&input.bytes)
            .map_err(|e| format!("{}: {}", name, e.message))?;
        pixels += u64::from(image.width()) * u64::from(image.height());
        if pixels > 16_777_216 {
            return Err("Atlas sources exceed16Mi pixels".into());
        }
        let rect = trim_rect(&image, input.pivot, options.trim);
        if [
            rect[2] as f32 / options.pixels_per_unit,
            rect[3] as f32 / options.pixels_per_unit,
        ]
        .iter()
        .any(|v| !(0.001..=1000.).contains(v))
        {
            return Err("Packed frame world size exceeds0.001..1000".into());
        }
        items.push(Item {
            name,
            image,
            rect,
            pivot: input.pivot,
        });
    }
    items.sort_by(|a, b| {
        b.rect[3]
            .cmp(&a.rect[3])
            .then(b.rect[2].cmp(&a.rect[2]))
            .then(a.name.cmp(&b.name))
    });
    let powers: Vec<_> = (0..=options.max_size.ilog2()).map(|n| 1u32 << n).collect();
    let mut pages: Vec<_> = powers
        .iter()
        .flat_map(|w| powers.iter().map(move |h| (*w, *h)))
        .collect();
    pages.sort_by_key(|(w, h)| (w * h, *w));
    let (width, height, positions) = pages
        .into_iter()
        .find_map(|(w, h)| layout(&items, w, h, options.padding).map(|p| (w, h, p)))
        .ok_or("Frames do not fit one bounded atlas; reduce images or split explicitly")?;
    let mut atlas = RgbaImage::new(width, height);
    let atlas_stride = width as usize * 4;
    let mut frames = BTreeMap::new();
    for (item, (x, y)) in items.into_iter().zip(positions) {
        let [sx, sy, w, h] = item.rect;
        let p = options.padding;
        let src_stride = item.image.width() as usize * 4;
        let src_raw = item.image.as_raw();
        let dst_raw = atlas.as_mut();
        let row_bytes = w as usize * 4;
        // Extrude every edge/corner through the complete padding ring using scanline copies.
        for dy in 0..h + 2 * p {
            let iy = (sy + dy.saturating_sub(p).min(h - 1)) as usize;
            let src_row = iy * src_stride + sx as usize * 4;
            let dst_row = (y + dy) as usize * atlas_stride + x as usize * 4;
            // Left extruded border
            let left_px = &src_raw[src_row..src_row + 4];
            for px in 0..p as usize {
                dst_raw[dst_row + px * 4..dst_row + px * 4 + 4].copy_from_slice(left_px);
            }
            // Interior scanline bulk copy
            let mid_start = dst_row + p as usize * 4;
            dst_raw[mid_start..mid_start + row_bytes]
                .copy_from_slice(&src_raw[src_row..src_row + row_bytes]);
            // Right extruded border
            let right_px = &src_raw[src_row + row_bytes - 4..src_row + row_bytes];
            let right_start = mid_start + row_bytes;
            for px in 0..p as usize {
                dst_raw[right_start + px * 4..right_start + px * 4 + 4].copy_from_slice(right_px);
            }
        }
        let pivot = [
            (item.pivot[0] * item.image.width() as f32 - sx as f32) / w as f32,
            (item.pivot[1] * item.image.height() as f32 - (item.image.height() - sy - h) as f32)
                / h as f32,
        ];
        frames.insert(
            item.name,
            AtlasFrame {
                original_size: [item.image.width(), item.image.height()],
                trim_rect: item.rect,
                pixel_rect: [x + p, y + p, w, h],
                uv_rect: [
                    (x + p) as f32 / width as f32,
                    (y + p) as f32 / height as f32,
                    (x + p + w) as f32 / width as f32,
                    (y + p + h) as f32 / height as f32,
                ],
                pivot: pivot.map(|v| v.clamp(0., 1.)),
                size: [
                    w as f32 / options.pixels_per_unit,
                    h as f32 / options.pixels_per_unit,
                ],
            },
        );
    }
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(
            atlas.as_raw(),
            width,
            height,
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|e| e.to_string())?;
    if png.len() > 16 * 1024 * 1024 {
        return Err("Packed PNG exceeds16MiB".into());
    }
    Ok(PackedAtlas {
        png,
        width,
        height,
        frames,
    })
}
fn layout(items: &[Item], width: u32, height: u32, padding: u32) -> Option<Vec<(u32, u32)>> {
    let (mut x, mut y, mut row) = (0, 0, 0);
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let w = item.rect[2] + 2 * padding;
        let h = item.rect[3] + 2 * padding;
        if w > width || h > height {
            return None;
        }
        if x + w > width {
            x = 0;
            y += row;
            row = 0;
        }
        if y + h > height {
            return None;
        }
        out.push((x, y));
        x += w;
        row = row.max(h);
    }
    Some(out)
}
fn trim_rect(image: &RgbaImage, pivot: [f32; 2], trim: bool) -> [u32; 4] {
    let (w, h) = image.dimensions();
    if !trim {
        return [0, 0, w, h];
    }
    let (mut l, mut t, mut r, mut b) = (w, h, 0, 0);
    let stride = w as usize * 4;
    let raw = image.as_raw();
    for y in 0..h {
        let row = &raw[y as usize * stride..(y as usize + 1) * stride];
        let (pixels, _) = row.as_chunks::<4>();
        for (x, pixel) in pixels.iter().enumerate() {
            if pixel[3] > 0 {
                let x = x as u32;
                l = l.min(x);
                t = t.min(y);
                r = r.max(x + 1);
                b = b.max(y + 1);
            }
        }
    }
    let px = pivot[0] * w as f32;
    let py = (1. - pivot[1]) * h as f32;
    // Keep the authored origin inside the trimmed quad. This avoids unsupported
    // out-of-range pivots and exactly preserves every surviving pixel's position.
    l = l.min((px.floor() as u32).min(w - 1));
    t = t.min((py.floor() as u32).min(h - 1));
    r = r.max((px.ceil() as u32).max(l + 1));
    b = b.max((py.ceil() as u32).max(t + 1));
    [l, t, r - l, b - t]
}

#[cfg(test)]
mod tests {
    use super::*;
    fn png(image: &RgbaImage) -> Vec<u8> {
        let mut bytes = vec![];
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(
                image.as_raw(),
                image.width(),
                image.height(),
                image::ExtendedColorType::Rgba8,
            )
            .unwrap();
        bytes
    }
    fn inputs() -> BTreeMap<String, AtlasInput> {
        let mut a = RgbaImage::new(7, 5);
        a.put_pixel(2, 1, image::Rgba([200, 50, 10, 255]));
        a.put_pixel(3, 2, image::Rgba([10, 200, 30, 128]));
        BTreeMap::from([
            (
                "trimmed".into(),
                AtlasInput {
                    bytes: png(&a),
                    pivot: [0.5, 0.],
                },
            ),
            (
                "solid".into(),
                AtlasInput {
                    bytes: png(&RgbaImage::from_pixel(4, 6, image::Rgba([1, 2, 3, 255]))),
                    pivot: [0.5; 2],
                },
            ),
            (
                "empty".into(),
                AtlasInput {
                    bytes: png(&RgbaImage::new(3, 3)),
                    pivot: [1., 1.],
                },
            ),
        ])
    }
    #[test]
    fn exact_pixels_extrusion_nonoverlap_and_original_origin_survive_packing() {
        let options = AtlasOptions {
            max_size: 32,
            pixels_per_unit: 16.,
            ..Default::default()
        };
        let packed = pack(inputs(), &options).unwrap();
        let image = image::load_from_memory(&packed.png).unwrap().to_rgba8();
        for (name, input) in inputs() {
            let original = image::load_from_memory(&input.bytes).unwrap().to_rgba8();
            let f = &packed.frames[&name];
            let [x, y, w, h] = f.pixel_rect;
            let [sx, sy, _, _] = f.trim_rect;
            for dy in 0..h {
                for dx in 0..w {
                    assert_eq!(
                        image.get_pixel(x + dx, y + dy),
                        original.get_pixel(sx + dx, sy + dy)
                    );
                }
            }
            assert_eq!(image.get_pixel(x - 1, y - 1), image.get_pixel(x, y));
            assert_eq!(
                image.get_pixel(x + w, y + h),
                image.get_pixel(x + w - 1, y + h - 1)
            );
            for (px, py, color) in original.enumerate_pixels() {
                if color[3] == 0 {
                    continue;
                }
                let old = [
                    (px as f32 - input.pivot[0] * original.width() as f32) / 16.,
                    ((original.height() - py) as f32 - input.pivot[1] * original.height() as f32)
                        / 16.,
                ];
                let new = [
                    (px as f32 - sx as f32 - f.pivot[0] * w as f32) / 16.,
                    ((h - (py - sy)) as f32 - f.pivot[1] * h as f32) / 16.,
                ];
                assert_eq!(old, new);
            }
        }
        let frames: Vec<_> = packed.frames.values().collect();
        for (i, a) in frames.iter().enumerate() {
            for b in &frames[i + 1..] {
                let [x, y, w, h] = a.pixel_rect;
                let [xx, yy, ww, hh] = b.pixel_rect;
                assert!(x + w + 4 <= xx || xx + ww + 4 <= x || y + h + 4 <= yy || yy + hh + 4 <= y);
            }
        }
        let again = pack(inputs(), &options).unwrap();
        assert_eq!(packed.png, again.png);
        assert_eq!(packed.frames, again.frames);
        assert!(packed.frames["trimmed"].trim_rect[2] < 7);
    }
    #[test]
    fn explicit_capacity_pivots_and_corrupt_images_fail() {
        assert!(
            pack(
                inputs(),
                &AtlasOptions {
                    max_size: 4,
                    ..Default::default()
                }
            )
            .is_err()
        );
        assert!(
            pack(
                inputs(),
                &AtlasOptions {
                    max_size: 3,
                    ..Default::default()
                }
            )
            .is_err()
        );
        assert!(
            pack(
                inputs(),
                &AtlasOptions {
                    padding: 9,
                    ..Default::default()
                }
            )
            .is_err()
        );
        let mut bad = inputs();
        bad.get_mut("empty").unwrap().pivot = [1.1, 0.];
        assert!(pack(bad, &Default::default()).is_err());
        let mut bad = inputs();
        bad.get_mut("empty").unwrap().bytes.pop();
        assert!(pack(bad, &Default::default()).is_err());
        let packed = pack(
            inputs(),
            &AtlasOptions {
                trim: false,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(packed.frames["trimmed"].trim_rect, [0, 0, 7, 5]);
    }
}
