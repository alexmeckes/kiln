//! Bounded presentation-only diagnostic geometry. No lifetime or simulation work.
use super::{LineVertex, line, transform::entity_matrix};
use engine_core::RenderEntity;
use engine_model::{DEBUG_CIRCLE_SEGMENTS, MAX_DEBUG_SEGMENTS};
use glam::Vec3;

#[derive(Default)]
pub(super) struct Frame {
    pub depth: Vec<LineVertex>,
    pub overlay: Vec<LineVertex>,
}
pub(super) fn extract(entities: &[RenderEntity]) -> Result<Frame, String> {
    // Count the complete candidate before allocating vertices, even if hidden.
    let mut segments = 0usize;
    for entity in entities {
        if let Some(draw) = &entity.debug_draw {
            draw.validate()?;
            segments = segments.saturating_add(draw.segment_count());
            if segments > MAX_DEBUG_SEGMENTS {
                return Err("Complete presentation exceeds 4096 debug segments".into());
            }
        }
    }
    if segments == 0 {
        return Ok(Frame::default());
    }
    let mut frame = Frame::default();
    for entity in entities.iter().filter(|entity| entity.active) {
        let Some(draw) = &entity.debug_draw else {
            continue;
        };
        let transform = entity_matrix(entity);
        let point = |point: Vec3| -> Result<Vec3, String> {
            let result = if draw.local {
                transform.transform_point3(point)
            } else {
                point
            };
            if result.is_finite() {
                Ok(result)
            } else {
                Err("Debug draw composed points must be finite".into())
            }
        };
        let lines = if draw.depth_test {
            &mut frame.depth
        } else {
            &mut frame.overlay
        };
        for source in &draw.lines {
            line(
                lines,
                point(Vec3::from_array(source.start.map(|v| v as f32)))?,
                point(Vec3::from_array(source.end.map(|v| v as f32)))?,
                source.color.map(|v| v as f32),
            );
        }
        for circle in &draw.circles {
            let center = Vec3::from_array(circle.center.map(|v| v as f32));
            let normal = Vec3::from_array(circle.normal.map(|v| v as f32)).normalize();
            let u = normal.any_orthonormal_vector();
            let v = normal.cross(u);
            let sample = |index: usize| -> Result<Vec3, String> {
                // Close on the identical first point rather than a rounded 2*pi.
                let angle = std::f32::consts::TAU * (index % DEBUG_CIRCLE_SEGMENTS) as f32
                    / DEBUG_CIRCLE_SEGMENTS as f32;
                point(center + (u * angle.cos() + v * angle.sin()) * circle.radius as f32)
            };
            for index in 0..DEBUG_CIRCLE_SEGMENTS {
                line(
                    lines,
                    sample(index)?,
                    sample(index + 1)?,
                    circle.color.map(|v| v as f32),
                );
            }
        }
    }
    Ok(frame)
}
