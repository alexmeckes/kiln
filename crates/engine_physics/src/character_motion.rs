//! Explicit per-tick planar displacement authority for upright capsule characters.
//! Requests are intent; only the ordinary physics step writes physical transforms.
use super::*;
use engine_core::{MAX_TICK, TICK_HZ};
use glam::{Quat, Vec2};

pub const CHARACTER_MOTION: &str = "engine.character_motion@1";
const MAX_DISPLACEMENT: f32 = 2.;
const BLOCKED_PROGRESS_EPSILON: f32 = 1.0e-5;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CharacterMotionRequest {
    pub tick: u64,
    /// World meters this tick. Y must be exactly zero; jump/gravity own vertical motion.
    pub displacement: [f32; 3],
    /// World-Y yaw applied after sweeping. Upright capsule geometry is yaw invariant.
    pub delta_yaw: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CharacterMotionReceipt {
    pub tick: u64,
    pub requested_displacement: [f32; 3],
    /// Actual world end minus start, including gravity, steps and depenetration.
    pub applied_displacement: [f32; 3],
    /// Signed requested minus actual X/Z. This can be negative due to external movement.
    pub planar_residual: [f32; 2],
    /// Requested-direction progress fell short by > 1e-5 world meters.
    /// Not a contact detector, collision cause, or scalar speed measurement.
    pub blocked: bool,
    /// Accepted turn, not a principal-angle measurement of the resulting quaternion.
    pub delta_yaw: f32,
    pub start_translation: [f32; 3],
    pub end_translation: [f32; 3],
    pub start_rotation: [f32; 4],
    pub end_rotation: [f32; 4],
}

#[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CharacterMotion {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request: Option<CharacterMotionRequest>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receipt: Option<CharacterMotionReceipt>,
}

fn validate_request(request: &CharacterMotionRequest) -> Result<(), String> {
    if request.tick > MAX_TICK
        || request.displacement[1] != 0.
        || request
            .displacement
            .iter()
            .any(|v| !finite_range(*v, -MAX_DISPLACEMENT, MAX_DISPLACEMENT))
        || !finite_range(
            request.delta_yaw,
            -engine_features::MAX_ROOT_MOTION_YAW,
            engine_features::MAX_ROOT_MOTION_YAW,
        )
    {
        return Err("Character motion requires a bounded tick, finite planar world displacement (Y=0, components +/-2m), and yaw within +/-tau".into());
    }
    Ok(())
}

fn speed_admission(
    request: &CharacterMotionRequest,
    config: &CharacterController,
) -> Result<(), String> {
    let distance = Vec2::new(request.displacement[0], request.displacement[2]).length();
    let maximum = config.max_speed * (1. / TICK_HZ as f32);
    // This is input admission for arithmetic roundoff, not checkpoint equality
    // tolerance or silent speed clamping. Zero maximum admits exactly zero.
    let epsilon = maximum * (8. * f32::EPSILON);
    if !maximum.is_finite()
        || maximum < 0.
        || (maximum == 0. && (request.displacement[0] != 0. || request.displacement[2] != 0.))
        || distance > maximum + epsilon
    {
        return Err("Character motion displacement exceeds max_speed / tick_hz".into());
    }
    Ok(())
}

pub(crate) fn turned_rotation(rotation: [f32; 4], delta_yaw: f32) -> [f32; 4] {
    if delta_yaw == 0. {
        return rotation;
    }
    (Quat::from_rotation_y(delta_yaw) * Quat::from_array(rotation))
        .normalize()
        .to_array()
}

fn residual(request: [f32; 3], applied: [f32; 3]) -> ([f32; 2], bool) {
    let shortfall = [request[0] - applied[0], request[2] - applied[2]];
    let direction = Vec2::new(request[0], request[2]);
    let length = direction.length();
    let blocked = length > 0.
        && direction.dot(Vec2::from_array(shortfall)) / length > BLOCKED_PROGRESS_EPSILON;
    (shortfall, blocked)
}

pub(crate) fn validate_receipt(receipt: &CharacterMotionReceipt) -> Result<(), String> {
    validate_request(&CharacterMotionRequest {
        tick: receipt.tick,
        displacement: receipt.requested_displacement,
        delta_yaw: receipt.delta_yaw,
    })?;
    if receipt
        .start_translation
        .iter()
        .chain(&receipt.end_translation)
        .any(|v| !finite_range(*v, -100_000., 100_000.))
        || receipt
            .applied_displacement
            .iter()
            .any(|v| !finite_range(*v, -200_000., 200_000.))
        || receipt
            .planar_residual
            .iter()
            .any(|v| !finite_range(*v, -200_002., 200_002.))
        || [receipt.start_rotation, receipt.end_rotation]
            .iter()
            .any(|q| {
                let q = Quat::from_array(*q);
                !q.is_finite() || (q.length_squared() - 1.).abs() > 1.0e-4
            })
    {
        return Err("Character motion receipt contains invalid transforms/displacements".into());
    }
    let applied =
        std::array::from_fn(|axis| receipt.end_translation[axis] - receipt.start_translation[axis]);
    let (shortfall, blocked) = residual(receipt.requested_displacement, applied);
    if receipt.applied_displacement != applied
        || receipt.planar_residual != shortfall
        || receipt.blocked != blocked
        || receipt.end_rotation != turned_rotation(receipt.start_rotation, receipt.delta_yaw)
    {
        return Err("Character motion receipt disagrees with its exact endpoint arithmetic".into());
    }
    Ok(())
}

fn validate_component(value: &CharacterMotion) -> Result<(), String> {
    if let Some(request) = &value.request {
        validate_request(request)?;
    }
    if let Some(receipt) = &value.receipt {
        validate_receipt(receipt)?;
    }
    Ok(())
}

pub(crate) fn validate_live(world: &EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<CharacterMotion>() {
        return Ok(());
    }
    let physics = world.resource::<PhysicsState>();
    for (handle, motion) in world.iter_handles::<CharacterMotion>() {
        validate_component(motion)?;
        let config = world
            .get_by_handle::<CharacterController>(handle)
            .ok_or("Character motion requires a character controller")?;
        let motor = world
            .get_by_handle::<CharacterMotor>(handle)
            .ok_or("Character motion requires a character motor")?;
        if motor.desired_velocity != [0.; 2] {
            return Err(
                "Character displacement mode conflicts with nonzero desired_velocity".into(),
            );
        }
        if let Some(request) = &motion.request {
            if request.tick != world.tick()
                || motion
                    .receipt
                    .as_ref()
                    .is_some_and(|r| r.tick >= request.tick)
            {
                return Err(
                    "Character motion request must target the current unconsumed tick".into(),
                );
            }
            speed_admission(request, config)?;
        }
        if motion.receipt.as_ref().is_some_and(|r| {
            r.tick >= world.tick()
                || (r.tick.checked_add(1) != Some(world.tick())
                    && !physics
                        .and_then(|p| {
                            let id = world.entity_id(handle)?;
                            p.links.get_by_handle_checked(handle, id)
                        })
                        .is_some_and(|link| link.motion_suspended))
        }) {
            return Err("Character motion receipt must identify the last completed tick or explicitly suspended physics history".into());
        }
    }
    Ok(())
}

/// Submit once before `physics.step`. This helper neither converts body dimensions
/// into motion scale nor writes a transform. Keep the visual rig separate.
pub fn submit_character_motion(
    world: &mut EngineWorld,
    id: &str,
    request: CharacterMotionRequest,
) -> Result<(), String> {
    let handle = world
        .entity_handle(id)
        .ok_or("Entity has no character displacement mode")?;
    submit_character_motion_by_handle(world, handle, request)
}

pub(crate) fn submit_character_motion_by_handle(
    world: &mut EngineWorld,
    handle: EntityHandle,
    request: CharacterMotionRequest,
) -> Result<(), String> {
    validate_request(&request)?;
    let motion = world
        .get_by_handle::<CharacterMotion>(handle)
        .ok_or("Entity has no character displacement mode")?;
    let config = world
        .get_by_handle::<CharacterController>(handle)
        .ok_or("Character motion requires a controller")?;
    let motor = world
        .get_by_handle::<CharacterMotor>(handle)
        .ok_or("Character motion requires a motor")?;
    if request.tick != world.tick()
        || motion.request.is_some()
        || motion
            .receipt
            .as_ref()
            .is_some_and(|r| r.tick >= request.tick)
    {
        return Err("Character motion submission is stale, future, duplicate, or after this tick's physics consumption".into());
    }
    if motor.desired_velocity != [0.; 2] {
        return Err("Character displacement mode conflicts with nonzero desired_velocity".into());
    }
    speed_admission(&request, config)?;
    world
        .get_mut_by_handle::<CharacterMotion>(handle)
        .unwrap()
        .request = Some(request);
    Ok(())
}

pub(crate) struct PendingMotion {
    pub handle: EntityHandle,
    pub request: CharacterMotionRequest,
    pub start_translation: [f32; 3],
    pub start_rotation: [f32; 4],
}

#[derive(Default)]
struct PublishMotionScratch {
    receipts: Vec<(EntityHandle, CharacterMotionReceipt)>,
    dirty_motion_links: Vec<u32>,
    next_receipt_links: Vec<u32>,
    pending_links: Vec<(u32, usize)>,
}

std::thread_local! {
    static PUBLISH_MOTION_SCRATCH: std::cell::RefCell<PublishMotionScratch> =
        std::cell::RefCell::new(PublishMotionScratch::default());
}

/// Read actual post-pipeline endpoints; never pretend a controller's requested
/// target equals the final body position. Legacy bodies retain no receipt fields.
pub(crate) fn publish(world: &mut EngineWorld, pending: &[PendingMotion]) -> Result<(), String> {
    let has_component = world.has_component_type::<CharacterMotion>();
    if pending.is_empty()
        && !has_component
        && world
            .resource::<PhysicsState>()
            .is_some_and(|p| p.clean_no_motion_receipts)
    {
        return Ok(());
    }
    // Inactive bodies do not step. Retain their exact receipt in both the
    // component and physics authority until they next consume fresh intent.
    let frozen: std::collections::BTreeSet<EntityHandle> = if has_component {
        world
            .iter_views_with::<CharacterMotion>()
            .filter(|(view, _)| !view.is_active())
            .map(|(view, _)| view.handle())
            .collect()
    } else {
        std::collections::BTreeSet::new()
    };
    let mut scratch = PUBLISH_MOTION_SCRATCH.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| std::mem::take(&mut *s))
            .unwrap_or_default()
    });
    scratch.receipts.clear();
    scratch.dirty_motion_links.clear();
    scratch.next_receipt_links.clear();
    scratch.pending_links.clear();

    let result: Result<(), String> = (|| {
        let physics = world
            .resource_mut::<PhysicsState>()
            .ok_or("Missing physics state")?;
        for (p_idx, item) in pending.iter().enumerate() {
            let link_idx = physics
                .links
                .index_by_handle_trusted(item.handle)
                .ok_or("Missing character body link")?;
            scratch.pending_links.push((link_idx as u32, p_idx));
        }
        if !physics.motion_receipt_links_valid {
            // First tick after restore, clone, or structural body change: scan once to
            // establish the exact set of links carrying motion receipts.
            for (idx, entry) in physics.links.entries_mut().iter_mut().enumerate() {
                let idx_u32 = idx as u32;
                let link = &mut entry.value;
                let is_frozen = entry.handle.is_some_and(|h| frozen.contains(&h));
                if !is_frozen {
                    let will_overwrite = scratch
                        .pending_links
                        .iter()
                        .any(|&(p_link, _)| p_link == idx_u32);
                    if !will_overwrite && (link.motion_receipt.is_some() || link.motion_suspended) {
                        link.motion_receipt = None;
                        link.motion_suspended = false;
                        scratch.dirty_motion_links.push(idx_u32);
                    }
                } else {
                    let has_receipt = link.motion_receipt.is_some();
                    if link.motion_suspended != has_receipt {
                        link.motion_suspended = has_receipt;
                        scratch.dirty_motion_links.push(idx_u32);
                    }
                    if has_receipt {
                        scratch.next_receipt_links.push(idx_u32);
                    }
                }
            }
            physics.motion_receipt_links_valid = true;
        } else if !physics.motion_receipt_links.is_empty() {
            for i in 0..physics.motion_receipt_links.len() {
                let link_idx = physics.motion_receipt_links[i];
                let entry = physics.links.get_index_mut(link_idx as usize);
                let link = &mut entry.value;
                let is_frozen = entry.handle.is_some_and(|h| frozen.contains(&h));
                if !is_frozen {
                    let will_overwrite = scratch
                        .pending_links
                        .iter()
                        .any(|&(p_link, _)| p_link == link_idx);
                    if !will_overwrite && (link.motion_receipt.is_some() || link.motion_suspended) {
                        link.motion_receipt = None;
                        link.motion_suspended = false;
                        scratch.dirty_motion_links.push(link_idx);
                    }
                } else {
                    let has_receipt = link.motion_receipt.is_some();
                    if link.motion_suspended != has_receipt {
                        link.motion_suspended = has_receipt;
                        scratch.dirty_motion_links.push(link_idx);
                    }
                    if has_receipt {
                        scratch.next_receipt_links.push(link_idx);
                    }
                }
            }
        }
        for &(link_idx_u32, p_idx) in &scratch.pending_links {
            let pending_item = &pending[p_idx];
            let link = &mut physics.links.get_index_mut(link_idx_u32 as usize).value;
            let end = &link.last_transform;
            let applied = std::array::from_fn(|axis| {
                end.translation[axis] - pending_item.start_translation[axis]
            });
            let (planar_residual, blocked) = residual(pending_item.request.displacement, applied);
            let receipt = CharacterMotionReceipt {
                tick: pending_item.request.tick,
                requested_displacement: pending_item.request.displacement,
                applied_displacement: applied,
                planar_residual,
                blocked,
                delta_yaw: pending_item.request.delta_yaw,
                start_translation: pending_item.start_translation,
                end_translation: end.translation,
                start_rotation: pending_item.start_rotation,
                end_rotation: end.rotation,
            };
            validate_receipt(&receipt)?;
            if let Some(existing) = &mut link.motion_receipt {
                **existing = receipt.clone();
            } else {
                link.motion_receipt = Some(Box::new(receipt.clone()));
            }
            link.motion_suspended = false;
            scratch.next_receipt_links.push(link_idx_u32);
            scratch.dirty_motion_links.push(link_idx_u32);
            scratch.receipts.push((pending_item.handle, receipt));
        }
        scratch.next_receipt_links.sort_unstable();
        scratch.next_receipt_links.dedup();
        physics.clean_no_motion_receipts = scratch.next_receipt_links.is_empty();
        physics.motion_receipt_links.clear();
        physics
            .motion_receipt_links
            .extend_from_slice(&scratch.next_receipt_links);
        if !scratch.dirty_motion_links.is_empty() {
            for &link_idx in &scratch.dirty_motion_links {
                if physics.live_dirty_links.binary_search(&link_idx).is_err() {
                    physics.live_dirty_links.push(link_idx);
                }
            }
            physics.live_dirty_links.sort_unstable();
            physics.live_dirty_links.dedup();
        }
        for (handle, receipt) in scratch.receipts.drain(..) {
            if let Some(motion) = world.get_mut_by_handle::<CharacterMotion>(handle) {
                motion.request = None;
                motion.receipt = Some(receipt);
            } else {
                let id = world
                    .entity_id(handle)
                    .ok_or("Missing character entity id")?
                    .to_owned();
                world.insert(
                    &id,
                    CharacterMotion {
                        request: None,
                        receipt: Some(receipt),
                    },
                )?;
            }
        }
        Ok(())
    })();

    scratch.receipts.clear();
    scratch.dirty_motion_links.clear();
    scratch.next_receipt_links.clear();
    scratch.pending_links.clear();
    PUBLISH_MOTION_SCRATCH.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = scratch;
        }
    });
    result
}

pub(crate) fn validate_restored(world: &EngineWorld) -> Result<(), String> {
    let physics = world
        .resource::<PhysicsState>()
        .ok_or("Missing physics state")?;
    let has_motion = world.has_component_type::<CharacterMotion>();
    if !has_motion && physics.clean_no_motion_receipts {
        return Ok(());
    }
    for entry in physics.links.entries() {
        let link = &entry.value;
        let component = if has_motion {
            entry
                .handle
                .filter(|&h| world.entity_id(h) == Some(entry.id.as_str()))
                .map_or_else(
                    || world.get::<CharacterMotion>(&entry.id),
                    |h| world.get_by_handle::<CharacterMotion>(h),
                )
        } else {
            None
        };
        if component.and_then(|motion| motion.receipt.as_ref()) != link.motion_receipt.as_deref() {
            return Err("Character motion receipt differs from exact physics history".into());
        }
        if let Some(receipt) = link.motion_receipt.as_deref()
            && (!link.character
                || receipt.end_translation != link.last_transform.translation
                || receipt.end_rotation != link.last_transform.rotation)
        {
            return Err("Character motion receipt endpoint differs from physical authority".into());
        }
    }
    Ok(())
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<CharacterMotion>(CHARACTER_MOTION, json!({
        "requires": [CHARACTER_CONTROLLER, CHARACTER_MOTOR],
        "description": "Explicit planar displacement mode. No request means zero authored motion plus normal gravity/jump; never falls back to desired_velocity. Physics consumes one current-tick request, then publishes actual endpoint accounting.",
        "fields": {
            "request": {
                "type": "object_or_null",
                "fields": {
                    "tick": {"type": "integer", "minimum": 0, "maximum": MAX_TICK},
                    "displacement": {
                        "type": "number_array",
                        "length": 3,
                        "minimum": -MAX_DISPLACEMENT,
                        "maximum": MAX_DISPLACEMENT,
                        "description": "World metres; Y exactly zero. Planar length <= max_speed/60 plus relative 8*float32epsilon input admission tolerance; max_speed zero admits exactly zero."
                    },
                    "delta_yaw": {
                        "type": "number",
                        "minimum": -engine_features::MAX_ROOT_MOTION_YAW,
                        "maximum": engine_features::MAX_ROOT_MOTION_YAW,
                        "description": "World-Y radians after sweep; upright capsule yaw is collision invariant."
                    }
                }
            },
            "receipt": {
                "scope": "runtime",
                "type": "object_or_null",
                "description": "Exact requested/applied/endpoints/yaw and signed XZ residual. Actual displacement includes gravity, steps and depenetration. Cached independently by physics; restore never repeats the sweep.",
                "fields": {
                    "tick": {"type": "integer", "minimum": 0, "maximum": MAX_TICK},
                    "requested_displacement": {"type": "number_array", "length": 3},
                    "applied_displacement": {"type": "number_array", "length": 3},
                    "planar_residual": {"type": "number_array", "length": 2},
                    "blocked": {
                        "type": "boolean",
                        "description": "Requested-direction projected shortfall exceeds 1e-5m. Not a contact detector, scalar speed measurement, or attribution of collision cause."
                    },
                    "delta_yaw": {"type": "number"},
                    "start_translation": {"type": "number_array", "length": 3},
                    "end_translation": {"type": "number_array", "length": 3},
                    "start_rotation": {"type": "number_array", "length": 4},
                    "end_rotation": {"type": "number_array", "length": 4}
                }
            }
        },
        "lifecycle": "Use submit_character_motion before physics.step. Requests are current-tick only and consumed once. Saved pending current-tick requests resume once; stale/future/duplicate requests fail. Empty late-added mode initializes next tick. Output edits or removal after physics.step fail exact restore validation."
    }), validate_component)?;
    builder.register_component_clock_fields::<CharacterMotion>(
        CHARACTER_MOTION,
        engine_core::ClockFields::new(&["/request/tick", "/receipt/tick"]),
    )?;
    builder
        .model_registry_mut()
        .register_context_scene_validator("engine.physics.character_motion@1", |context| {
            let scene = context.scene();
            let mut errors = Vec::new();
            for (id, entity) in &scene.entities {
                let Some(motion) = entity
                    .components
                    .get(CHARACTER_MOTION)
                    .and_then(|value| CharacterMotion::deserialize(value).ok())
                else {
                    continue;
                };
                let Some(controller_value) = entity.components.get(CHARACTER_CONTROLLER) else {
                    continue;
                };
                let controller = if let Some(live) =
                    context.runtime_component::<CharacterController>(id, CHARACTER_CONTROLLER)
                {
                    std::borrow::Cow::Borrowed(live)
                } else {
                    let Ok(decoded) = CharacterController::deserialize(controller_value) else {
                        continue;
                    };
                    std::borrow::Cow::Owned(decoded)
                };
                let Some(motor) = entity
                    .components
                    .get(CHARACTER_MOTOR)
                    .and_then(|value| CharacterMotor::deserialize(value).ok())
                else {
                    continue;
                };
                let result = if motor.desired_velocity != [0.; 2] {
                    Err(
                        "Character displacement mode conflicts with nonzero desired_velocity"
                            .into(),
                    )
                } else if let Some(request) = &motion.request {
                    speed_admission(request, &controller)
                } else {
                    Ok(())
                };
                if let Err(message) = result {
                    errors.push(engine_model::Diagnostic::new(
                        "physics_character_motion",
                        format!("/entities/{id}/components/{CHARACTER_MOTION}"),
                        message,
                    ));
                }
            }
            errors
        })?;
    Ok(())
}
