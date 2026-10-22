//! Bounded authored cubic paths and deterministic distance sampling.
//!
//! Handles are offsets from their point. Baking samples each cubic at uniformly
//! spaced parameter values, then distance queries interpolate that polyline;
//! they do not evaluate the original cubic again. Thus speed is constant along
//! the approximation, whose accuracy is explicitly controlled by subdivision.

use bevy_ecs::prelude::Component;
use serde::{Deserialize, Serialize};

pub const MAX_PATH_POINTS: usize = 128;
pub const MAX_PATH_EDGES: usize = 16_384;
pub const MAX_PATH_COORDINATE: f32 = 100_000.0;
pub const MIN_PATH_SUBDIVISIONS: u16 = 4;
pub const MAX_PATH_SUBDIVISIONS: u16 = 128;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PathDimension {
    Xy,
    #[default]
    Xyz,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PathSampling {
    #[default]
    Clamp,
    Loop,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PathPoint {
    pub position: [f32; 3],
    /// Offset from `position` toward the preceding segment's control point.
    #[serde(default)]
    pub incoming: [f32; 3],
    /// Offset from `position` toward the following segment's control point.
    #[serde(default)]
    pub outgoing: [f32; 3],
}

#[derive(Clone, Debug, Component, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SpatialPath {
    #[serde(default)]
    pub dimension: PathDimension,
    pub points: Vec<PathPoint>,
    #[serde(default)]
    pub closed: bool,
    #[serde(default = "default_subdivisions")]
    pub samples_per_segment: u16,
}

impl Default for SpatialPath {
    fn default() -> Self {
        Self {
            dimension: PathDimension::default(),
            points: Vec::new(),
            closed: false,
            samples_per_segment: default_subdivisions(),
        }
    }
}

fn default_subdivisions() -> u16 {
    32
}

/// Transient acceleration data. Retain it between queries; never checkpoint it.
#[derive(Clone, Debug)]
pub struct BakedPath {
    source: SpatialPath,
    edges: Vec<PathEdge>,
    length: f64,
    terminal: [f32; 3],
}

#[derive(Clone, Debug)]
struct PathEdge {
    start: [f32; 3],
    end: [f32; 3],
    tangent: [f32; 3],
    start_distance: f64,
    end_distance: f64,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PathSample {
    pub position: [f32; 3],
    /// Unit forward tangent of the selected polyline edge.
    pub tangent: [f32; 3],
    /// Effective clamped or wrapped distance, in the authored coordinate frame.
    pub distance: f64,
    pub length: f64,
}

impl SpatialPath {
    pub fn validate(&self) -> Result<(), String> {
        self.validate_fields()?;
        // Every bake includes each endpoint. Different endpoints therefore
        // prove positive length without allocating or rebuilding arc tables.
        let origin = self.points[0].position;
        if self.points.iter().any(|point| point.position != origin) {
            return Ok(());
        }
        // Coincident endpoints may still form a curved loop. Use exactly the
        // bake's f32 sampling rule to reject curves flattened by rounding too.
        for index in 0..self.points.len() - usize::from(!self.closed) {
            let start = self.points[index];
            let end = self.points[(index + 1) % self.points.len()];
            let controls = [
                start.position,
                add(start.position, start.outgoing),
                add(end.position, end.incoming),
                end.position,
            ];
            for step in 1..self.samples_per_segment {
                if cubic(
                    controls,
                    f32::from(step) / f32::from(self.samples_per_segment),
                ) != origin
                {
                    return Ok(());
                }
            }
        }
        Err("spatial path must have positive sampled length".into())
    }

    pub fn bake(&self) -> Result<BakedPath, String> {
        self.validate_fields()?;
        let segment_count = self.points.len() - usize::from(!self.closed);
        let edge_count = segment_count * usize::from(self.samples_per_segment);
        let mut edges = Vec::with_capacity(edge_count);
        let mut length = 0.0;
        let mut terminal = self.points[0].position;
        for index in 0..segment_count {
            let start = self.points[index];
            let end = self.points[(index + 1) % self.points.len()];
            let controls = [
                start.position,
                add(start.position, start.outgoing),
                add(end.position, end.incoming),
                end.position,
            ];
            let mut previous = start.position;
            for step in 1..=self.samples_per_segment {
                // Preserve exact authored endpoints, including the closed seam.
                let position = if step == self.samples_per_segment {
                    end.position
                } else {
                    cubic(
                        controls,
                        f32::from(step) / f32::from(self.samples_per_segment),
                    )
                };
                let delta = subtract(position, previous);
                let edge_length = libm::sqrt(
                    f64::from(delta[0]) * f64::from(delta[0])
                        + f64::from(delta[1]) * f64::from(delta[1])
                        + f64::from(delta[2]) * f64::from(delta[2]),
                );
                let end_distance = length + edge_length;
                // Repeated points have no tangent. Distances smaller than the
                // accumulated f64 resolution likewise cannot own an interval.
                if end_distance > length {
                    let tangent = delta.map(|axis| (f64::from(axis) / edge_length) as f32);
                    edges.push(PathEdge {
                        start: previous,
                        end: position,
                        tangent,
                        start_distance: length,
                        end_distance,
                    });
                    length = end_distance;
                }
                previous = position;
                terminal = position;
            }
        }
        if !length.is_finite() || length <= 0.0 {
            return Err("spatial path must have positive sampled length".into());
        }
        Ok(BakedPath {
            source: self.clone(),
            edges,
            length,
            terminal,
        })
    }

    fn validate_fields(&self) -> Result<(), String> {
        if !(2..=MAX_PATH_POINTS).contains(&self.points.len()) {
            return Err(format!(
                "spatial path requires 2..={MAX_PATH_POINTS} points"
            ));
        }
        if !(MIN_PATH_SUBDIVISIONS..=MAX_PATH_SUBDIVISIONS).contains(&self.samples_per_segment) {
            return Err(format!(
                "spatial path samples_per_segment must be {MIN_PATH_SUBDIVISIONS}..={MAX_PATH_SUBDIVISIONS}"
            ));
        }
        let segment_count = self.points.len() - usize::from(!self.closed);
        if segment_count * usize::from(self.samples_per_segment) > MAX_PATH_EDGES {
            return Err(format!(
                "spatial path exceeds {MAX_PATH_EDGES} sampled edges"
            ));
        }
        for (index, point) in self.points.iter().enumerate() {
            for (name, value) in [
                ("position", point.position),
                ("incoming", point.incoming),
                ("outgoing", point.outgoing),
            ] {
                if value
                    .iter()
                    .any(|axis| !axis.is_finite() || axis.abs() > MAX_PATH_COORDINATE)
                {
                    return Err(format!(
                        "spatial path point {index} {name} must be finite and within +/-{MAX_PATH_COORDINATE}"
                    ));
                }
                if self.dimension == PathDimension::Xy && value[2] != 0.0 {
                    return Err(format!(
                        "XY spatial path point {index} {name} requires zero Z"
                    ));
                }
            }
        }
        Ok(())
    }
}

impl BakedPath {
    pub fn source(&self) -> &SpatialPath {
        &self.source
    }

    pub fn length(&self) -> f64 {
        self.length
    }

    /// Samples in O(log n), without rebuilding or allocating. At an interior
    /// polyline knot the outgoing nonzero edge owns the tangent; the clamped
    /// endpoint uses the final nonzero edge. Looping wraps even an open path,
    /// so authors choose whether that wrap is geometrically continuous.
    pub fn sample(&self, distance: f64, mode: PathSampling) -> Result<PathSample, String> {
        if !distance.is_finite() {
            return Err("spatial path sample distance must be finite".into());
        }
        let distance = match mode {
            PathSampling::Clamp => distance.clamp(0.0, self.length),
            PathSampling::Loop => {
                let remainder = libm::fmod(distance, self.length);
                let wrapped = if remainder < 0.0 {
                    remainder + self.length
                } else {
                    remainder
                };
                // A tiny negative distance can round up to the length.
                if wrapped >= self.length { 0.0 } else { wrapped }
            }
        };
        // Normalize signed zero for JSON/native/Wasm observations.
        let distance = if distance == 0.0 { 0.0 } else { distance };
        if distance == self.length {
            return Ok(PathSample {
                position: self.terminal,
                tangent: self.edges.last().expect("validated positive path").tangent,
                distance,
                length: self.length,
            });
        }
        let index = self
            .edges
            .partition_point(|edge| edge.end_distance <= distance);
        let edge = &self.edges[index];
        let fraction =
            ((distance - edge.start_distance) / (edge.end_distance - edge.start_distance)) as f32;
        Ok(PathSample {
            position: lerp(edge.start, edge.end, fraction),
            tangent: edge.tangent,
            distance,
            length: self.length,
        })
    }
}

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn subtract(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn lerp(a: [f32; 3], b: [f32; 3], fraction: f32) -> [f32; 3] {
    [
        a[0] + (b[0] - a[0]) * fraction,
        a[1] + (b[1] - a[1]) * fraction,
        a[2] + (b[2] - a[2]) * fraction,
    ]
}

fn cubic(points: [[f32; 3]; 4], parameter: f32) -> [f32; 3] {
    let a = lerp(points[0], points[1], parameter);
    let b = lerp(points[1], points[2], parameter);
    let c = lerp(points[2], points[3], parameter);
    lerp(lerp(a, b, parameter), lerp(b, c, parameter), parameter)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(position: [f32; 3]) -> PathPoint {
        PathPoint {
            position,
            ..PathPoint::default()
        }
    }

    fn line() -> SpatialPath {
        SpatialPath {
            dimension: PathDimension::Xy,
            points: vec![point([0.0; 3]), point([10.0, 0.0, 0.0])],
            samples_per_segment: 4,
            ..SpatialPath::default()
        }
    }

    #[test]
    fn source_validation_matches_bake_for_coincident_and_rounded_controls() {
        for position in [0., 100000., f32::from_bits(1)] {
            for handle in [0., f32::from_bits(1), 0.001, 1., -100000.] {
                for subdivisions in [4, 5, 32, 127, 128] {
                    let mut path = line();
                    path.samples_per_segment = subdivisions;
                    path.points[0].position = [position, 0., 0.];
                    path.points[1].position = [position, 0., 0.];
                    path.points[0].outgoing = [handle, 0., 0.];
                    assert_eq!(path.validate().is_ok(), path.bake().is_ok());
                }
            }
        }
    }

    #[test]
    fn straight_distance_clamps_and_preserves_endpoints() {
        let baked = line().bake().unwrap();
        assert_eq!(baked.length(), 10.0);
        assert_eq!(baked.source(), &line());
        for distance in [-100.0, 0.0, 1.0, 2.5, 5.0, 9.0, 10.0, 100.0] {
            let sample = baked.sample(distance, PathSampling::Clamp).unwrap();
            assert_eq!(
                sample.position,
                [distance.clamp(0.0, 10.0) as f32, 0.0, 0.0]
            );
            assert_eq!(sample.tangent, [1.0, 0.0, 0.0]);
            assert_eq!(sample.distance, distance.clamp(0.0, 10.0));
        }
        assert_eq!(
            baked
                .sample(-0.0, PathSampling::Clamp)
                .unwrap()
                .distance
                .to_bits(),
            0
        );
    }

    #[test]
    fn looping_wraps_negative_large_and_boundary_distances() {
        let baked = line().bake().unwrap();
        for (distance, expected) in [(-1.0, 9.0), (-21.0, 9.0), (11.0, 1.0), (20.0, 0.0)] {
            assert_eq!(
                baked.sample(distance, PathSampling::Loop).unwrap().distance,
                expected
            );
        }
        for distance in [-f64::MAX, f64::MAX, -f64::MIN_POSITIVE] {
            let sample = baked.sample(distance, PathSampling::Loop).unwrap();
            assert!(sample.distance >= 0.0 && sample.distance < baked.length());
            assert!(sample.position.iter().all(|value| value.is_finite()));
        }
        for distance in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(baked.sample(distance, PathSampling::Loop).is_err());
            assert!(baked.sample(distance, PathSampling::Clamp).is_err());
        }
    }

    #[test]
    fn cubic_handles_are_offsets_and_queries_follow_baked_edges() {
        let path = SpatialPath {
            points: vec![
                PathPoint {
                    position: [1.0, 2.0, 3.0],
                    outgoing: [0.0, 4.0, 0.0],
                    ..PathPoint::default()
                },
                PathPoint {
                    position: [5.0, 2.0, 7.0],
                    incoming: [0.0, 4.0, 0.0],
                    ..PathPoint::default()
                },
            ],
            samples_per_segment: 4,
            ..SpatialPath::default()
        };
        let baked = path.bake().unwrap();
        assert_eq!(baked.edges.len(), 4);
        assert_eq!(baked.edges[1].end, [3.0, 5.0, 5.0]);
        let first = &baked.edges[0];
        let sample = baked
            .sample(first.end_distance / 2.0, PathSampling::Clamp)
            .unwrap();
        assert_eq!(sample.position, lerp(first.start, first.end, 0.5));
        assert_eq!(sample.tangent, first.tangent);
        assert!((sample.tangent.iter().map(|v| v * v).sum::<f32>() - 1.0).abs() < 1e-6);
        let knot = baked
            .sample(first.end_distance, PathSampling::Clamp)
            .unwrap();
        assert_eq!(knot.position, first.end);
        assert_eq!(knot.tangent, baked.edges[1].tangent);
    }

    #[test]
    fn duplicate_spans_and_zero_endpoint_derivatives_have_valid_tangents() {
        let mut path = line();
        path.points.insert(0, point([0.0; 3]));
        path.points.push(point([10.0, 0.0, 0.0]));
        let baked = path.bake().unwrap();
        assert_eq!(baked.length(), 10.0);
        assert_eq!(baked.edges.len(), 4);
        assert_eq!(
            baked.sample(0.0, PathSampling::Clamp).unwrap().tangent,
            [1.0, 0.0, 0.0]
        );
        assert_eq!(
            baked.sample(10.0, PathSampling::Clamp).unwrap().tangent,
            [1.0, 0.0, 0.0]
        );
        path.closed = true;
        let closed = path.bake().unwrap();
        assert_eq!(closed.length(), 20.0);
        assert_eq!(
            closed.sample(20.0, PathSampling::Clamp).unwrap().position,
            [0.0; 3]
        );
        assert_eq!(
            closed.sample(20.0, PathSampling::Loop).unwrap().tangent,
            [1.0, 0.0, 0.0]
        );
        assert_eq!(
            closed.sample(20.0, PathSampling::Clamp).unwrap().tangent,
            [-1.0, 0.0, 0.0]
        );
    }

    #[test]
    fn rejects_invalid_sources_and_accepts_exact_capacity() {
        let mut path = line();
        path.points[1] = point([0.0; 3]);
        assert!(path.validate().is_err());
        for count in [0, 1, MAX_PATH_POINTS + 1] {
            path.points = vec![point([0.0; 3]); count];
            assert!(path.validate().is_err());
        }
        path = line();
        for subdivision in [0, 3, 129, u16::MAX] {
            path.samples_per_segment = subdivision;
            assert!(path.validate().is_err());
        }
        path.samples_per_segment = MAX_PATH_SUBDIVISIONS;
        path.closed = true;
        path.points = (0..MAX_PATH_POINTS)
            .map(|index| point([index as f32, 0.0, 0.0]))
            .collect();
        let baked = path.bake().unwrap();
        assert_eq!(baked.edges.len(), MAX_PATH_EDGES);
        assert_eq!(baked.length(), 254.0);
        for invalid in [
            f32::NAN,
            f32::INFINITY,
            MAX_PATH_COORDINATE + 1.0,
            -MAX_PATH_COORDINATE - 1.0,
        ] {
            for lane in 0..3 {
                let mut candidate = line();
                match lane {
                    0 => candidate.points[0].position[0] = invalid,
                    1 => candidate.points[0].incoming[0] = invalid,
                    _ => candidate.points[0].outgoing[0] = invalid,
                }
                assert!(candidate.validate().is_err());
            }
        }
    }

    #[test]
    fn xy_checks_unused_handles_and_tiny_nonzero_paths_remain_usable() {
        for lane in 0..3 {
            let mut path = line();
            match lane {
                0 => path.points[0].position[2] = 1.0,
                1 => path.points[0].incoming[2] = 1.0,
                _ => path.points[1].outgoing[2] = 1.0,
            }
            assert!(path.validate().is_err());
            path.dimension = PathDimension::Xyz;
            assert!(path.validate().is_ok());
        }
        let mut tiny = line();
        tiny.points[1].position[0] = f32::from_bits(1);
        let baked = tiny.bake().unwrap();
        assert_eq!(baked.length(), f64::from(f32::from_bits(1)));
        assert_eq!(
            baked.sample(0.0, PathSampling::Clamp).unwrap().tangent,
            [1.0, 0.0, 0.0]
        );
    }

    #[test]
    fn serde_defaults_and_unknown_field_rejection_are_explicit() {
        let path: SpatialPath =
            serde_json::from_str(r#"{"points":[{"position":[0,0,0]},{"position":[1,0,0]}]}"#)
                .unwrap();
        assert_eq!(path.dimension, PathDimension::Xyz);
        assert_eq!(path.samples_per_segment, 32);
        assert!(!path.closed);
        assert_eq!(path.points[0].incoming, [0.0; 3]);
        assert!(path.validate().is_ok());
        assert!(serde_json::from_str::<SpatialPath>(r#"{"points":[],"typo":1}"#).is_err());
        assert!(serde_json::from_str::<PathPoint>(r#"{"position":[0,0,0],"typo":1}"#).is_err());
        assert!(serde_json::from_str::<PathSampling>(r#""wrap""#).is_err());
    }
}
