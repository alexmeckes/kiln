//! Bounded, deterministic pixel-centre font preparation. No project writes.
use image::{ImageEncoder, Rgba, RgbaImage};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use ttf_parser::OutlineBuilder;

pub struct PreparedBitmapFont {
    pub png: Vec<u8>,
    pub component: Value,
    pub warnings: Vec<Value>,
}
#[derive(Clone, Copy)]
struct OutlineEdge {
    a: [f32; 2],
    b: [f32; 2],
    dx: f32,
    dy: f32,
}
#[derive(Clone, Copy)]
struct ActiveEdge {
    ax: f32,
    dy: f32,
    lhs: f32,
    upward: bool,
}
#[derive(Default)]
struct Outline {
    contours: Vec<Vec<[f32; 2]>>,
    edges: Vec<OutlineEdge>,
    current: [f32; 2],
}
impl Outline {
    fn clear(&mut self) {
        self.contours.clear();
        self.edges.clear();
        self.current = [0., 0.];
    }
    fn point(&mut self, p: [f32; 2]) {
        self.contours.last_mut().unwrap().push(p);
        self.current = p;
    }
    fn point_count(&self) -> usize {
        self.contours.iter().map(Vec::len).sum()
    }
    fn build_edges(&mut self) {
        self.edges.clear();
        for contour in &self.contours {
            if contour.len() < 2 {
                continue;
            }
            for i in 0..contour.len() {
                let a = contour[i];
                let b = contour[(i + 1) % contour.len()];
                if a[1] != b[1] {
                    self.edges.push(OutlineEdge {
                        a,
                        b,
                        dx: b[0] - a[0],
                        dy: b[1] - a[1],
                    });
                }
            }
        }
    }
    fn active_edges_for_y(&self, y: f32, out: &mut Vec<ActiveEdge>) {
        out.clear();
        for edge in &self.edges {
            if edge.a[1] <= y && edge.b[1] > y {
                out.push(ActiveEdge {
                    ax: edge.a[0],
                    dy: edge.dy,
                    lhs: edge.dx * (y - edge.a[1]),
                    upward: true,
                });
            } else if edge.a[1] > y && edge.b[1] <= y {
                out.push(ActiveEdge {
                    ax: edge.a[0],
                    dy: edge.dy,
                    lhs: edge.dx * (y - edge.a[1]),
                    upward: false,
                });
            }
        }
    }
}
#[inline]
fn contains_active(edges: &[ActiveEdge], x: f32) -> bool {
    let mut winding = 0i32;
    for edge in edges {
        let cross = edge.lhs - (x - edge.ax) * edge.dy;
        if edge.upward {
            if cross > 0. {
                winding += 1;
            }
        } else if cross < 0. {
            winding -= 1;
        }
    }
    winding != 0
}
impl OutlineBuilder for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.contours.push(vec![[x, y]]);
        self.current = [x, y];
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.point([x, y]);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let a = self.current;
        for i in 1..=32 {
            let t = i as f32 / 32.;
            let u = 1. - t;
            self.point([
                u * u * a[0] + 2. * u * t * x1 + t * t * x,
                u * u * a[1] + 2. * u * t * y1 + t * t * y,
            ]);
        }
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let a = self.current;
        for i in 1..=32 {
            let t = i as f32 / 32.;
            let u = 1. - t;
            self.point([
                u * u * u * a[0] + 3. * u * u * t * x1 + 3. * u * t * t * x2 + t * t * t * x,
                u * u * u * a[1] + 3. * u * u * t * y1 + 3. * u * t * t * y2 + t * t * t * y,
            ]);
        }
    }
    fn close(&mut self) {}
}
/// Rasterize outlines without hinting. Warnings compare binary coverage with a
/// fixed 4x4 area sample; they never imply a non-pixel font is grid-perfect.
pub fn prepare(
    bytes: &[u8],
    pixel_size: u16,
    chars: &str,
    license: &str,
) -> Result<PreparedBitmapFont, String> {
    if bytes.len() > 2 * 1024 * 1024
        || !(1..=128).contains(&pixel_size)
        || license.trim().is_empty()
        || license.len() > 65536
    {
        return Err(
            "Font requires <=2MiB bytes, pixel size 1..128 and nonempty <=64KiB license".into(),
        );
    }
    let face = ttf_parser::Face::parse(bytes, 0).map_err(|e| format!("Invalid font: {e:?}"))?;
    let chars: BTreeSet<char> = chars
        .chars()
        .filter(|c| !c.is_control())
        .chain(['?'])
        .collect();
    if chars.len() > 1024 {
        return Err("At most 1024 glyphs".into());
    }
    let scale = f32::from(pixel_size) / f32::from(face.units_per_em());
    let baseline = (f32::from(face.ascender()) * scale).ceil().clamp(0., 256.) as u16;
    let line_height = ((f32::from(face.ascender()) - f32::from(face.descender())
        + f32::from(face.line_gap()))
        * scale)
        .ceil()
        .clamp(1., 256.) as u16;
    let mut atlas = RgbaImage::new(2048, 2048);
    let (mut px, mut py, mut row_h) = (1u32, 1u32, 0u32);
    let mut glyphs = Vec::with_capacity(chars.len());
    let mut warnings = Vec::new();
    let mut work = 0u64;
    let mut outline = Outline::default();
    let mut pixels: Vec<(u32, u32)> = Vec::new();
    let mut center_edges: Vec<ActiveEdge> = Vec::new();
    let mut sub_edges: [Vec<ActiveEdge>; 4] = std::array::from_fn(|_| Vec::new());
    for ch in chars {
        let Some(id) = face.glyph_index(ch) else {
            warnings.push(json!({"char":ch.to_string(),"reason":"missing_glyph"}));
            continue;
        };
        outline.clear();
        let bounds = face.outline_glyph(id, &mut outline);
        let point_count = outline.point_count();
        if point_count > 32768 {
            return Err("Glyph outline exceeds bounded preparation work".into());
        }
        let advance = (f32::from(face.glyph_hor_advance(id).unwrap_or(0)) * scale)
            .round()
            .clamp(0., 256.) as u16;
        let Some(b) = bounds else {
            glyphs.push(
                json!({"char":ch.to_string(),"source":[0,0,0,0],"offset":[0,0],"advance":advance}),
            );
            continue;
        };
        let left = (f32::from(b.x_min) * scale).floor();
        let top = (f32::from(b.y_max) * scale).ceil();
        let w = ((f32::from(b.x_max) * scale).ceil() - left) as u32;
        let h = (top - (f32::from(b.y_min) * scale).floor()) as u32;
        if w > 256 || h > 256 || left.abs() > 256. || (f32::from(baseline) - top).abs() > 256. {
            return Err("Glyph exceeds 256px bounds".into());
        }
        work = work.saturating_add(u64::from(w) * u64::from(h) * 17 * point_count as u64);
        if work > 200_000_000 {
            return Err("Font rasterization exceeds 200 million bounded edge samples; reduce charset or pixel size".into());
        }
        if px + w + 1 > 2048 {
            px = 1;
            py += row_h + 1;
            row_h = 0;
        }
        if py + h + 1 > 2048 {
            return Err("Bitmap atlas exceeds 2048 square".into());
        }
        outline.build_edges();
        pixels.clear();
        let mut coverage_error = 0f32;
        for y in 0..h {
            outline.active_edges_for_y((top - y as f32 - 0.5) / scale, &mut center_edges);
            for (sy, edges) in sub_edges.iter_mut().enumerate() {
                outline
                    .active_edges_for_y((top - y as f32 - (sy as f32 + 0.5) / 4.) / scale, edges);
            }
            for x in 0..w {
                let inside = contains_active(&center_edges, (left + x as f32 + 0.5) / scale);
                let mut samples = 0;
                for edges in &sub_edges {
                    for sx in 0..4 {
                        samples += u32::from(contains_active(
                            edges,
                            (left + x as f32 + (sx as f32 + 0.5) / 4.) / scale,
                        ));
                    }
                }
                coverage_error += ((if inside { 1. } else { 0. }) - samples as f32 / 16.).abs();
                if inside {
                    pixels.push((x, y));
                }
            }
        }
        let ratio = coverage_error / (w * h).max(1) as f32;
        if ratio > 0.01 {
            warnings.push(
                json!({"char":ch.to_string(),"reason":"non_grid_coverage","coverage_error":ratio}),
            );
        }
        if pixels.is_empty() {
            glyphs.push(
                json!({"char":ch.to_string(),"source":[0,0,0,0],"offset":[0,0],"advance":advance}),
            );
            continue;
        }
        let (mut minx, mut miny, mut maxx, mut maxy) = (u32::MAX, u32::MAX, 0u32, 0u32);
        for &(x, y) in &pixels {
            minx = minx.min(x);
            miny = miny.min(y);
            maxx = maxx.max(x);
            maxy = maxy.max(y);
        }
        let width = maxx - minx + 1;
        let height = maxy - miny + 1;
        for &(x, y) in &pixels {
            atlas.put_pixel(px + x - minx, py + y - miny, Rgba([255, 255, 255, 255]));
        }
        glyphs.push(json!({"char":ch.to_string(),"source":[px,py,width,height],"offset":[left as i16+minx as i16,baseline as i16-top as i16+miny as i16],"advance":advance}));
        px += width + 1;
        row_h = row_h.max(height);
    }
    if !glyphs.iter().any(|g| g["char"] == "?") {
        return Err("Font needs fallback '?' glyph".into());
    }
    let height = (py + row_h + 1).next_power_of_two().min(2048);
    let raw_len = 2048 * height as usize * 4;
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(
            &atlas.as_raw()[..raw_len],
            2048,
            height,
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|e| e.to_string())?;
    Ok(PreparedBitmapFont {
        png,
        component: json!({"name":"Prepared bitmap font","size":[2048,height],"line_height":line_height,"baseline":baseline.min(line_height),"glyphs":glyphs,"kerning":[],"fallback":"?","license":license}),
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn raster_is_binary_repeatable_and_reports_non_grid_font() {
        let bytes = include_bytes!("../../engine_features/assets/fonts/Roboto.ttf");
        let a = prepare(bytes, 12, " Ab?", "test font license").unwrap();
        let b = prepare(bytes, 12, "?bA ", "test font license").unwrap();
        assert_eq!(a.png, b.png);
        assert_eq!(a.component, b.component);
        let pixels = image::load_from_memory(&a.png).unwrap().into_rgba8();
        assert!(pixels.pixels().all(|p| p[3] == 0 || p[3] == 255));
        assert!(!a.warnings.is_empty());
        assert_eq!(a.component["glyphs"][0]["source"], json!([0, 0, 0, 0]));
        assert!(prepare(bytes, 0, "A", "license").is_err());
        assert!(prepare(bytes, 12, "A", "").is_err());
    }
}
