//! Bounded continuous narrowphase for fixed-frame translating rounded shapes.
use crate::spatial::SpatialDimensions;
use serde::{Deserialize, Serialize};
type V = [f64; 3];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum SweptWorldShape {
    Sphere {
        center: V,
        radius: f64,
    },
    Capsule {
        center: V,
        half_axis: V,
        radius: f64,
    },
    Box {
        center: V,
        edges: [V; 3],
    },
}
impl SweptWorldShape {
    pub(crate) fn center(&self) -> V {
        match self {
            Self::Sphere { center, .. }
            | Self::Capsule { center, .. }
            | Self::Box { center, .. } => *center,
        }
    }
    pub(crate) fn same_frame(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Sphere { radius: a, .. }, Self::Sphere { radius: b, .. }) => a == b,
            (
                Self::Capsule {
                    half_axis: a,
                    radius: ar,
                    ..
                },
                Self::Capsule {
                    half_axis: b,
                    radius: br,
                    ..
                },
            ) => a == b && ar == br,
            (Self::Box { edges: a, .. }, Self::Box { edges: b, .. }) => a == b,
            _ => false,
        }
    }
    pub(crate) fn validate(&self, dimensions: SpatialDimensions) -> Result<(), String> {
        let finite = |v: V| {
            v.iter()
                .all(|x| x.is_finite() && x.abs() <= f32::MAX as f64 * 16.)
        };
        if !finite(self.center()) {
            return Err("Invalid swept shape center".into());
        }
        match self {
            Self::Sphere { radius, .. } | Self::Capsule { radius, .. }
                if !radius.is_finite() || *radius < 0. || *radius > f32::MAX as f64 * 16. =>
            {
                return Err("Invalid swept shape radius".into());
            }
            Self::Capsule { half_axis, .. }
                if !finite(*half_axis)
                    || (dimensions == SpatialDimensions::Xy && half_axis[2] != 0.) =>
            {
                return Err("Invalid swept capsule axis".into());
            }
            Self::Box { edges, .. } => {
                let n = count(dimensions);
                if edges.iter().any(|e| !finite(*e))
                    || (n == 2 && (edges[0][2] != 0. || edges[1][2] != 0.))
                {
                    return Err("Invalid swept box edges".into());
                }
                let mut units = [[0.; 3]; 3];
                for i in 0..n {
                    let length = dot(edges[i], edges[i]).sqrt();
                    if length == 0. {
                        return Err("Singular swept box".into());
                    }
                    units[i] = mul(edges[i], 1. / length);
                }
                let determinant = if n == 2 {
                    cross(units[0], units[1])[2]
                } else {
                    dot(units[0], cross(units[1], units[2]))
                };
                let inverse_norm = if n == 2 {
                    2f64.sqrt() / determinant.abs()
                } else {
                    (dot(cross(units[1], units[2]), cross(units[1], units[2]))
                        + dot(cross(units[2], units[0]), cross(units[2], units[0]))
                        + dot(cross(units[0], units[1]), cross(units[0], units[1])))
                    .sqrt()
                        / determinant.abs()
                };
                if !inverse_norm.is_finite() || inverse_norm > 1e4 {
                    return Err("Ill-conditioned swept box".into());
                }
            }
            _ => {}
        }
        Ok(())
    }
}
fn count(d: SpatialDimensions) -> usize {
    if d == SpatialDimensions::Xy { 2 } else { 3 }
}
fn dot(a: V, b: V) -> f64 {
    a.into_iter().zip(b).map(|(a, b)| a * b).sum()
}
fn mul(a: V, s: f64) -> V {
    a.map(|v| v * s)
}
fn sub(a: V, b: V) -> V {
    std::array::from_fn(|i| a[i] - b[i])
}
fn cross(a: V, b: V) -> V {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// Inclusive normalized time interval. Query must be a sphere or capsule; target
/// must be a sphere or affine box. Frame changes are explicitly rejected.
pub(crate) fn sweep_interval(
    q0: &SweptWorldShape,
    q1: &SweptWorldShape,
    t0: &SweptWorldShape,
    t1: &SweptWorldShape,
    dimensions: SpatialDimensions,
) -> Result<Option<[f64; 2]>, String> {
    for shape in [q0, q1, t0, t1] {
        shape.validate(dimensions)?;
    }
    if !q0.same_frame(q1) || !t0.same_frame(t1) {
        return Err("Swept shape rotation or scale changed".into());
    }
    let (qr, axis) = match q0 {
        SweptWorldShape::Sphere { radius, .. } => (*radius, None),
        SweptWorldShape::Capsule {
            radius, half_axis, ..
        } => (*radius, Some(*half_axis)),
        _ => return Err("Unsupported swept query".into()),
    };
    let mut generators = [[0.; 3]; 4];
    let mut generator_count = 0;
    let radius = match t0 {
        SweptWorldShape::Sphere { radius, .. } => qr + radius,
        SweptWorldShape::Box { edges, .. } => {
            generator_count = count(dimensions);
            generators[..generator_count].copy_from_slice(&edges[..generator_count]);
            qr
        }
        _ => return Err("Unsupported swept target".into()),
    };
    if let Some(axis) = axis
        && dot(axis, axis) > 0.
    {
        generators[generator_count] = axis;
        generator_count += 1;
    }
    let mut origin = sub(q0.center(), t0.center());
    let mut velocity = sub(sub(q1.center(), q0.center()), sub(t1.center(), t0.center()));
    if dimensions == SpatialDimensions::Xy {
        origin[2] = 0.;
        velocity[2] = 0.;
    }
    let mut result: Option<[f64; 2]> = None;
    // Every point of a zonotope has a representation with at most dimension
    // independent free generators. Enumerate its bounded coordinate faces;
    // projection onto each face is affine in time, so feasibility is linear and
    // rounded-distance admission is quadratic. No temporal subdivision occurs.
    for mut code in 0..3usize.pow(generator_count as u32) {
        let mut p = origin;
        let mut free = [0usize; 4];
        let mut k = 0;
        for (i, g) in generators[..generator_count].iter().enumerate() {
            match code % 3 {
                0 => {
                    free[k] = i;
                    k += 1;
                }
                1 => p = sub(p, *g),
                _ => p = sub(p, mul(*g, -1.)),
            }
            code /= 3;
        }
        if k > count(dimensions) {
            continue;
        }
        // Exact linear dependencies add no feature. Near dependencies are a
        // separate numeric admission error: silently skipping them could lose
        // a very thin swept contact region.
        let dependent = match k {
            2 => cross(generators[free[0]], generators[free[1]]) == [0.; 3],
            3 => {
                dot(
                    generators[free[0]],
                    cross(generators[free[1]], generators[free[2]]),
                ) == 0.
            }
            _ => false,
        };
        if dependent {
            continue;
        }
        let mut basis = [[0.; 3]; 3];
        let mut triangular = [[0.; 3]; 3];
        let mut valid = true;
        for j in 0..k {
            let mut v = generators[free[j]];
            // Reorthogonalization avoids squaring the frame condition number.
            for _ in 0..2 {
                for i in 0..j {
                    let r = dot(basis[i], v);
                    triangular[i][j] += r;
                    v = sub(v, mul(basis[i], r));
                }
            }
            triangular[j][j] = dot(v, v).sqrt();
            if triangular[j][j] <= dot(generators[free[j]], generators[free[j]]).sqrt() * 1e-14 {
                return Err("Numerically degenerate swept feature frame".into());
            }
            basis[j] = mul(v, 1. / triangular[j][j]);
        }
        let mut a = [0.; 3];
        let mut b = [0.; 3];
        for i in (0..k).rev() {
            a[i] = dot(basis[i], p);
            b[i] = dot(basis[i], velocity);
            for j in i + 1..k {
                a[i] -= triangular[i][j] * a[j];
                b[i] -= triangular[i][j] * b[j];
            }
            a[i] /= triangular[i][i];
            b[i] /= triangular[i][i];
        }
        let mut interval = [0f64, 1f64];
        for i in 0..k {
            if b[i] == 0. {
                if a[i].abs() > 1. {
                    valid = false;
                    break;
                }
            } else {
                let x = (-1. - a[i]) / b[i];
                let y = (1. - a[i]) / b[i];
                interval[0] = interval[0].max(x.min(y));
                interval[1] = interval[1].min(x.max(y));
            }
            p = sub(p, mul(generators[free[i]], a[i]));
        }
        if !valid || interval[0] > interval[1] {
            continue;
        }
        let mut v = velocity;
        for i in 0..k {
            v = sub(v, mul(generators[free[i]], b[i]));
        }
        // Full rank projection is exactly zero; avoid residual cancellation
        // making point-containment fail for zero-radius queries.
        if k == count(dimensions) {
            p = [0.; 3];
            v = [0.; 3];
        }
        let speed2 = dot(v, v);
        if speed2 == 0. {
            if dot(p, p) > radius * radius {
                continue;
            }
        } else {
            let middle = -dot(p, v) / speed2;
            let closest = sub(p, mul(v, -middle));
            let remaining = radius * radius - dot(closest, closest);
            if remaining < 0. {
                continue;
            }
            let width = (remaining / speed2).sqrt();
            interval[0] = interval[0].max(middle - width);
            interval[1] = interval[1].min(middle + width);
        }
        if interval[0] <= interval[1] {
            match &mut result {
                Some(r) => {
                    r[0] = r[0].min(interval[0]);
                    r[1] = r[1].max(interval[1]);
                }
                None => result = Some(interval),
            }
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sphere(center: V, radius: f64) -> SweptWorldShape {
        SweptWorldShape::Sphere { center, radius }
    }
    fn box_at(center: V, edges: [V; 3]) -> SweptWorldShape {
        SweptWorldShape::Box { center, edges }
    }
    fn unit_box() -> SweptWorldShape {
        box_at([0.; 3], [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]])
    }
    fn check(actual: Option<[f64; 2]>, expected: [f64; 2]) {
        let actual = actual.unwrap();
        for i in 0..2 {
            assert!(
                (actual[i] - expected[i]).abs() < 1e-10,
                "{actual:?} != {expected:?}"
            );
        }
    }
    #[test]
    fn moving_spheres_use_relative_motion() {
        check(
            sweep_interval(
                &sphere([-4., 0., 0.], 1.),
                &sphere([4., 0., 0.], 1.),
                &sphere([2., 0., 0.], 1.),
                &sphere([-2., 0., 0.], 1.),
                SpatialDimensions::Xyz,
            )
            .unwrap(),
            [1. / 3., 2. / 3.],
        );
    }
    #[test]
    fn thin_box_high_speed() {
        let target = box_at([0.; 3], [[1e-6, 0., 0.], [0., 1., 0.], [0., 0., 1.]]);
        check(
            sweep_interval(
                &sphere([-1e6, 0., 0.], 0.),
                &sphere([1e6, 0., 0.], 0.),
                &target,
                &target,
                SpatialDimensions::Xyz,
            )
            .unwrap(),
            [0.5 - 5e-13, 0.5 + 5e-13],
        );
    }
    #[test]
    fn tangent_and_aabb_corner_miss() {
        let target = unit_box();
        check(
            sweep_interval(
                &sphere([-3., 2., 0.], 1.),
                &sphere([3., 2., 0.], 1.),
                &target,
                &target,
                SpatialDimensions::Xyz,
            )
            .unwrap(),
            [1. / 3., 2. / 3.],
        );
        let q = sphere([1.8, 1.8, 0.], 1.);
        assert_eq!(
            sweep_interval(&q, &q, &target, &target, SpatialDimensions::Xyz).unwrap(),
            None
        );
        check(
            sweep_interval(
                &sphere([-2., 1., 0.], 0.),
                &sphere([2., 1., 0.], 0.),
                &sphere([0.; 3], 1.),
                &sphere([0.; 3], 1.),
                SpatialDimensions::Xyz,
            )
            .unwrap(),
            [0.5, 0.5],
        );
    }
    #[test]
    fn capsule_corner_and_planar_projection() {
        let capsule = |x| SweptWorldShape::Capsule {
            center: [x, 2.5, 0.],
            half_axis: [0., 1., 0.],
            radius: 1.,
        };
        let reach = (0.75f64).sqrt();
        let target = unit_box();
        check(
            sweep_interval(
                &capsule(-4.),
                &capsule(4.),
                &target,
                &target,
                SpatialDimensions::Xyz,
            )
            .unwrap(),
            [(3. - reach) / 8., (5. + reach) / 8.],
        );
        let a = sphere([-4., 0., 100.], 1.);
        let b = sphere([4., 0., 100.], 1.);
        check(
            sweep_interval(&a, &b, &target, &target, SpatialDimensions::Xy).unwrap(),
            [0.25, 0.75],
        );
        assert_eq!(
            sweep_interval(&a, &b, &target, &target, SpatialDimensions::Xyz).unwrap(),
            None
        );
    }
    #[test]
    fn affine_box_and_small_generators() {
        let target = box_at(
            [0.; 3],
            [[1e-20, 0., 0.], [0.5e-20, 1e-20, 0.], [0., 0., 1e-20]],
        );
        let a = sphere([-4e-20, 0., 0.], 0.);
        let b = sphere([4e-20, 0., 0.], 0.);
        check(
            sweep_interval(&a, &b, &target, &target, SpatialDimensions::Xyz).unwrap(),
            [0.375, 0.625],
        );
        let a = sphere([-f32::MAX as f64, 0., 0.], 0.);
        let b = sphere([f32::MAX as f64, 0., 0.], 0.);
        assert!(
            sweep_interval(&a, &b, &unit_box(), &unit_box(), SpatialDimensions::Xyz)
                .unwrap()
                .is_some()
        );
    }
    #[test]
    fn rejects_frame_change_and_unbounded_restore() {
        let a = sphere([0.; 3], 1.);
        let b = sphere([0.; 3], 2.);
        assert!(sweep_interval(&a, &b, &a, &a, SpatialDimensions::Xyz).is_err());
        assert!(
            sphere([f64::MAX, 0., 0.], 1.)
                .validate(SpatialDimensions::Xyz)
                .is_err()
        );
    }
    #[test]
    fn near_dependent_feature_rejects_instead_of_losing_sliver() {
        let a = SweptWorldShape::Capsule {
            center: [-2., 0., 0.],
            half_axis: [1e12, 1e-3, 0.],
            radius: 0.,
        };
        let b = SweptWorldShape::Capsule {
            center: [2., 0., 0.],
            half_axis: [1e12, 1e-3, 0.],
            radius: 0.,
        };
        let target = box_at([0.; 3], [[1e-12, 0., 0.], [0., 1e-12, 0.], [0., 0., 1e-12]]);
        assert!(
            sweep_interval(&a, &b, &target, &target, SpatialDimensions::Xyz)
                .unwrap_err()
                .contains("degenerate")
        );
        // Exactly dependent capsule and box axes remain supported.
        let a = SweptWorldShape::Capsule {
            center: [0.; 3],
            half_axis: [1e12, 0., 0.],
            radius: 0.,
        };
        assert!(
            sweep_interval(&a, &a, &target, &target, SpatialDimensions::Xyz)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn randomized_independent_static_distance_reference() {
        let mut seed = 0x734a8bcde1234567u64;
        let mut random = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            ((seed >> 32) as f64 / u32::MAX as f64) * 2. - 1.
        };
        for dimensions in [SpatialDimensions::Xy, SpatialDimensions::Xyz] {
            let n = count(dimensions);
            for case in 0..96 {
                let from = [
                    random() * 4.,
                    random() * 4.,
                    if n == 3 { random() * 4. } else { 0. },
                ];
                let to = [
                    random() * 4.,
                    random() * 4.,
                    if n == 3 { random() * 4. } else { 0. },
                ];
                let axis = if case % 3 == 0 {
                    [0.; 3]
                } else {
                    [
                        random() * 2.,
                        random() * 2.,
                        if n == 3 { random() * 2. } else { 0. },
                    ]
                };
                let radius = 0.05 + (random() + 1.) * 0.4;
                let query = |center| SweptWorldShape::Capsule {
                    center,
                    half_axis: axis,
                    radius,
                };
                let target = if case % 2 == 0 {
                    unit_box()
                } else {
                    sphere([0.; 3], 0.75)
                };
                let interval =
                    sweep_interval(&query(from), &query(to), &target, &target, dimensions).unwrap();
                for step in 0..=128 {
                    let time = step as f64 / 128.;
                    let center =
                        std::array::from_fn::<_, 3, _>(|i| from[i] + (to[i] - from[i]) * time);
                    // Independent scalar minimization of segment-to-solid
                    // distance, with analytic point-to-AABB/sphere distances.
                    let distance = |u: f64| {
                        let p = std::array::from_fn::<_, 3, _>(|i| center[i] + axis[i] * u);
                        if case % 2 == 0 {
                            (0..n)
                                .map(|i| (p[i].abs() - 1.).max(0.).powi(2))
                                .sum::<f64>()
                                .sqrt()
                        } else {
                            (dot(p, p).sqrt() - 0.75).max(0.)
                        }
                    };
                    let (mut lo, mut hi) = (-1., 1.);
                    for _ in 0..80 {
                        let a = (2. * lo + hi) / 3.;
                        let b = (lo + 2. * hi) / 3.;
                        if distance(a) < distance(b) {
                            hi = b;
                        } else {
                            lo = a;
                        }
                    }
                    let separation = distance((lo + hi) * 0.5) - radius;
                    if separation.abs() > 1e-8 {
                        let reported = interval.is_some_and(|r| time >= r[0] && time <= r[1]);
                        assert_eq!(
                            reported,
                            separation < 0.,
                            "case {case}, dimensions {dimensions:?}, time {time}, separation {separation}, interval {interval:?}"
                        );
                    }
                }
            }
        }
    }
}
