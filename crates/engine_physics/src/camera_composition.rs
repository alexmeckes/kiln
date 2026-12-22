//! Final composed-camera sphere protection against the completed physics frame.
//! This is a fixed-budget presentation resolver, not a path planner/depenetrator.
use crate::{
    ConvexShape3d, OverlapQuery3d, PhysicsState, QueryFilter3d, ShapeCastQuery3d, ShapeHit3d,
    ShapeQuery3d,
};
use engine_core::{EngineBuilder, EngineWorld, Plugin, SystemDescriptor, TickContext};
use engine_features::{
    CAMERA_COMPOSITION, CAMERA_COMPOSITION_OBSTRUCTION, CameraCompositionObstructionConfig,
    CameraCompositionObstructionHit, CameraCompositionObstructionReceipt,
    CameraCompositionObstructionState, camera_composition_cut_read, camera_view_at_eye,
    camera_view_eye, validate_camera_composition_obstruction_state,
};
use glam::Vec3;

/// Install last, after FeaturesPlugin, CameraCompositionPlugin, PhysicsPlugin
/// and PhysicsCameraPlugin. Disabled until explicitly configured.
pub struct PhysicsCameraCompositionPlugin;
struct CameraCompositionObstructionContract;
impl Plugin for PhysicsCameraCompositionPlugin {
    fn build(&self, b: &mut EngineBuilder) -> Result<(), String> {
        let systems = b.catalog()["systems"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        for name in [
            "features.camera_composition",
            "physics.step",
            "physics.camera_obstruction",
        ] {
            if !systems.iter().any(|s| s["name"] == name) {
                return Err(format!(
                    "Install FeaturesPlugin, CameraCompositionPlugin, PhysicsPlugin and PhysicsCameraPlugin before PhysicsCameraCompositionPlugin (missing {name})"
                ));
            }
        }
        b.register_resource(
            CAMERA_COMPOSITION_OBSTRUCTION,
            CameraCompositionObstructionState::default(),
            validate_camera_composition_obstruction_state,
        )?;
        b.register_extension("engine.camera_composition_obstruction_contract@1", serde_json::json!({
            "resource":CAMERA_COMPOSITION_OBSTRUCTION,
            "policy":"explicit optional fixed sphere; no provider configuration inference",
            "schedule":"after completed physics and composition including impulses; positive gameplay samples only",
            "queries":"target-to-eye, prior-eye-to-candidate, final sightline and temporal verification, final eye overlap",
            "recovery":"outward distance per tick; cuts/projection/policy changes reset history",
            "presentation":"snap to completed resolved view while receipt exists",
            "limits":"sphere only, no whole-frustum protection, moving-obstacle sweep or depenetration; unresolved cases explicit",
            "exclusions":"at most 64 historical UUID selections, absent entities ignored",
            "restore":"validate historical receipts; never query current geometry",
            "maximum_bytes":engine_features::MAX_CAMERA_COMPOSITION_OBSTRUCTION_BYTES,
            "api":["configure_camera_composition_obstruction","camera_composition_obstruction_observation"]
        }), CameraCompositionObstructionContract)?;
        b.add_parallel_write_system_when(
            SystemDescriptor::new("physics.camera_composition_obstruction")
                .after("physics.step")
                .after("physics.camera_obstruction")
                .after("features.camera_composition")
                .reads(engine_core::system_access::ENTITIES)
                .reads(CAMERA_COMPOSITION)
                .reads(crate::PHYSICS_STATE)
                .reads(engine_features::FOLLOW_CAMERA)
                .reads(engine_features::FOLLOW_CAMERA_STATE)
                .reads(engine_features::CAMERA_SHAKE3D)
                .reads(engine_features::CAMERA_OBSTRUCTION_STATE)
                .reads("engine.transform3d@1")
                .writes(CAMERA_COMPOSITION_OBSTRUCTION),
            |w, ctx| {
                ctx.dt > 0.
                    && w.resource::<CameraCompositionObstructionState>()
                        .is_none_or(|s| s.config.is_some() || s.receipt.is_some())
            },
            update_parallel,
        )?;
        b.add_restore_validator(validate_world);
        Ok(())
    }
}
fn validate_world(w: &EngineWorld) -> Result<(), String> {
    let s = w
        .resource::<CameraCompositionObstructionState>()
        .ok_or("Final camera state missing")?;
    validate_camera_composition_obstruction_state(s)?;
    if (s.config.is_some() || s.receipt.is_some())
        && w.iter::<engine_core::Camera2d>().next().is_some()
    {
        return Err("Final camera obstruction supports follow cameras only".into());
    }
    Ok(())
}
fn query_read(
    w: &engine_core::ReadWorld<'_>,
    c: &CameraCompositionObstructionConfig,
    eye: [f32; 3],
) -> Result<ShapeQuery3d, String> {
    let mut excluded_entities = Vec::new();
    for id in &c.exclude {
        if w.contains(id)? {
            excluded_entities.push(id.clone());
        }
    }
    Ok(ShapeQuery3d {
        shape: ConvexShape3d::Sphere { radius: c.radius },
        position: eye,
        filter: QueryFilter3d {
            excluded_entities,
            ..Default::default()
        },
        ..Default::default()
    })
}
fn cast_read(
    w: &engine_core::ReadWorld<'_>,
    c: &CameraCompositionObstructionConfig,
    from: [f32; 3],
    to: [f32; 3],
) -> Result<Option<ShapeHit3d>, String> {
    let delta = Vec3::from_array(to) - Vec3::from_array(from);
    let distance = delta.length();
    crate::queries::shape_cast_read(
        w,
        &ShapeCastQuery3d {
            query: query_read(w, c, from)?,
            direction: if distance > 0. {
                (delta / distance).to_array()
            } else {
                [0., 0., 1.]
            },
            max_distance: distance,
        },
    )
}
fn hit(h: ShapeHit3d) -> CameraCompositionObstructionHit {
    CameraCompositionObstructionHit {
        entity_id: h.entity_id,
        distance: h.distance,
        point: h.point,
        normal: h.normal,
        started_overlapping: h.started_overlapping,
    }
}
fn safe_distance(
    hit: &Option<ShapeHit3d>,
    distance: f32,
    c: &CameraCompositionObstructionConfig,
) -> (f32, bool) {
    let safe = hit
        .as_ref()
        .map_or(distance, |h| (h.distance - c.margin).max(0.));
    let minimum = c.min_distance.min(distance);
    (safe.max(minimum).min(distance), safe < minimum)
}
fn update_parallel(
    w: &engine_core::ReadWorld<'_>,
    context: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    if context.dt <= 0. {
        return Ok(());
    }
    let state = w
        .resource::<CameraCompositionObstructionState>()?
        .ok_or("Final camera state missing")?;
    let Some(config) = state.config.clone() else {
        if state.receipt.is_some() {
            let mut next = state.clone();
            next.receipt = None;
            out.set_resource(next)?;
        }
        return Ok(());
    };
    if w.resource::<PhysicsState>()?.is_none() {
        return Err("PhysicsCameraCompositionPlugin requires PhysicsPlugin".into());
    }
    // Read the requested output directly: follow_camera_view already prefers our
    // prior receipt and must never feed that correction back into composition.
    let requested = engine_features::composed_camera_view_read(w)?
        .cloned()
        .or(engine_features::base_follow_camera_view_read(w)?);
    let Some(requested) = requested else {
        if state.receipt.is_some() {
            let mut next = state.clone();
            next.receipt = None;
            out.set_resource(next)?;
        }
        return Ok(());
    };
    let requested_eye = camera_view_eye(&requested);
    if requested
        .target
        .iter()
        .chain(requested_eye.iter())
        .any(|x| !x.is_finite() || x.abs() > 100000.)
    {
        return Err(
            "Final camera obstruction requires target and eye within +/-100000 world meters".into(),
        );
    }
    let cut = camera_composition_cut_read(w)?;
    let previous = state.receipt.as_ref().filter(|r| {
        r.cut == cut
            && r.sampled_config == config
            && r.requested_view.projection == requested.projection
    });
    let previous_eye = previous.map(|r| r.resolved_eye);
    let sightline = cast_read(w, &config, requested.target, requested_eye)?;
    let (mut distance, mut minimum_limited) =
        safe_distance(&sightline, requested.distance, &config);
    let mut recovery_limited = false;
    if let Some(previous) = previous {
        let maximum = previous.resolved_view.distance + config.recovery_per_tick;
        if distance > maximum {
            distance = maximum;
            recovery_limited = true;
        }
    }
    let mut resolved = requested.clone();
    resolved.distance = distance;
    let mut temporal = None;
    let mut temporal_candidate_eye = None;
    if let Some(from) = previous_eye {
        let candidate = camera_view_eye(&resolved);
        temporal_candidate_eye = Some(candidate);
        temporal = cast_read(w, &config, from, candidate)?;
        if let Some(h) = &temporal {
            // A moving obstacle can engulf the old eye. The old position is no
            // longer a safe fallback; permit the sightline solution to escape.
            if !h.started_overlapping {
                let delta = Vec3::from_array(candidate) - Vec3::from_array(from);
                let length = delta.length();
                if length > 0. {
                    let eye = (Vec3::from_array(from)
                        + delta / length * (h.distance - config.margin).max(0.))
                    .to_array();
                    if let Some(view) = camera_view_at_eye(&requested, eye) {
                        resolved = view;
                    }
                }
            }
        }
    }
    // The temporal clamp can leave the original sightline. Recheck that line
    // once, then report any remaining conflict instead of iterating indefinitely.
    let final_line = cast_read(w, &config, resolved.target, camera_view_eye(&resolved))?;
    let (distance, limited) = safe_distance(&final_line, resolved.distance, &config);
    minimum_limited |= limited;
    resolved.distance = distance;
    let resolved_eye = camera_view_eye(&resolved);
    let sightline_unresolved = cast_read(w, &config, resolved.target, resolved_eye)?.is_some();
    let temporal_unresolved = if let Some(from) = previous_eye {
        cast_read(w, &config, from, resolved_eye)?.is_some()
    } else {
        false
    };
    let overlaps = crate::queries::overlap_read(
        w,
        &OverlapQuery3d {
            query: query_read(w, &config, resolved_eye)?,
            limit: 64,
        },
    )?;
    let receipt = CameraCompositionObstructionReceipt {
        sampled_config: config,
        requested_view: requested,
        resolved_view: resolved,
        requested_eye,
        resolved_eye,
        previous_eye,
        temporal_candidate_eye,
        cut,
        sightline_hit: sightline.map(hit),
        temporal_hit: temporal.map(hit),
        minimum_limited,
        recovery_limited,
        sightline_unresolved,
        temporal_unresolved,
        unresolved_overlaps: overlaps.entity_ids,
        overlap_count: overlaps.total_matches,
        overlaps_truncated: overlaps.truncated,
    };
    let candidate = CameraCompositionObstructionState {
        config: state.config.clone(),
        receipt: Some(receipt),
    };
    validate_camera_composition_obstruction_state(&candidate)?;
    out.set_resource(candidate)
}
