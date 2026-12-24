//! Deterministic endpoint edge collapses for bounded static triangle primitives.
//! Open borders and attribute seams stay fixed; topology and face orientation are checked.
#[cfg(feature = "gltf-3d")]
use crate::{CharacterAsset, Primitive, Vertex};
#[cfg(feature = "gltf-3d")]
use glam::Vec3;
use serde::{Deserialize, Serialize};
#[cfg(feature = "gltf-3d")]
use serde_json::{Value, json};
#[cfg(feature = "gltf-3d")]
use std::collections::{BTreeMap, BTreeSet, HashSet};
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimplifyOptions {
    pub target_triangles: usize,
    /// Maximum displacement of any source vertex in mesh-local metres.
    pub max_error: f32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SimplifyReport {
    pub source_triangles: usize,
    pub triangles: usize,
    pub vertices: usize,
    pub collapsed_edges: usize,
    pub maximum_displacement: f32,
    pub target_reached: bool,
    pub tested_faces: usize,
    pub work_limit_reached: bool,
}
pub struct SimplifiedMesh {
    pub glb: Vec<u8>,
    pub report: SimplifyReport,
}
#[cfg(feature = "gltf-3d")]
fn normal(vertices: &[Vertex], t: [u32; 3]) -> Vec3 {
    let p = t.map(|i| Vec3::from_array(vertices[i as usize].position));
    (p[1] - p[0]).cross(p[2] - p[0])
}
#[cfg(feature = "gltf-3d")]
fn edge(a: u32, b: u32) -> (u32, u32) {
    (a.min(b), a.max(b))
}
#[cfg(feature = "gltf-3d")]
#[derive(Clone, Copy, Default)]
struct EdgeAdj {
    count: u8,
    opp: [u32; 2],
}

#[cfg(feature = "gltf-3d")]
impl EdgeAdj {
    #[inline]
    fn push(&mut self, c: u32) {
        if (self.count as usize) < 2 {
            self.opp[self.count as usize] = c;
        }
        self.count = self.count.saturating_add(1);
    }
}

/// Zero-alloc check that the sorted neighbor intersection of `a` and `b` equals `{opp[0], opp[1]}`.
#[cfg(any(feature = "gltf-3d", test))]
#[inline]
fn common_neighbors_match(a: &[u32], b: &[u32], opp: [u32; 2]) -> bool {
    let (target_lo, target_hi, distinct) = if opp[0] == opp[1] {
        (opp[0], opp[0], 1usize)
    } else {
        (opp[0].min(opp[1]), opp[0].max(opp[1]), 2usize)
    };
    let (mut i, mut j) = (0usize, 0usize);
    let mut found = 0usize;
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                let v = a[i];
                if found == 0 {
                    if v != target_lo {
                        return false;
                    }
                } else if found == 1 {
                    if distinct != 2 || v != target_hi {
                        return false;
                    }
                } else {
                    return false;
                }
                found += 1;
                i += 1;
                j += 1;
            }
        }
    }
    found == distinct
}

#[cfg(feature = "gltf-3d")]
fn reduce(
    p: &Primitive,
    options: &SimplifyOptions,
) -> Result<(Vec<Vertex>, Vec<u32>, SimplifyReport), String> {
    let total = p.indices.len() / 3;
    if total > 4096
        || p.vertices.len() > 4096
        || options.target_triangles == 0
        || options.target_triangles > total
        || !options.max_error.is_finite()
        || !(0. ..=1000.).contains(&options.max_error)
    {
        return Err("Simplification needs <=4096 vertices/triangles, target1..source and local error0..1000".into());
    }
    let vert_count = p.vertices.len();
    let mut triangles: Vec<[u32; 3]> = p.indices.as_chunks::<3>().0.to_vec();
    let mut clusters: Vec<Vec<usize>> = (0..vert_count).map(|i| vec![i]).collect();
    let mut collapsed = 0;
    let mut maximum = 0f32;
    let mut tested_faces = 0usize;
    // Reusable scratch buffers eliminate millions of per-iteration BTreeSet/Vec allocations.
    let mut edges = BTreeMap::<(u32, u32), EdgeAdj>::new();
    let mut neighbors: Vec<Vec<u32>> = vec![Vec::new(); vert_count];
    let mut locked = vec![false; vert_count];
    let mut candidates: Vec<(f32, u32, u32)> = Vec::new();
    let mut old_normals: Vec<Vec3> = Vec::with_capacity(triangles.len());
    let mut unique: HashSet<[u32; 3]> = HashSet::with_capacity(triangles.len());
    let mut next_buf: Vec<[u32; 3]> = Vec::with_capacity(triangles.len());

    'collapse: while triangles.len() > options.target_triangles && collapsed < 2048 {
        edges.clear();
        for list in &mut neighbors {
            list.clear();
        }
        locked.fill(false);
        old_normals.clear();
        if triangles.len() >= 1_024 && crate::parallel::worker_count() > 1 {
            old_normals.resize(triangles.len(), Vec3::ZERO);
            let vertices_ref = &p.vertices;
            let tris_ref = &triangles;
            crate::parallel::for_each_chunk_mut(&mut old_normals, 256, |start, chunk| {
                for (offset, dst) in chunk.iter_mut().enumerate() {
                    *dst = normal(vertices_ref, tris_ref[start + offset]).normalize();
                }
            });
            for &t in &triangles {
                for i in 0..3 {
                    let (a, b, c) = (t[i], t[(i + 1) % 3], t[(i + 2) % 3]);
                    edges.entry(edge(a, b)).or_default().push(c);
                    neighbors[a as usize].push(b);
                    neighbors[b as usize].push(a);
                }
            }
        } else {
            for &t in &triangles {
                old_normals.push(normal(&p.vertices, t).normalize());
                for i in 0..3 {
                    let (a, b, c) = (t[i], t[(i + 1) % 3], t[(i + 2) % 3]);
                    edges.entry(edge(a, b)).or_default().push(c);
                    neighbors[a as usize].push(b);
                    neighbors[b as usize].push(a);
                }
            }
        }
        for list in &mut neighbors {
            if list.len() > 1 {
                list.sort_unstable();
                list.dedup();
            }
        }
        for (&(a, b), adj) in &edges {
            if adj.count != 2 {
                locked[a as usize] = true;
                locked[b as usize] = true;
            }
        }
        candidates.clear();
        candidates.reserve(edges.len() * 2);
        for (&(a, b), adj) in &edges {
            if adj.count == 2 && !locked[a as usize] && !locked[b as usize] {
                let cost = (Vec3::from_array(p.vertices[a as usize].position)
                    - Vec3::from_array(p.vertices[b as usize].position))
                .length_squared();
                candidates.push((cost, a, b));
                candidates.push((cost, b, a));
            }
        }
        candidates.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
        let admissible: Vec<(u32, u32, f32)> = if candidates.len() >= 512
            && crate::parallel::worker_count() > 1
        {
            let chunks = crate::parallel::map_chunks(candidates.len(), 128, |start, end| {
                let mut kept = Vec::new();
                for &(_, keep, remove) in &candidates[start..end] {
                    let opp = edges[&edge(keep, remove)].opp;
                    if !common_neighbors_match(
                        &neighbors[keep as usize],
                        &neighbors[remove as usize],
                        opp,
                    ) {
                        continue;
                    }
                    let destination = Vec3::from_array(p.vertices[keep as usize].position);
                    let error = clusters[remove as usize]
                        .iter()
                        .chain(&clusters[keep as usize])
                        .map(|&i| destination.distance(Vec3::from_array(p.vertices[i].position)))
                        .fold(0f32, f32::max);
                    if error <= options.max_error {
                        kept.push((keep, remove, error));
                    }
                }
                kept
            });
            let total_kept: usize = chunks.iter().map(Vec::len).sum();
            let mut merged = Vec::with_capacity(total_kept);
            for chunk in chunks {
                merged.extend(chunk);
            }
            merged
        } else {
            let mut kept = Vec::new();
            for &(_, keep, remove) in &candidates {
                let opp = edges[&edge(keep, remove)].opp;
                if !common_neighbors_match(
                    &neighbors[keep as usize],
                    &neighbors[remove as usize],
                    opp,
                ) {
                    continue;
                }
                let destination = Vec3::from_array(p.vertices[keep as usize].position);
                let error = clusters[remove as usize]
                    .iter()
                    .chain(&clusters[keep as usize])
                    .map(|&i| destination.distance(Vec3::from_array(p.vertices[i].position)))
                    .fold(0f32, f32::max);
                if error <= options.max_error {
                    kept.push((keep, remove, error));
                }
            }
            kept
        };
        let mut selected = None;
        for (keep, remove, error) in admissible {
            next_buf.clear();
            unique.clear();
            let mut valid = true;
            for (tri_idx, &t) in triangles.iter().enumerate() {
                if tested_faces >= 8_000_000 {
                    break 'collapse;
                }
                tested_faces += 1;
                let touched = t[0] == remove || t[1] == remove || t[2] == remove;
                let updated = if touched {
                    t.map(|i| if i == remove { keep } else { i })
                } else {
                    t
                };
                if touched
                    && (updated[0] == updated[1]
                        || updated[1] == updated[2]
                        || updated[2] == updated[0])
                {
                    continue;
                }
                let mut key = updated;
                key.sort();
                if !unique.insert(key) {
                    valid = false;
                    break;
                }
                let new = if touched {
                    normal(&p.vertices, updated)
                } else {
                    normal(&p.vertices, t)
                };
                if new.length_squared() < 1e-16 || old_normals[tri_idx].dot(new.normalize()) < 0.2 {
                    valid = false;
                    break;
                }
                next_buf.push(updated);
            }
            if valid
                && next_buf.len() >= options.target_triangles
                && next_buf.len() < triangles.len()
            {
                selected = Some((keep, remove, error));
                break;
            }
        }
        let Some((keep, remove, error)) = selected else {
            break;
        };
        let removed = std::mem::take(&mut clusters[remove as usize]);
        clusters[keep as usize].extend(removed);
        maximum = maximum.max(error);
        std::mem::swap(&mut triangles, &mut next_buf);
        collapsed += 1;
    }
    let used: BTreeSet<_> = triangles.iter().flatten().copied().collect();
    let remap: BTreeMap<_, _> = used
        .iter()
        .enumerate()
        .map(|(i, &v)| (v, i as u32))
        .collect();
    let vertices: Vec<_> = used
        .iter()
        .map(|&i| p.vertices[i as usize].clone())
        .collect();
    let indices: Vec<_> = triangles.iter().flatten().map(|i| remap[i]).collect();
    let report = SimplifyReport {
        source_triangles: total,
        triangles: triangles.len(),
        vertices: vertices.len(),
        collapsed_edges: collapsed,
        maximum_displacement: maximum,
        target_reached: triangles.len() <= options.target_triangles,
        tested_faces,
        work_limit_reached: tested_faces >= 8_000_000 || collapsed >= 2048,
    };
    Ok((vertices, indices, report))
}
/// Prepare an immutable compact GLB containing one selected static primitive.
/// Material tables and embedded image bytes are preserved; animation is rejected.
#[cfg(feature = "gltf-3d")]
pub fn prepare(
    bytes: &[u8],
    node: usize,
    primitive: usize,
    options: &SimplifyOptions,
) -> Result<SimplifiedMesh, String> {
    let asset = CharacterAsset::parse(bytes).map_err(|e| format!("{e:?}"))?;
    let p = asset
        .primitives
        .iter()
        .find(|p| p.node == node && p.primitive == primitive)
        .ok_or("Unknown primitive")?;
    if p.skin.is_some() || !p.morph_targets.is_empty() || !asset.clips.is_empty() {
        return Err(
            "Simplification requires static, unskinned, unmorphed geometry without animation"
                .into(),
        );
    }
    let (vertices, indices, report) = reduce(p, options)?;
    let input = gltf::Gltf::from_slice(bytes).map_err(|e| e.to_string())?;
    let blob = input.blob.as_ref().ok_or("GLB binary missing")?;
    let mut original = serde_json::to_value(input.document.as_json()).map_err(|e| e.to_string())?;
    let material = original["meshes"][p.mesh]["primitives"][primitive]["material"].clone();
    let mut bin = Vec::new();
    let mut views = Vec::new();
    let mut accessors = Vec::new();
    fn view(bin: &mut Vec<u8>, views: &mut Vec<Value>, data: &[u8]) -> usize {
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        let index = views.len();
        views.push(json!({"buffer":0,"byteOffset":bin.len(),"byteLength":data.len()}));
        bin.extend(data);
        index
    }
    let mut attrs = serde_json::Map::new();
    for (name, width, data) in [
        (
            "POSITION",
            3,
            vertices.iter().flat_map(|v| v.position).collect::<Vec<_>>(),
        ),
        (
            "NORMAL",
            3,
            vertices.iter().flat_map(|v| v.normal).collect(),
        ),
        (
            "TANGENT",
            4,
            vertices.iter().flat_map(|v| v.tangent).collect(),
        ),
        (
            "TEXCOORD_0",
            2,
            vertices.iter().flat_map(|v| v.uv).collect(),
        ),
        (
            "TEXCOORD_1",
            2,
            vertices.iter().flat_map(|v| v.uv1).collect(),
        ),
        (
            "COLOR_0",
            4,
            vertices.iter().flat_map(|v| v.color).collect(),
        ),
    ] {
        if name == "TANGENT" && vertices.iter().any(|v| v.tangent[..3] == [0.; 3])
            || name == "TEXCOORD_0" && !p.has_uv
            || name == "TEXCOORD_1" && !p.has_uv1
            || name == "COLOR_0" && !p.has_color
        {
            continue;
        }
        let data: Vec<u8> = data.into_iter().flat_map(f32::to_le_bytes).collect();
        let v = view(&mut bin, &mut views, &data);
        let mut accessor = json!({"bufferView":v,"componentType":5126,"count":vertices.len(),"type":format!("VEC{width}")});
        if name == "POSITION" {
            accessor["min"] = json!(
                (0..3)
                    .map(|a| vertices
                        .iter()
                        .map(|v| v.position[a])
                        .fold(f32::INFINITY, f32::min))
                    .collect::<Vec<_>>()
            );
            accessor["max"] = json!(
                (0..3)
                    .map(|a| vertices
                        .iter()
                        .map(|v| v.position[a])
                        .fold(f32::NEG_INFINITY, f32::max))
                    .collect::<Vec<_>>()
            );
        }
        attrs.insert(name.into(), json!(accessors.len()));
        accessors.push(accessor);
    }
    let data: Vec<u8> = indices.iter().flat_map(|i| i.to_le_bytes()).collect();
    let v = view(&mut bin, &mut views, &data);
    let index_accessor = accessors.len();
    accessors
        .push(json!({"bufferView":v,"componentType":5125,"count":indices.len(),"type":"SCALAR"}));
    if let Some(images) = original["images"].as_array_mut() {
        for image in images {
            let id = image["bufferView"]
                .as_u64()
                .ok_or("Embedded image required")? as usize;
            let source = input.document.views().nth(id).ok_or("Missing image view")?;
            image["bufferView"] = json!(view(
                &mut bin,
                &mut views,
                &blob[source.offset()..source.offset() + source.length()]
            ));
        }
    }
    let mut selected = json!({"attributes":attrs,"indices":index_accessor,"mode":4});
    if !material.is_null() {
        selected["material"] = material;
    }
    let mut document = json!({"asset":{"version":"2.0","generator":"engine bounded simplifier v1"},"scene":0,"scenes":[{"nodes":[0]}],"nodes":[{"mesh":0,"matrix":asset.nodes[node].world_matrix.into_iter().flatten().collect::<Vec<_>>()}],"meshes":[{"primitives":[selected]}],"buffers":[{"byteLength":bin.len()}],"bufferViews":views,"accessors":accessors});
    for key in [
        "materials",
        "textures",
        "images",
        "samplers",
        "extensionsUsed",
        "extensionsRequired",
    ] {
        if !original[key].is_null() {
            document[key] = original[key].take();
        }
    }
    let mut json = serde_json::to_vec(&document).map_err(|e| e.to_string())?;
    while !json.len().is_multiple_of(4) {
        json.push(b' ');
    }
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }
    let mut glb = Vec::with_capacity(28 + json.len() + bin.len());
    for n in [
        0x46546c67u32,
        2,
        (28 + json.len() + bin.len()) as u32,
        json.len() as u32,
        0x4e4f534a,
    ] {
        glb.extend(n.to_le_bytes());
    }
    glb.extend(json);
    glb.extend((bin.len() as u32).to_le_bytes());
    glb.extend(0x004e4942u32.to_le_bytes());
    glb.extend(bin);
    CharacterAsset::parse(&glb).map_err(|e| format!("Simplified candidate invalid: {e:?}"))?;
    Ok(SimplifiedMesh { glb, report })
}

#[cfg(not(feature = "gltf-3d"))]
pub fn prepare(
    _bytes: &[u8],
    _node: usize,
    _primitive: usize,
    _options: &SimplifyOptions,
) -> Result<SimplifiedMesh, String> {
    Err("glTF 3D asset parsing is disabled in this build".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn common_neighbors_match_matches_btreeset_intersection() {
        let cases: &[(&[u32], &[u32], [u32; 2])] = &[
            (&[], &[], [1, 2]),
            (&[1, 2], &[1, 2], [1, 2]),
            (&[1, 2], &[1, 2], [2, 1]),
            (&[0, 1, 2, 5], &[1, 2, 7], [1, 2]),
            (&[0, 1, 2, 5], &[1, 2, 5], [1, 2]),
            (&[1, 3, 5], &[1, 4, 5], [1, 5]),
            (&[1, 3], &[1, 4], [1, 1]),
            (&[1, 3], &[1, 4], [1, 2]),
            (&[2, 4, 6], &[1, 3, 5], [2, 4]),
        ];
        for &(a, b, opp) in cases {
            let sa: BTreeSet<u32> = a.iter().copied().collect();
            let sb: BTreeSet<u32> = b.iter().copied().collect();
            let expected = sa.intersection(&sb).copied().collect::<BTreeSet<_>>()
                == opp.into_iter().collect::<BTreeSet<_>>();
            assert_eq!(
                common_neighbors_match(a, b, opp),
                expected,
                "a={a:?} b={b:?} opp={opp:?}"
            );
        }
    }
}
