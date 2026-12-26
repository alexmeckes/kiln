//! Bounded, incarnation-pinned one-step kinematic movement. Dimensional adapters
//! own solver admission; restore validates historical intent without executing it.
use crate::{EngineBuilder, EngineWorld, MAX_TICK, deferred_commands::EntityLifetime};
use serde::{Deserialize, Serialize};

pub const MAX_KINEMATIC_COMMANDS: usize = 128;
pub const fn kinematic_commands_name<const D: u8>() -> &'static str {
    if D == 2 {
        "engine.physics2d.kinematic_commands@1"
    } else {
        "engine.physics.kinematic_commands@1"
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KinematicPose {
    pub translation: [f32; 3],
    /// Normalized world-space XYZW quaternion; XY requires X=Y=0.
    pub rotation: [f32; 4],
}
impl KinematicPose {
    pub fn validate<const D: u8>(&self) -> Result<(), String> {
        let norm: f32 = self.rotation.iter().map(|v| v * v).sum();
        if ![2, 3].contains(&D)
            || !self
                .translation
                .iter()
                .all(|v| v.is_finite() && v.abs() <= 100000.)
            || !self.rotation.iter().all(|v| v.is_finite())
            || (norm - 1.).abs() > 0.0001
            || (D == 2
                && (self.translation[2] != 0. || self.rotation[0] != 0. || self.rotation[1] != 0.))
        {
            return Err("Kinematic pose requires bounded world coordinates and normalized dimensional rotation".into());
        }
        Ok(())
    }
}
/// Solids that may stop one commanded platform move. Character controllers never
/// do, and ordinary masks, sensors and pair exceptions always apply first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PlatformObstacles {
    /// Every solid the platform can collide with.
    #[default]
    All,
    /// Only solids whose collision memberships intersect this nonzero mask.
    Groups { memberships: u32 },
    /// Follow the requested path. The game owns any contact response.
    Ignore,
}
// Serde's internally tagged unit variants ignore additional fields. Decode
// empty struct variants so a misplaced mask fails closed.
impl<'de> Deserialize<'de> for PlatformObstacles {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
        enum Wire {
            All {},
            Groups { memberships: u32 },
            Ignore {},
        }
        Ok(match Wire::deserialize(deserializer)? {
            Wire::All {} => Self::All,
            Wire::Groups { memberships } => Self::Groups { memberships },
            Wire::Ignore {} => Self::Ignore,
        })
    }
}
impl PlatformObstacles {
    pub fn admits(&self, memberships: u32) -> bool {
        match self {
            Self::All => true,
            Self::Groups { memberships: mask } => mask & memberships != 0,
            Self::Ignore => false,
        }
    }
    fn is_all(&self) -> bool {
        *self == Self::All
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum KinematicCommand {
    /// Reach this world pose at the end of the next accepted solver step.
    MoveTo { pose: KinematicPose },
    /// Sweep the current collider without rotation. Margin backs off along the
    /// displacement, in world meters; overlap at the start stops immediately.
    MoveAndCollide { displacement: [f32; 3], margin: f32 },
    /// Resolve bounded sliding before publishing this boundary's endpoint target.
    MoveAndSlide {
        displacement: [f32; 3],
        margin: f32,
        max_slides: u8,
    },
    /// Collision-aware piecewise turn, preserving winding through bounded solver steps.
    MoveAndRotate {
        request: crate::rotation_move::RotationMove,
    },
    /// Collision-aware marked-platform motion; resolved velocity feeds character carry.
    MovePlatform {
        request: crate::rotation_move::RotationMove,
        #[serde(default, skip_serializing_if = "PlatformObstacles::is_all")]
        obstacles: PlatformObstacles,
    },
    /// Explicit bounded correction from the current boundary. Only a completely
    /// satisfied recovery is published, as a zero-velocity placement.
    Recover {
        clearance: f32,
        max_distance: f32,
        max_iterations: u8,
    },
    /// Set this world pose before integration, with zero travel velocity.
    Teleport { pose: KinematicPose },
}
impl KinematicCommand {
    /// Absolute target when present; relative sweeps resolve from the next boundary.
    pub fn pose(&self) -> Option<&KinematicPose> {
        match self {
            Self::MoveTo { pose } | Self::Teleport { pose } => Some(pose),
            Self::MoveAndCollide { .. }
            | Self::MoveAndSlide { .. }
            | Self::MoveAndRotate { .. }
            | Self::MovePlatform { .. }
            | Self::Recover { .. } => None,
        }
    }
    pub fn validate<const D: u8>(&self) -> Result<(), String> {
        match self {
            Self::MoveTo { pose } | Self::Teleport { pose } => pose.validate::<D>(),
            Self::MoveAndRotate { request } => request.validate::<D>(),
            Self::Recover {
                clearance,
                max_distance,
                max_iterations,
            } => crate::recovery_test::RecoveryTest {
                from: KinematicPose {
                    translation: [0.; 3],
                    rotation: [0., 0., 0., 1.],
                },
                clearance: *clearance,
                max_distance: *max_distance,
                max_iterations: *max_iterations,
            }
            .validate::<D>(),
            Self::MovePlatform { request, obstacles } => {
                request.validate::<D>()?;
                if *obstacles == (PlatformObstacles::Groups { memberships: 0 }) {
                    return Err("Platform obstacle groups require a nonzero mask".into());
                }
                // XYZ admits any unit axis here; the physics adapter keeps
                // upright platforms on +Y and reserves the rest for tilting ones.
                if request.pivot != [0.; 3]
                    || (D == 2 && request.axis != [0., 0., 1.])
                    || request.angle.abs() > std::f32::consts::PI / 16.
                {
                    return Err("Platform motion requires a centered pivot, +Z (XY) or unit XYZ axis, and a turn at most pi/16".into());
                }
                Ok(())
            }
            Self::MoveAndSlide {
                displacement,
                margin,
                max_slides,
            } => {
                Self::MoveAndCollide {
                    displacement: *displacement,
                    margin: *margin,
                }
                .validate::<D>()?;
                if !(1..=crate::slide_test::MAX_SLIDE_SEGMENTS).contains(max_slides) {
                    return Err("Slide requires 1..16 sweep samples".into());
                }
                Ok(())
            }
            Self::MoveAndCollide {
                displacement,
                margin,
            } => {
                if ![2, 3].contains(&D)
                    || !vector::<D>(displacement, 100000.)
                    || !margin.is_finite()
                    || !(0. ..=1.).contains(margin)
                {
                    return Err(
                        "Kinematic sweep requires bounded dimensional displacement and margin 0..1"
                            .into(),
                    );
                }
                Ok(())
            }
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct KinematicCommandId(u64);
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KinematicOutcome {
    Applied,
    Cancelled,
    TargetExpired,
    UnsupportedBody,
    VelocityOutOfRange,
    PoseOutOfRange,
    QueryFailed,
    RecoveryUnresolved,
    Superseded,
}
fn vector<const D: u8>(value: &[f32; 3], bound: f32) -> bool {
    value.iter().all(|v| v.is_finite() && v.abs() <= bound) && (D != 2 || value[2] == 0.)
}
/// Historical collision observation, never a live reference to follow after a save.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KinematicHit {
    pub collider: EntityLifetime,
    /// Fraction of the original requested displacement at geometric impact.
    pub fraction: f32,
    /// World-space point on the blocking collider and its outward unit normal.
    pub point: [f32; 3],
    pub normal: [f32; 3],
    pub started_overlapping: bool,
}
impl KinematicHit {
    #[doc(hidden)]
    pub fn validate<const D: u8>(&self) -> Result<(), String> {
        let norm: f32 = self.normal.iter().map(|v| v * v).sum();
        if !self.fraction.is_finite()
            || !(0. ..=1.).contains(&self.fraction)
            || !vector::<D>(&self.point, 1_000_000_000.)
            || !vector::<D>(&self.normal, 1.001)
            || (norm - 1.).abs() > 0.001
            || (self.started_overlapping && self.fraction != 0.)
        {
            return Err("Invalid kinematic collision observation".into());
        }
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KinematicSweep {
    pub start: [f32; 3],
    pub travel: [f32; 3],
    pub remainder: [f32; 3],
    pub hit: Option<KinematicHit>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KinematicMotion {
    pub end: KinematicPose,
    /// Solver velocity during this step; the command holds at its endpoint afterwards.
    pub linear: [f32; 3],
    pub angular: [f32; 3],
    pub sweep: Option<KinematicSweep>,
    /// Pre-integration geometric plan, distinct from solved motion and impulses.
    #[serde(default)]
    pub slide: Option<crate::slide_test::SlideTestResult>,
    #[serde(default)]
    pub rotation: Option<crate::rotation_move::RotationMoveResult>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KinematicRecord {
    pub id: KinematicCommandId,
    pub target: EntityLifetime,
    pub command: KinematicCommand,
    pub outcome: Option<KinematicOutcome>,
    pub motion: Option<KinematicMotion>,
    /// Complete historical recovery observation, including an unresolved attempt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery: Option<crate::recovery_test::RecoveryTestResult>,
}
#[doc(hidden)]
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KinematicCommands<const D: u8> {
    pub serial: u64,
    pub records: Vec<KinematicRecord>,
}
#[doc(hidden)]
pub fn validate<const D: u8>(state: &KinematicCommands<D>) -> Result<(), String> {
    if ![2, 3].contains(&D)
        || state.serial > MAX_TICK
        || state.records.len() > MAX_KINEMATIC_COMMANDS
    {
        return Err("Kinematic command capacity exceeded".into());
    }
    if state.records.is_empty() {
        return Ok(());
    }
    let mut last = 0;
    for r in &state.records {
        r.command.validate::<D>()?;
        if r.id.0 <= last || r.id.0 > state.serial {
            return Err("Invalid kinematic command sequence".into());
        }
        last = r.id.0;
        if (r.outcome == Some(KinematicOutcome::Applied)) != r.motion.is_some() {
            return Err("Kinematic receipt/motion mismatch".into());
        }
        match (&r.command, &r.recovery) {
            (
                KinematicCommand::Recover {
                    clearance,
                    max_distance,
                    max_iterations,
                },
                Some(result),
            ) => {
                let request = crate::recovery_test::RecoveryTest {
                    from: result.from.clone(),
                    clearance: *clearance,
                    max_distance: *max_distance,
                    max_iterations: *max_iterations,
                };
                result.validate::<D>(&request)?;
                if result.target != r.target
                    || (result.unresolved
                        && r.outcome != Some(KinematicOutcome::RecoveryUnresolved))
                    || (!result.unresolved
                        && !matches!(
                            r.outcome,
                            Some(KinematicOutcome::Applied | KinematicOutcome::Superseded)
                        ))
                    || r.motion.as_ref().is_some_and(|m| {
                        !crate::rotation_move::same_pose(&m.end, &result.end)
                            || m.linear != [0.; 3]
                            || m.angular != [0.; 3]
                    })
                {
                    return Err("Kinematic recovery receipt mismatch".into());
                }
            }
            (_, Some(_)) => return Err("Recovery observation on another command".into()),
            (KinematicCommand::Recover { .. }, None)
                if r.outcome == Some(KinematicOutcome::Applied) =>
            {
                return Err("Missing recovery observation".into());
            }
            (_, None) if r.outcome == Some(KinematicOutcome::RecoveryUnresolved) => {
                return Err("Missing unresolved recovery".into());
            }
            _ => {}
        }
        if let Some(m) = &r.motion {
            m.end.validate::<D>()?;
            crate::body_controls::BodyCommand::SetVelocity {
                linear: m.linear,
                angular: m.angular,
            }
            .validate::<D>()?;
            match (&r.command, &m.sweep) {
                (KinematicCommand::MoveAndCollide { displacement, .. }, Some(sweep)) => {
                    if !vector::<D>(&sweep.start, 100000.)
                        || !vector::<D>(&sweep.travel, 100000.)
                        || !vector::<D>(&sweep.remainder, 100000.)
                        || (0..3).any(|i| {
                            sweep.travel[i] != m.end.translation[i] - sweep.start[i]
                                || sweep.remainder[i] != displacement[i] - sweep.travel[i]
                        })
                    {
                        return Err(
                            "Kinematic sweep travel/remainder disagrees with sampled endpoint"
                                .into(),
                        );
                    }
                    if let Some(hit) = &sweep.hit {
                        hit.validate::<D>()?;
                        if hit.collider.entity_id == r.target.entity_id {
                            return Err("Kinematic sweep cannot hit itself".into());
                        }
                    }
                }
                (KinematicCommand::MoveAndCollide { .. }, None) | (_, Some(_)) => {
                    return Err("Kinematic command/sweep receipt mismatch".into());
                }
                (_, None) => {}
            }
            match (&r.command, &m.slide) {
                (
                    KinematicCommand::MoveAndSlide {
                        displacement,
                        margin,
                        max_slides,
                    },
                    Some(slide),
                ) => {
                    slide.validate::<D>()?;
                    if slide.target != r.target
                        || slide.request.displacement != *displacement
                        || slide.request.margin != *margin
                        || slide.request.max_slides != *max_slides
                        || slide.end != m.end
                        || m.angular != [0.; 3]
                    {
                        return Err("Kinematic command/slide receipt mismatch".into());
                    }
                }
                (KinematicCommand::MoveAndSlide { .. }, None) | (_, Some(_)) => {
                    return Err("Kinematic command/slide receipt mismatch".into());
                }
                (_, None) => {}
            }
            match (&r.command, &m.rotation) {
                (
                    KinematicCommand::MoveAndRotate { request }
                    | KinematicCommand::MovePlatform { request, .. },
                    Some(rotation),
                ) => {
                    rotation.validate::<D>()?;
                    if (matches!(r.command, KinematicCommand::MovePlatform { .. })
                        && (rotation.steps != 1 || (D == 2 && rotation.local_com != [0.; 3])))
                        || &rotation.request != request
                        || rotation.path.body != r.target
                        || !crate::rotation_move::same_pose(&rotation.end(), &m.end)
                    {
                        return Err("Kinematic command/rotation receipt mismatch".into());
                    }
                    if matches!(
                        r.command,
                        KinematicCommand::MovePlatform {
                            obstacles: PlatformObstacles::Ignore,
                            ..
                        }
                    ) && (rotation.pair_tests != 0 || rotation.hit.is_some())
                    {
                        return Err("Unobstructed platform move reports a collision".into());
                    }
                }
                (
                    KinematicCommand::MoveAndRotate { .. } | KinematicCommand::MovePlatform { .. },
                    None,
                )
                | (_, Some(_)) => {
                    return Err("Kinematic command/rotation receipt mismatch".into());
                }
                (_, None) => {}
            }
            if matches!(r.command, KinematicCommand::Teleport { .. })
                && (m.linear != [0.; 3] || m.angular != [0.; 3])
            {
                return Err("Teleport receipt contains travel velocity".into());
            }
        }
    }
    Ok(())
}
#[inline(never)]
fn kinematic_contract_descriptor(dimension: u8, coordinated_batches: &str) -> serde_json::Value {
    const _: () = assert!(MAX_KINEMATIC_COMMANDS == 128);
    let mut v = engine_model::parse_static_json(
        r#"{
        "version":13,"dimension":0,
        "coordinated_batches":"",
        "batch_member_conflicts":"reject_while_pending",
        "commands":["move_to","move_and_collide","move_and_slide","move_and_rotate","move_platform","recover","teleport"],
        "max_commands":128,
        "timing":"next_positive_solver_step","authority":"ordinary_kinematic_or_explicit_platform_move",
        "coordinates":"world_xyz_xy_z_zero","completion":"one_step_then_hold",
        "receipts":"explicit_acknowledgement",
        "recovery_command":{"command":"Recover","authority":"ordinary_kinematic_or_resting_platform","publication":"satisfied_only_zero_velocity_placement","unresolved":"receipt_without_motion","implicit":false},
        "platform_move":{
            "function":"queue_platform_move","command":"MovePlatform",
            "authority":"resting_marked_kinematic_box","pivot":"centered_com",
            "axis":"","max_angle":0,
            "path":"single_resolved_com_segment_over_full_tick",
            "obstacles":{"function":"queue_platform_move_with","all":"default_every_colliding_solid","groups":"nonzero_memberships_mask_after_ordinary_filters","ignore":"follow_request_game_owned_contact"},
            "characters":"excluded_from_platform_plan_explicit_swept_carry_and_push",
            "rider_obstruction":"receipt_game_owned_policy","batches":"ordinary_members_only"
        },
        "rotation_move":{
            "command":"MoveAndRotate","request":"engine_core::rotation_move::RotationMove",
            "max_solver_steps":32,"subdivision":"shared_angle_dependent_pi_over_16","path":"piecewise_linear_com_signed_short_turns",
            "blockers":"reconciled_stationary_snapshot","max_pair_tests":65536,"max_samples":65536,
            "receipt":"retained_segments_and_winning_pair_observation",
            "initial_contact":"certified_separation_or_stop","overflow":"reject_before_movement"
        },
        "rotation_sweep":{
            "function":"test_rotation_sweep",
            "initial_contact":"stop_by_default_or_certified_separation",
            "movement_initial_contact":"certified_separation",
            "work":"contact_samples_and_support_point_extrema_share_max_samples",
            "request":"engine_core::rotation_sweep::RotationSweep",
            "result":"engine_core::rotation_sweep::RotationSweepResult",
            "state":"read_only_admitted_physics_snapshot",
            "motion":"two_explicit_translating_pivots_with_fixed_world_axes",
            "max_angle_radians":0,"max_pivot_meters":1000,
            "max_pair_tests":65536,"max_samples":65536,
            "contact_tolerance_meters":0.0001,
            "overflow":"error_never_partial_success","response":"caller_owned"
        },
        "relative_motion":{
            "function":"test_relative_motion",
            "request":"engine_core::relative_motion::RelativeMotionTest",
            "result":"engine_core::relative_motion::RelativeMotionResult",
            "state":"read_only_admitted_physics_snapshot",
            "trajectories":"two_explicit_fixed_orientation_translations_over_unit_interval",
            "geometry":"convex_or_compound_both_bodies",
            "filters":"either_inactive_sensor_mutual_groups_or_pair_exception",
            "max_pair_tests":65536,"overflow":"error_never_partial_success",
            "response":"caller_owned_no_motion_applied"
        },
        "slide_test":{
            "function":"test_slide","request":"engine_core::slide_test::SlideTest",
            "result":"engine_core::slide_test::SlideTestResult",
            "state":"read_only_admitted_physics_snapshot","max_slides":16,
            "tolerance_meters":0.00001,"penetration":"stop_without_recovery",
            "execution":"one_step_endpoint_target_not_piecewise_solver_impulses",
            "remaining":"projected_unconsumed_displacement"
        },
        "recovery_test":{
            "function":"test_recovery",
            "request":"engine_core::recovery_test::RecoveryTest",
            "result":"engine_core::recovery_test::RecoveryTestResult",
            "state":"read_only_admitted_physics_snapshot",
            "correction":"explicit_translation_suggestion_not_swept_or_applied",
            "max_contacts":64,"max_iterations":16,"max_pair_tests":65536,
            "clearance_meters":[0,1],"max_distance_meters":10,
            "tolerance_meters":0.00001,
            "overflow":"error_never_partial_success"
        },
        "motion_test":{
            "function":"test_motion",
            "request":"engine_core::motion_test::MotionTest",
            "result":"engine_core::motion_test::MotionTestResult",
            "state":"read_only_admitted_physics_snapshot",
            "source":"incarnation_pinned_nonsensor_convex_or_compound",
            "pose":"explicit_world_origin_and_orientation_admitted_scale",
            "authority":"query_only_no_velocity_or_movement_admission"
        },
        "sweep":{
            "geometry":"admitted_collider_convex_or_compound_fixed_orientation",
            "blockers":"reconciled_stationary_snapshot",
            "filters":"source_collision_masks_pair_exclusions_enabled_nonsensors",
            "margin":"backoff_along_displacement_0_to_1_meters",
            "penetration":"stop_without_recovery",
            "touching":"allow_tangential_or_separating_motion",
            "hit_identity":"historical_entity_incarnation"
        }
    }"#,
    );
    v["dimension"] = dimension.into();
    v["coordinated_batches"] = coordinated_batches.into();
    v["platform_move"]["axis"] = (if dimension == 2 { "+Z" } else { "+Y" }).into();
    if dimension == 3 {
        v["platform_move"]["tilting"] = engine_model::parse_static_json(
            r#"{"opt_in":"engine.character_platform@1/tilting","authority":"resting_marked_kinematic_box_or_compound","pivot":"body_origin","axis":"any_unit","center_of_mass":"any_derived_from_parts","rider_obstruction":"support_stays_solid"}"#,
        );
    }
    v["platform_move"]["max_angle"] = (std::f32::consts::PI / 16.).into();
    v["rotation_sweep"]["max_angle_radians"] = std::f32::consts::TAU.into();
    v
}

#[doc(hidden)]
pub fn register_kinematic_commands<const D: u8>(b: &mut EngineBuilder) -> Result<(), String> {
    b.register_resource(
        kinematic_commands_name::<D>(),
        KinematicCommands::<D>::default(),
        validate::<D>,
    )?;
    b.registry
        .resources
        .get_mut(kinematic_commands_name::<D>())
        .unwrap()
        .descriptor["kinematic_contract"] =
        kinematic_contract_descriptor(D, crate::kinematic_batches::kinematic_batches_name::<D>());
    b.add_resource_gated_restore_validator::<KinematicCommands<D>>(|w| {
        let s = w
            .resource::<KinematicCommands<D>>()
            .ok_or("Missing kinematic commands")?;
        validate(s)?;
        for r in &s.records {
            w.validate_entity_lifetime_history(&r.target)?;
            if let Some(recovery) = &r.recovery {
                for c in recovery
                    .initial_contacts
                    .iter()
                    .chain(&recovery.remaining_contacts)
                {
                    w.validate_entity_lifetime_history(&c.collider)?;
                }
            }
            if let Some(rotation) = r.motion.as_ref().and_then(|m| m.rotation.as_ref())
                && let Some(hit) = &rotation.hit
            {
                hit.validate_history::<D>(w)?;
            }
            if let Some(slide) = r.motion.as_ref().and_then(|m| m.slide.as_ref()) {
                for segment in &slide.segments {
                    if let Some(hit) = &segment.motion.hit {
                        w.validate_entity_lifetime_history(&hit.collider)?;
                    }
                }
            }
            if let Some(hit) = r
                .motion
                .as_ref()
                .and_then(|m| m.sweep.as_ref())
                .and_then(|s| s.hit.as_ref())
            {
                w.validate_entity_lifetime_history(&hit.collider)?;
            }
        }
        Ok(())
    });
    Ok(())
}
#[doc(hidden)]
pub fn enqueue<const D: u8>(
    w: &mut EngineWorld,
    target: &EntityLifetime,
    command: KinematicCommand,
) -> Result<KinematicCommandId, String> {
    command.validate::<D>()?;
    if crate::kinematic_batches::reserved::<D>(w, &target.entity_id) {
        return Err("Target belongs to a pending kinematic batch".into());
    }
    if w.entity_lifetime(&target.entity_id).as_ref() != Some(target) {
        return Err("Kinematic target incarnation expired".into());
    }
    let id = {
        let current = w
            .resource::<KinematicCommands<D>>()
            .ok_or("Missing dimensional physics plugin")?;
        if ![2, 3].contains(&D) || current.records.len() >= MAX_KINEMATIC_COMMANDS {
            return Err("Kinematic command capacity exceeded".into());
        }
        let next_serial = current
            .serial
            .checked_add(1)
            .filter(|v| *v <= MAX_TICK)
            .ok_or("Kinematic command IDs exhausted")?;
        if current
            .records
            .last()
            .is_some_and(|r| r.id.0 >= next_serial)
        {
            return Err("Invalid kinematic command sequence".into());
        }
        KinematicCommandId(next_serial)
    };
    let state = w.resource_mut::<KinematicCommands<D>>().unwrap();
    state.serial = id.0;
    state.records.push(KinematicRecord {
        id,
        target: target.clone(),
        command,
        outcome: None,
        motion: None,
        recovery: None,
    });
    Ok(id)
}
pub fn kinematic_command_record<const D: u8>(
    w: &EngineWorld,
    id: KinematicCommandId,
) -> Option<&KinematicRecord> {
    let records = &w.resource::<KinematicCommands<D>>()?.records;
    records
        .binary_search_by_key(&id.0, |r| r.id.0)
        .ok()
        .map(|idx| &records[idx])
}
pub fn cancel_kinematic_command<const D: u8>(
    w: &mut EngineWorld,
    id: KinematicCommandId,
) -> Result<bool, String> {
    let idx = {
        let state = w
            .resource::<KinematicCommands<D>>()
            .ok_or("Unknown kinematic command")?;
        let idx = state
            .records
            .binary_search_by_key(&id.0, |r| r.id.0)
            .map_err(|_| "Unknown kinematic command")?;
        if state.records[idx].outcome.is_some() {
            return Ok(false);
        }
        idx
    };
    w.resource_mut::<KinematicCommands<D>>().unwrap().records[idx].outcome =
        Some(KinematicOutcome::Cancelled);
    Ok(true)
}
pub fn acknowledge_kinematic_command<const D: u8>(
    w: &mut EngineWorld,
    id: KinematicCommandId,
) -> Result<(), String> {
    let idx = {
        let state = w
            .resource::<KinematicCommands<D>>()
            .ok_or("Missing kinematic commands")?;
        let idx = state
            .records
            .binary_search_by_key(&id.0, |r| r.id.0)
            .map_err(|_| "Unknown kinematic command")?;
        if state.records[idx].outcome.is_none() {
            return Err("Kinematic command is pending".into());
        }
        idx
    };
    w.resource_mut::<KinematicCommands<D>>()
        .unwrap()
        .records
        .remove(idx);
    Ok(())
}

/// Maximum solver rotation subdivision steps required by eligible pending commands.
#[doc(hidden)]
pub fn pending_rotation_steps<const D: u8>(
    world: &EngineWorld,
    controls: &KinematicCommands<D>,
    eligible: impl Fn(&EngineWorld, &str) -> bool,
    batch_steps: usize,
) -> usize {
    controls
        .records
        .iter()
        .filter(|r| {
            r.outcome.is_none()
                && world.entity_lifetime(&r.target.entity_id).as_ref() == Some(&r.target)
                && eligible(world, &r.target.entity_id)
                && world.is_entity_active(&r.target.entity_id)
        })
        .filter_map(|r| match &r.command {
            KinematicCommand::MoveAndRotate { request } => {
                Some(crate::rotation_move::rotation_move_steps(request.angle))
            }
            _ => None,
        })
        .max()
        .unwrap_or(1)
        .max(batch_steps)
}

/// Populate `outcome` and `motion` on a completed kinematic command record, computing
/// sweep travel/remainder when applicable.
#[doc(hidden)]
pub fn finish_record(
    record: &mut KinematicRecord,
    end: KinematicPose,
    linear: [f32; 3],
    angular: [f32; 3],
    mut sweep: Option<KinematicSweep>,
    slide: Option<crate::slide_test::SlideTestResult>,
    rotation: Option<crate::rotation_move::RotationMoveResult>,
) {
    record.outcome = Some(KinematicOutcome::Applied);
    if let Some(s) = &mut sweep {
        let KinematicCommand::MoveAndCollide { displacement, .. } = &record.command else {
            unreachable!()
        };
        for (i, requested) in displacement.iter().enumerate() {
            s.travel[i] = end.translation[i] - s.start[i];
            s.remainder[i] = requested - s.travel[i];
        }
    }
    record.motion = Some(KinematicMotion {
        end,
        linear,
        angular,
        sweep,
        slide,
        rotation,
    });
}
