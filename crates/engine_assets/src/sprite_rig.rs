//! Bounded image-driven chain rigging. This is a transparent silhouette heuristic,
//! not anatomical recognition. It returns geometry/data, never scene mutations.
use glam::Vec2;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct SpriteRigOptions {
    pub cells: [u32; 2],
    pub joints: u32,
    pub alpha_threshold: u8,
    /// Explicit direction in sprite-local metres; omitted uses principal axis.
    pub axis: Option<[f32; 2]>,
}
impl Default for SpriteRigOptions {
    fn default() -> Self {
        Self {
            cells: [16, 16],
            joints: 4,
            alpha_threshold: 16,
            axis: None,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SpriteRigFrame {
    pub pixel_rect: [u32; 4],
    pub size: [f32; 2],
    pub anchor: [f32; 2],
    pub flip: [bool; 2],
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RiggedSpriteVertex {
    pub position: [f32; 2],
    pub uv: [f32; 2],
    pub joints: [u16; 4],
    pub weights: [f32; 4],
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SpriteRigPreparation {
    pub axis: [f32; 2],
    pub centroid: [f32; 2],
    pub bone_positions: Vec<[f32; 2]>,
    pub vertices: Vec<RiggedSpriteVertex>,
    pub triangles: Vec<[u16; 3]>,
    pub occupied_pixels: u32,
    pub occupied_cells: u32,
}
pub fn prepare_sprite_rig(
    bytes: &[u8],
    frame: &SpriteRigFrame,
    options: &SpriteRigOptions,
) -> Result<SpriteRigPreparation, String> {
    if options.cells.iter().any(|n| !(2..=21).contains(n))
        || !(2..=32).contains(&options.joints)
        || options.alpha_threshold == 0
        || frame
            .size
            .iter()
            .any(|n| !n.is_finite() || !(0.0001..=10000.).contains(n))
        || frame
            .anchor
            .iter()
            .any(|n| !n.is_finite() || !(0. ..=1.).contains(n))
    {
        return Err("Sprite rig requires cells2..21, joints2..32, alpha1..255, bounded positive size and anchor0..1".into());
    }
    let (info, image) = crate::texture_inspect::decode_texture(bytes).map_err(|e| e.message)?;
    let [x, y, w, h] = frame.pixel_rect;
    if w == 0
        || h == 0
        || x.checked_add(w).is_none_or(|v| v > info.width)
        || y.checked_add(h).is_none_or(|v| v > info.height)
        || u64::from(w) * u64::from(h) > 1_048_576
    {
        return Err(
            "Sprite rig crop must lie inside the image and contain at most1048576 pixels".into(),
        );
    }
    let [cols, rows] = options.cells;
    let local = |u: f32, v: f32| {
        Vec2::new(
            (u - frame.anchor[0]) * frame.size[0],
            (1. - v - frame.anchor[1]) * frame.size[1],
        )
    };
    let mut cells = BTreeSet::new();
    let mut count = 0u32;
    let mut mean = [0_f64; 2];
    let mut products = [0_f64; 3];
    // Store no per-pixel points: three bounded scans avoid a large temporary cloud.
    let visit = |visitor: &mut dyn FnMut(u32, u32, Vec2)| {
        for py in 0..h {
            for px in 0..w {
                if image.get_pixel(x + px, y + py)[3] < options.alpha_threshold {
                    continue;
                }
                let gx = if frame.flip[0] { w - 1 - px } else { px };
                let gy = if frame.flip[1] { h - 1 - py } else { py };
                visitor(
                    gx,
                    gy,
                    local((gx as f32 + 0.5) / w as f32, (gy as f32 + 0.5) / h as f32),
                );
            }
        }
    };
    visit(&mut |px, py, p| {
        count += 1;
        let x = f64::from(p.x);
        let y = f64::from(p.y);
        mean[0] += x;
        mean[1] += y;
        products[0] += x * x;
        products[1] += x * y;
        products[2] += y * y;
        cells.insert((px * cols / w, py * rows / h));
    });
    if count < options.joints {
        return Err("Not enough opaque pixels for requested bones".into());
    }
    mean = mean.map(|v| v / f64::from(count));
    let xx = products[0] / f64::from(count) - mean[0] * mean[0];
    let xy = products[1] / f64::from(count) - mean[0] * mean[1];
    let yy = products[2] / f64::from(count) - mean[1] * mean[1];
    let axis = if let Some(axis) = options.axis {
        let axis = Vec2::from_array(axis);
        if !axis.is_finite() || axis.abs().max_element() > 10000. || axis.length_squared() < 1e-10 {
            return Err("Explicit rig axis must be finite, bounded and nonzero".into());
        }
        axis.normalize()
    } else {
        let separation = libm::sqrt((xx - yy) * (xx - yy) + 4. * xy * xy);
        if separation <= 0.05 * (xx + yy).max(1e-20) {
            return Err(
                "Silhouette has ambiguous principal direction; provide an explicit axis".into(),
            );
        }
        let angle = 0.5 * libm::atan2(2. * xy, xx - yy);
        let mut axis = Vec2::new(libm::cos(angle) as f32, libm::sin(angle) as f32);
        if if axis.y.abs() >= axis.x.abs() {
            axis.y < 0.
        } else {
            axis.x < 0.
        } {
            axis = -axis;
        }
        axis.normalize()
    };
    // Disconnected cell islands are not silently sewn into one anatomical chain.
    let mut pending = vec![*cells.first().unwrap()];
    let mut reached = BTreeSet::new();
    while let Some(cell) = pending.pop() {
        if !reached.insert(cell) {
            continue;
        }
        for (dx, dy) in [(1i32, 0), (-1, 0), (0, 1), (0, -1)] {
            let x = cell.0 as i32 + dx;
            let y = cell.1 as i32 + dy;
            if x >= 0 && y >= 0 && cells.contains(&(x as u32, y as u32)) {
                pending.push((x as u32, y as u32));
            }
        }
    }
    if reached.len() != cells.len() {
        return Err("Sprite rig requires one connected occupied grid island; split disconnected sprites or adjust grid".into());
    }
    let centroid = Vec2::new(mean[0] as f32, mean[1] as f32);
    let mut min = f32::INFINITY;
    let mut max = f32::NEG_INFINITY;
    visit(&mut |_, _, p| {
        let along = (p - centroid).dot(axis);
        min = min.min(along);
        max = max.max(along);
    });
    if max - min < 0.00001 {
        return Err("Sprite silhouette has no bounded axis extent".into());
    }
    let mut sums = vec![Vec2::ZERO; options.joints as usize];
    let mut counts = vec![0u32; options.joints as usize];
    visit(&mut |_, _, p| {
        let slot = ((((p - centroid).dot(axis) - min) / (max - min) * options.joints as f32)
            as usize)
            .min(sums.len() - 1);
        sums[slot] += p;
        counts[slot] += 1;
    });
    if counts.contains(&0) {
        return Err("Requested chain has an empty silhouette band; reduce joint count or choose another axis".into());
    }
    let bones: Vec<Vec2> = sums
        .into_iter()
        .zip(counts)
        .map(|(sum, n)| sum / n as f32)
        .collect();
    if bones
        .windows(2)
        .any(|pair| pair[0].distance_squared(pair[1]) < 1e-10)
    {
        return Err("Generated bone chain contains a collapsed segment".into());
    }
    let mut vertices = Vec::new();
    let mut triangles = Vec::new();
    let mut indices = BTreeMap::new();
    for &(cx, cy) in &cells {
        let mut quad = [0u16; 4];
        for (slot, (vx, vy)) in [(cx, cy), (cx + 1, cy), (cx + 1, cy + 1), (cx, cy + 1)]
            .into_iter()
            .enumerate()
        {
            quad[slot] = *indices.entry((vx, vy)).or_insert_with(|| {
                let uv = [vx as f32 / cols as f32, vy as f32 / rows as f32];
                let p = local(uv[0], uv[1]);
                let mut distances: Vec<_> = bones
                    .iter()
                    .enumerate()
                    .map(|(i, a)| {
                        let b = bones.get(i + 1).unwrap_or(a);
                        let d = *b - *a;
                        let t = if d.length_squared() > 0. {
                            (p - *a).dot(d) / d.length_squared()
                        } else {
                            0.
                        };
                        (p.distance_squared(*a + d * t.clamp(0., 1.)), i)
                    })
                    .collect();
                distances.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
                let a = distances[0];
                let b = distances[1];
                let wa = 1. / a.0.max(1e-8);
                let wb = 1. / b.0.max(1e-8);
                let sum = wa + wb;
                let index = vertices.len() as u16;
                vertices.push(RiggedSpriteVertex {
                    position: p.to_array(),
                    uv,
                    joints: [a.1 as u16, b.1 as u16, 0, 0],
                    weights: [wa / sum, wb / sum, 0., 0.],
                });
                index
            });
        }
        triangles.extend([[quad[0], quad[2], quad[1]], [quad[0], quad[3], quad[2]]]);
    }
    Ok(SpriteRigPreparation {
        axis: axis.to_array(),
        centroid: centroid.to_array(),
        bone_positions: bones.iter().map(|p| p.to_array()).collect(),
        vertices,
        triangles,
        occupied_pixels: count,
        occupied_cells: cells.len() as u32,
    })
}
