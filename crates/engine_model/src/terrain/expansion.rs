//! Pure terrain edits and geometric LOD transitions. Rendering and authoring
//! consume the same bounded source; camera detail never changes collision.
use super::*;
use glam::Vec2;
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TerrainProjection {
    #[default]
    Xz,
    Triplanar,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TerrainTexture {
    pub asset: String,
    pub meters_per_repeat: f32,
    #[serde(default)]
    pub projection: TerrainProjection,
}
impl TerrainTexture {
    pub fn validate(&self) -> Result<(), String> {
        if self.asset.len() != 64
            || !self
                .asset
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || !range(self.meters_per_repeat, 0.001, 10000.)
        {
            return Err(
                "Terrain texture requires SHA256 and meters_per_repeat 0.001..10000".into(),
            );
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TerrainBrush {
    Raise {
        center: [f32; 2],
        radius: f32,
        delta: f32,
    },
    Flatten {
        center: [f32; 2],
        radius: f32,
        height: f32,
    },
    Cut {
        center: [f32; 2],
        radius: f32,
    },
    Fill {
        center: [f32; 2],
        radius: f32,
    },
}
impl TerrainDefinition {
    /// Prepares a complete candidate. Original source is untouched on any error.
    /// Raise/flatten use linear radial falloff; holes select cell centers.
    pub fn brushed(&self, expected_hash: &str, brushes: &[TerrainBrush]) -> Result<Self, String> {
        if self.source_hash()? != expected_hash {
            return Err("Terrain source changed".into());
        }
        if brushes.is_empty() || brushes.len() > 32 {
            return Err("Terrain edit needs 1..32 brushes".into());
        }
        let mut result = self.clone();
        let [nx, nz] = self.samples.map(|v| v as usize);
        for brush in brushes {
            let (center, radius, value) = match *brush {
                TerrainBrush::Raise {
                    center,
                    radius,
                    delta,
                } => (center, radius, delta),
                TerrainBrush::Flatten {
                    center,
                    radius,
                    height,
                } => (center, radius, height),
                TerrainBrush::Cut { center, radius } | TerrainBrush::Fill { center, radius } => {
                    (center, radius, 0.)
                }
            };
            if center.iter().any(|v| !range(*v, -10000., 10000.))
                || !range(radius, 0.001, 10000.)
                || !range(value, -2000., 2000.)
            {
                return Err("Invalid local terrain brush bounds".into());
            }
            let center = Vec2::from_array(center);
            if matches!(brush, TerrainBrush::Cut { .. } | TerrainBrush::Fill { .. }) {
                if result.holes.is_empty() {
                    result.holes.resize((nx - 1) * (nz - 1), false);
                }
                for z in 0..nz - 1 {
                    for x in 0..nx - 1 {
                        let p = Vec2::new(
                            ((x as f32 + 0.5) / (nx - 1) as f32 - 0.5) * self.size[0],
                            ((z as f32 + 0.5) / (nz - 1) as f32 - 0.5) * self.size[1],
                        );
                        if p.distance(center) <= radius {
                            result.holes[z * (nx - 1) + x] =
                                matches!(brush, TerrainBrush::Cut { .. });
                        }
                    }
                }
            } else {
                for z in 0..nz {
                    for x in 0..nx {
                        let p = Vec2::new(
                            (x as f32 / (nx - 1) as f32 - 0.5) * self.size[0],
                            (z as f32 / (nz - 1) as f32 - 0.5) * self.size[1],
                        );
                        let w = (1. - p.distance(center) / radius).max(0.);
                        let h = &mut result.heights[z * nx + x];
                        match brush {
                            TerrainBrush::Raise { .. } => *h += value * w,
                            TerrainBrush::Flatten { .. } => *h += (value - *h) * w,
                            _ => unreachable!(),
                        }
                    }
                }
            }
        }
        result.validate()?;
        Ok(result)
    }
    pub fn lod_sample(&self, distance: f32) -> (usize, f32) {
        let tier = self.tier(distance);
        if self.lod_transition == 0. || self.holes.iter().any(|v| *v) {
            return (tier, 0.);
        }
        let Some(end) = self.lod_distances.get(tier) else {
            return (tier, 0.);
        };
        let previous = if tier == 0 {
            0.
        } else {
            self.lod_distances[tier - 1]
        };
        let width = (end - previous) * self.lod_transition;
        (tier, ((distance - (end - width)) / width).clamp(0., 1.))
    }
    /// Split fine triangles along coarse edges before morphing. Merely moving
    /// original grid vertices would leave triangles crossing the coarse planes,
    /// causing a visible topology snap at the threshold.
    pub fn transition_mesh(&self, tier: usize) -> Result<TerrainMesh, String> {
        let fine = self.mesh(tier)?;
        if self.lod_transition == 0.
            || tier >= self.lod_distances.len()
            || self.holes.iter().any(|v| *v)
        {
            return Ok(fine);
        }
        let coarse = self.mesh(tier + 1)?;
        let step = (1usize << (tier + 1)) as f32;
        let cell = |p: Vec2| -> (usize, usize) {
            (
                ((p.x / self.size[0] + 0.5) * (self.samples[0] - 1) as f32 / step).floor() as usize,
                ((p.y / self.size[1] + 0.5) * (self.samples[1] - 1) as f32 / step).floor() as usize,
            )
        };
        let mut cells = std::collections::BTreeMap::<_, Vec<[usize; 3]>>::new();
        for t in coarse.indices.as_chunks::<3>().0.iter() {
            let t = [t[0] as usize, t[1] as usize, t[2] as usize];
            let center = t.map(|i| xz(&coarse.vertices[i])).into_iter().sum::<Vec2>() / 3.;
            cells.entry(cell(center)).or_default().push(t);
        }
        let mut out = TerrainMesh {
            vertices: vec![],
            indices: vec![],
        };
        for t in fine.indices.as_chunks::<3>().0.iter() {
            let f = [
                &fine.vertices[t[0] as usize],
                &fine.vertices[t[1] as usize],
                &fine.vertices[t[2] as usize],
            ];
            let fp = f.map(xz);
            let candidates = cells
                .get(&cell((fp[0] + fp[1] + fp[2]) / 3.))
                .ok_or("Missing terrain transition cell")?;
            for triangle in candidates {
                let c = triangle.map(|i| &coarse.vertices[i]);
                let cp = c.map(xz);
                let mut polygon = fp.to_vec();
                // Terrain triangles have clockwise XZ winding (upward XYZ normal).
                for edge in 0..3 {
                    polygon = clip(&polygon, cp[edge], cp[(edge + 1) % 3]);
                }
                if polygon.len() < 3 {
                    continue;
                }
                for n in 1..polygon.len() - 1 {
                    let points = [polygon[0], polygon[n], polygon[n + 1]];
                    if cross(points[1] - points[0], points[2] - points[0]).abs() < 1e-10 {
                        continue;
                    }
                    for p in points {
                        let w = barycentric(fp, p);
                        let cw = barycentric(cp, p);
                        let mut v = f[0].clone();
                        v.position = [p.x, weighted(w, f.map(|v| v.position[1])), p.y];
                        v.target_height = weighted(cw, c.map(|v| v.position[1]));
                        v.target_normal = Vec3::from_array(std::array::from_fn(|i| {
                            weighted(cw, c.map(|v| v.normal[i]))
                        }))
                        .normalize()
                        .to_array();
                        v.normal = Vec3::from_array(std::array::from_fn(|i| {
                            weighted(w, f.map(|v| v.normal[i]))
                        }))
                        .normalize()
                        .to_array();
                        v.uv = std::array::from_fn(|i| weighted(w, f.map(|v| v.uv[i])));
                        v.color = std::array::from_fn(|i| weighted(w, f.map(|v| v.color[i])));
                        v.weights = std::array::from_fn(|i| weighted(w, f.map(|v| v.weights[i])));
                        v.roughness = weighted(w, f.map(|v| v.roughness));
                        v.metallic = weighted(w, f.map(|v| v.metallic));
                        out.indices.push(out.vertices.len() as u32);
                        out.vertices.push(v);
                    }
                }
            }
        }
        if out.vertices.len() > 524288 {
            return Err("Terrain transition exceeds 524288 vertices".into());
        }
        Ok(out)
    }
    pub fn sampled_mesh(&self, distance: f32) -> Result<TerrainMesh, String> {
        let (tier, blend) = self.lod_sample(distance);
        let mut mesh = self.transition_mesh(tier)?;
        for v in &mut mesh.vertices {
            v.position[1] += (v.target_height - v.position[1]) * blend;
        }
        Ok(mesh)
    }
}
fn xz(v: &TerrainVertex) -> Vec2 {
    Vec2::new(v.position[0], v.position[2])
}
fn cross(a: Vec2, b: Vec2) -> f32 {
    a.x * b.y - a.y * b.x
}
fn weighted(w: [f32; 3], v: [f32; 3]) -> f32 {
    w[0] * v[0] + w[1] * v[1] + w[2] * v[2]
}
fn barycentric(t: [Vec2; 3], p: Vec2) -> [f32; 3] {
    let d = cross(t[1] - t[0], t[2] - t[0]);
    let b = cross(p - t[0], t[2] - t[0]) / d;
    let c = cross(t[1] - t[0], p - t[0]) / d;
    [1. - b - c, b, c]
}
fn clip(points: &[Vec2], a: Vec2, b: Vec2) -> Vec<Vec2> {
    let mut result = vec![];
    if points.is_empty() {
        return result;
    }
    let mut previous = *points.last().unwrap();
    let mut pd = cross(b - a, previous - a);
    for &current in points {
        let cd = cross(b - a, current - a);
        if (pd <= 0.) != (cd <= 0.) {
            result.push(previous + (current - previous) * (pd / (pd - cd)));
        }
        if cd <= 0. {
            result.push(current);
        }
        previous = current;
        pd = cd;
    }
    result
}
