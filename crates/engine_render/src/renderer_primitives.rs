use super::Vertex;
use glam::Vec3;
pub(super) fn cube_geometry() -> (Vec<Vertex>, Vec<u16>) {
    let faces = [
        (
            [0., 1., 0.],
            [
                [-0.5, 0.5, -0.5],
                [-0.5, 0.5, 0.5],
                [0.5, 0.5, 0.5],
                [0.5, 0.5, -0.5],
            ],
        ),
        (
            [0., -1., 0.],
            [
                [-0.5, -0.5, 0.5],
                [-0.5, -0.5, -0.5],
                [0.5, -0.5, -0.5],
                [0.5, -0.5, 0.5],
            ],
        ),
        (
            [1., 0., 0.],
            [
                [0.5, -0.5, -0.5],
                [0.5, 0.5, -0.5],
                [0.5, 0.5, 0.5],
                [0.5, -0.5, 0.5],
            ],
        ),
        (
            [-1., 0., 0.],
            [
                [-0.5, -0.5, 0.5],
                [-0.5, 0.5, 0.5],
                [-0.5, 0.5, -0.5],
                [-0.5, -0.5, -0.5],
            ],
        ),
        (
            [0., 0., 1.],
            [
                [0.5, -0.5, 0.5],
                [0.5, 0.5, 0.5],
                [-0.5, 0.5, 0.5],
                [-0.5, -0.5, 0.5],
            ],
        ),
        (
            [0., 0., -1.],
            [
                [-0.5, -0.5, -0.5],
                [-0.5, 0.5, -0.5],
                [0.5, 0.5, -0.5],
                [0.5, -0.5, -0.5],
            ],
        ),
    ];
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for (normal, positions) in faces {
        let offset = vertices.len() as u16;
        // Images use upper-left UV origin. All four vertical faces enumerate
        // bottom-right, top-right, top-left, bottom-left as seen from outside.
        let uvs = if normal[1] == 0. {
            [[1., 1.], [1., 0.], [0., 0.], [0., 1.]]
        } else {
            [[0., 0.], [0., 1.], [1., 1.], [1., 0.]]
        };
        vertices.extend(positions.into_iter().zip(uvs).map(|(position, uv)| Vertex {
            position,
            uv1: [0.; 2],
            normal,
            uv,
            joints: [0; 4],
            color: [u16::MAX; 4],
            weights: [1., 0., 0., 0.],
            tangent: [0., 0., 0., 1.],
        }));
        indices.extend([0, 1, 2, 0, 2, 3].map(|index| offset + index));
    }
    (vertices, indices)
}

pub(super) fn sphere_geometry() -> (Vec<Vertex>, Vec<u16>) {
    let (rings, segments) = (12, 20);
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for ring in 0..=rings {
        let theta = std::f32::consts::PI * ring as f32 / rings as f32;
        for segment in 0..=segments {
            let phi = std::f32::consts::TAU * segment as f32 / segments as f32;
            let normal = Vec3::new(
                theta.sin() * phi.cos(),
                theta.cos(),
                theta.sin() * phi.sin(),
            );
            vertices.push(Vertex {
                position: (normal * 0.5).to_array(),
                uv: [segment as f32 / segments as f32, ring as f32 / rings as f32],
                joints: [0; 4],
                color: [u16::MAX; 4],
                weights: [1., 0., 0., 0.],
                tangent: [0., 0., 0., 1.],
                uv1: [0.; 2],
                normal: normal.to_array(),
            });
        }
    }
    for ring in 0..rings {
        for segment in 0..segments {
            let a = (ring * (segments + 1) + segment) as u16;
            let b = a + segments as u16 + 1;
            indices.extend([a, a + 1, b, a + 1, b + 1, b]);
        }
    }
    (vertices, indices)
}

/// Fixed topology, Y-axis solids. Capsule radius .25 and straight length .5;
/// cylinder radius .5 and height 1; ring is a torus (major .35, minor .15).
pub(super) fn curved_geometry(kind: &str) -> (Vec<Vertex>, Vec<u16>) {
    let segments = 32;
    let profiles: Vec<(f32, f32, f32, f32)> = match kind {
        "capsule" => (0..=8)
            .map(|i| (i, 0.25))
            .chain((8..=16).map(|i| (i, -0.25)))
            .map(|(i, center)| {
                let t = std::f32::consts::PI * i as f32 / 16.;
                (0.25 * t.sin(), 0.25 * t.cos() + center, t.sin(), t.cos())
            })
            .collect(),
        "ring" => (0..=16)
            .map(|i| {
                let t = std::f32::consts::TAU * i as f32 / 16.;
                (0.35 + 0.15 * t.cos(), 0.15 * t.sin(), t.cos(), t.sin())
            })
            .collect(),
        "cylinder" => vec![
            (0., 0.5, 0., 1.),
            (0.5, 0.5, 0., 1.),
            (0.5, 0.5, 1., 0.),
            (0.5, -0.5, 1., 0.),
            (0.5, -0.5, 0., -1.),
            (0., -0.5, 0., -1.),
        ],
        _ => unreachable!("validated curved primitive"),
    };
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for (row, &(r, y, nr, ny)) in profiles.iter().enumerate() {
        for segment in 0..=segments {
            let phi = std::f32::consts::TAU * segment as f32 / segments as f32;
            vertices.push(Vertex {
                position: [r * phi.cos(), y, r * phi.sin()],
                normal: [nr * phi.cos(), ny, nr * phi.sin()],
                uv: if kind == "cylinder" && ny != 0. {
                    [0.5 + r * phi.cos(), 0.5 + r * phi.sin()]
                } else {
                    [
                        segment as f32 / segments as f32,
                        row as f32 / (profiles.len() - 1) as f32,
                    ]
                },
                uv1: [0.; 2],
                joints: [0; 4],
                color: [u16::MAX; 4],
                weights: [1., 0., 0., 0.],
                tangent: [0., 0., 0., 1.],
            });
        }
    }
    for row in 0..profiles.len() - 1 {
        for segment in 0..segments {
            let a = (row * (segments + 1) + segment) as u16;
            let b = a + (segments + 1) as u16;
            // Ring profile traverses in the opposite orientation to the solids.
            if kind == "ring" {
                indices.extend([a, b, a + 1, a + 1, b, b + 1]);
            } else {
                indices.extend([a, a + 1, b, a + 1, b + 1, b]);
            }
        }
    }
    (vertices, indices)
}
