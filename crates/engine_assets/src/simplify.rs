//! Deterministic endpoint edge collapses for bounded static triangle primitives.
//! Open borders and attribute seams stay fixed; topology and face orientation are checked.
use crate::{CharacterAsset, Primitive, Vertex};
use glam::Vec3;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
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
fn normal(vertices: &[Vertex], t: [u32; 3]) -> Vec3 {
    let p = t.map(|i| Vec3::from_array(vertices[i as usize].position));
    (p[1] - p[0]).cross(p[2] - p[0])
}
fn edge(a: u32, b: u32) -> (u32, u32) {
    (a.min(b), a.max(b))
}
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
    let mut triangles: Vec<[u32; 3]> = p.indices.as_chunks::<3>().0.to_vec();
    let mut clusters: Vec<Vec<usize>> = (0..p.vertices.len()).map(|i| vec![i]).collect();
    let mut collapsed = 0;
    let mut maximum = 0f32;
    let mut tested_faces = 0usize;
    'collapse: while triangles.len() > options.target_triangles && collapsed < 2048 {
        let mut edges = BTreeMap::<(u32, u32), Vec<u32>>::new();
        let mut neighbors = vec![BTreeSet::new(); p.vertices.len()];
        for t in &triangles {
            for i in 0..3 {
                let (a, b, c) = (t[i], t[(i + 1) % 3], t[(i + 2) % 3]);
                edges.entry(edge(a, b)).or_default().push(c);
                neighbors[a as usize].insert(b);
                neighbors[b as usize].insert(a);
            }
        }
        let locked: BTreeSet<u32> = edges
            .iter()
            .filter(|(_, v)| v.len() != 2)
            .flat_map(|((a, b), _)| [*a, *b])
            .collect();
        let mut candidates: Vec<_> = edges
            .iter()
            .filter(|((a, b), v)| v.len() == 2 && !locked.contains(a) && !locked.contains(b))
            .map(|(&(a, b), _)| {
                (
                    (Vec3::from_array(p.vertices[a as usize].position)
                        - Vec3::from_array(p.vertices[b as usize].position))
                    .length_squared(),
                    a,
                    b,
                )
            })
            .collect();
        candidates.extend(
            candidates
                .clone()
                .into_iter()
                .map(|(cost, a, b)| (cost, b, a)),
        );
        candidates.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
        let mut selected = None;
        for (_, keep, remove) in candidates {
            let common: BTreeSet<_> = neighbors[keep as usize]
                .intersection(&neighbors[remove as usize])
                .copied()
                .collect();
            if common != edges[&edge(keep, remove)].iter().copied().collect() {
                continue;
            }
            let destination = Vec3::from_array(p.vertices[keep as usize].position);
            let error = clusters[remove as usize]
                .iter()
                .chain(&clusters[keep as usize])
                .map(|&i| destination.distance(Vec3::from_array(p.vertices[i].position)))
                .fold(0f32, f32::max);
            if error > options.max_error {
                continue;
            }
            let mut next = Vec::new();
            let mut unique = BTreeSet::new();
            let mut valid = true;
            for &t in &triangles {
                if tested_faces >= 8_000_000 {
                    break 'collapse;
                }
                tested_faces += 1;
                let updated = t.map(|i| if i == remove { keep } else { i });
                if updated[0] == updated[1] || updated[1] == updated[2] || updated[2] == updated[0]
                {
                    continue;
                }
                let mut key = updated;
                key.sort();
                let old = normal(&p.vertices, t);
                let new = normal(&p.vertices, updated);
                if !unique.insert(key)
                    || new.length_squared() < 1e-16
                    || old.normalize().dot(new.normalize()) < 0.2
                {
                    valid = false;
                    break;
                }
                next.push(updated);
            }
            if valid && next.len() >= options.target_triangles && next.len() < triangles.len() {
                selected = Some((keep, remove, error, next));
                break;
            }
        }
        let Some((keep, remove, error, next)) = selected else {
            break;
        };
        let removed = std::mem::take(&mut clusters[remove as usize]);
        clusters[keep as usize].extend(removed);
        maximum = maximum.max(error);
        triangles = next;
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
    ] {
        if name == "TANGENT" && vertices.iter().any(|v| v.tangent[..3] == [0.; 3])
            || name == "TEXCOORD_0" && !p.has_uv
            || name == "TEXCOORD_1" && !p.has_uv1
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
    let mut glb = Vec::new();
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
