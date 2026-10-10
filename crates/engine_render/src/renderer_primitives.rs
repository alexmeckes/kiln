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
