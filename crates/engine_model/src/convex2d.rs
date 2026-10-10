//! Shared authored polygon admission. Never repair, reorder or build a hull.

/// Validate a bounded, strictly convex polygon in counter-clockwise order.
///
/// Vertices are finite within ±1000; edges are at least 0.001 units long. Every
/// other vertex must lie strictly to the left of every directed edge. Checking
/// all vertices, rather than only adjacent turns, also rejects self-crossing
/// stars. Double precision keeps admission stable for small edges at large
/// coordinates; runtime geometry continues to use the original f32 vertices.
pub fn validate_convex_polygon2d(vertices: &[[f32; 2]], max_vertices: usize) -> Result<(), String> {
    if !(3..=max_vertices).contains(&vertices.len())
        || vertices
            .iter()
            .flatten()
            .any(|value| !value.is_finite() || value.abs() > 1000.)
    {
        return Err(format!(
            "Convex 2D polygon requires 3..{max_vertices} finite vertices within +/-1000"
        ));
    }
    for index in 0..vertices.len() {
        let next = (index + 1) % vertices.len();
        let a = vertices[index].map(f64::from);
        let b = vertices[next].map(f64::from);
        let edge = [b[0] - a[0], b[1] - a[1]];
        if edge[0] * edge[0] + edge[1] * edge[1] < 0.001f64.powi(2) {
            return Err("Convex 2D polygon edges must be at least 0.001 units long".into());
        }
        for (other, point) in vertices.iter().enumerate() {
            if other == index || other == next {
                continue;
            }
            let offset = [f64::from(point[0]) - a[0], f64::from(point[1]) - a[1]];
            if edge[0] * offset[1] - edge[1] * offset[0] <= 1e-8 {
                return Err("Convex 2D polygon requires counter-clockwise strictly convex vertices without duplicate, collinear or crossing edges".into());
            }
        }
    }
    Ok(())
}
