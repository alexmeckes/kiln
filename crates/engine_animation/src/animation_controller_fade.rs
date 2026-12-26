//! Bounded live outgoing graphs. Interruption retains the existing blend tree,
//! so its clocks keep moving without capturing IK or synthesizing root travel.
use super::runtime::CheckedController;
use super::*;
type Pose = BTreeMap<String, Transform>;
pub(super) const MAX_LIVE_SOURCES: usize = 4;

pub(super) fn validate_shape(fade: &AnimationControllerFade, depth: usize) -> Result<(), String> {
    if fade.transition >= 128 || fade.elapsed_ticks > 3600 || depth > MAX_LIVE_SOURCES {
        return Err("Invalid controller fade or more than four live outgoing sources".into());
    }
    if let Some(source) = &fade.live {
        if depth == MAX_LIVE_SOURCES
            || !fade.from_pose.is_empty()
            || !name(&source.state)
            || source.blend.clips.len() > 32
            || source.previous_clips.len() > 32
        {
            return Err("Live fade requires bounded outgoing clocks and no frozen pose".into());
        }
        if let Some(nested) = &source.fade {
            validate_shape(nested, depth + 1)?;
        }
    } else {
        if fade.from_pose.is_empty() || fade.from_pose.len() > 128 {
            return Err("Frozen fade requires 1..128 joint poses".into());
        }
        for (joint, pose) in &fade.from_pose {
            if !name(joint) {
                return Err("Invalid fade joint name".into());
            }
            crate::rig::validate_pose(pose)?;
        }
    }
    Ok(())
}

pub(super) fn advance(
    controller: &AnimationController,
    rig: &Rig,
    fade: &mut Option<AnimationControllerFade>,
    playing_tick: bool,
) -> Result<(), String> {
    let Some(current) = fade else {
        return Ok(());
    };
    validate_shape(current, 0)?;
    if let Some(source) = &mut current.live {
        let node = controller
            .states
            .get(&source.state)
            .ok_or("Missing outgoing state")?;
        source.previous_clips = source.blend.clips.clone();
        if playing_tick {
            source.blend.clips = advance_clocks(node, rig, &source.previous_clips)?;
        }
        advance(controller, rig, &mut source.fade, playing_tick)?;
    }
    if playing_tick {
        current.elapsed_ticks += 1;
        let transition = controller
            .transitions
            .get(current.transition as usize)
            .ok_or("Unknown outgoing fade transition")?;
        if current.elapsed_ticks >= transition.blend_ticks {
            *fade = None;
        }
    }
    Ok(())
}

pub(super) fn prepare<W: crate::world_read::AnimWorldRead>(
    world: &W,
    checked: &CheckedController<'_>,
    controller: &AnimationController,
    parameters: &AnimationParameters,
    fade: &mut Option<AnimationControllerFade>,
) -> Result<(), String> {
    let Some(current) = fade else {
        return Ok(());
    };
    validate_shape(current, 0)?;
    if let Some(source) = &mut current.live {
        let node = controller
            .states
            .get(&source.state)
            .ok_or("Missing outgoing state")?;
        let graph = &controller.graphs[&node.graph];
        source.blend.sampled_parameters = crate::animation_blend::parameters(graph, parameters)?;
        source.blend.sampled_tick = world.tick();
        source.blend.weights = checked.evaluate(world, graph, &source.blend)?.1;
        prepare(world, checked, controller, parameters, &mut source.fade)?;
    }
    Ok(())
}

pub(super) fn apply<W: crate::world_read::AnimWorldRead>(
    world: &W,
    checked: &CheckedController<'_>,
    controller: &AnimationController,
    state: &AnimationControllerState,
    poses: &mut Pose,
) -> Result<(), String> {
    if let Some(fade) = &state.fade {
        validate_shape(fade, 0)?;
        apply_inner(world, checked, controller, &state.state, state, fade, poses)?;
    }
    Ok(())
}

fn apply_inner<W: crate::world_read::AnimWorldRead>(
    world: &W,
    checked: &CheckedController<'_>,
    controller: &AnimationController,
    selected: &str,
    state: &AnimationControllerState,
    fade: &AnimationControllerFade,
    poses: &mut Pose,
) -> Result<(), String> {
    let id = checked.id;
    let transition = controller
        .transitions
        .get(fade.transition as usize)
        .ok_or("Unknown fade transition")?;
    if transition.to != selected
        || transition.blend_ticks == 0
        || fade.elapsed_ticks >= transition.blend_ticks
        || (transition.fade_mode == AnimationFadeMode::Live) != fade.live.is_some()
    {
        return Err("Fade source, target or progress disagrees with its transition".into());
    }
    let from = if let Some(source) = &fade.live {
        if transition.from != "*" && transition.from != source.state {
            return Err("Live outgoing state disagrees with transition source".into());
        }
        let node = controller
            .states
            .get(&source.state)
            .ok_or("Unknown outgoing state")?;
        let graph = &controller.graphs[&node.graph];
        let rig = world.get::<Rig>(id)?.ok_or("Missing outgoing rig")?;
        crate::animation_blend::validate_clocks(graph, rig, &source.blend)?;
        validate_sync_clocks(node, rig, &source.blend.clips)?;
        let mut prior = source.blend.clone();
        prior.clips = source.previous_clips.clone();
        crate::animation_blend::validate_clocks(graph, rig, &prior)?;
        validate_sync_clocks(node, rig, &prior.clips)?;
        let expected = if state.advanced {
            advance_clocks(node, rig, &prior.clips)?
        } else {
            prior.clips
        };
        if expected != source.blend.clips
            || !source.blend.playing
            || source.blend.sampled_tick != state.decision.tick
            || source.blend.sampled_parameters
                != crate::animation_blend::parameters(graph, &state.sampled_parameters)?
        {
            return Err("Live outgoing clocks or sampled parameters disagree".into());
        }
        let (mut from, weights) = checked.evaluate(world, graph, &source.blend)?;
        if weights != source.blend.weights {
            return Err("Live outgoing graph weights disagree".into());
        }
        crate::root_motion::strip_pose(world, id, &mut from)?;
        if let Some(nested) = &source.fade {
            apply_inner(
                world,
                checked,
                controller,
                &source.state,
                state,
                nested,
                &mut from,
            )?;
        }
        from
    } else {
        fade.from_pose.clone()
    };
    if poses.keys().ne(from.keys()) {
        return Err("Fade source must contain exactly the rig joints".into());
    }
    if let Some(root) = world.get::<RootMotion>(id)? {
        let joint = world
            .get::<Joint>(&root.source_joint)?
            .ok_or("Missing root-motion joint")?;
        for axis in 0..3 {
            if root.axes[axis]
                && from[&joint.name].translation[axis] != joint.rest.translation[axis]
            {
                return Err("Fade must preserve extracted translation axes at rest".into());
            }
        }
    }
    for (joint, pose) in poses {
        *pose = crate::rig::blend_pose(
            &from[joint],
            pose,
            fade.elapsed_ticks as f32 / transition.blend_ticks as f32,
        );
        crate::rig::validate_pose(pose)?;
    }
    Ok(())
}

/// Immutable, `Sync` context for evaluating controller fades directly on [`crate::rig::SoaPoseBuffer`].
#[derive(Clone, Copy)]
pub(super) struct DenseFadeContext<'a> {
    pub(super) controller: &'a AnimationController,
    pub(super) rig: &'a Rig,
    pub(super) dense: crate::rig::DenseRigView<'a>,
    pub(super) bindings_valid: bool,
    pub(super) root_motion: Option<(&'a RootMotion, &'a Result<&'a Joint, String>)>,
    pub(super) tick: u64,
}

pub(super) fn prepare_dense(
    ctx: DenseFadeContext<'_>,
    parameters: &AnimationParameters,
    fade: &mut Option<AnimationControllerFade>,
    scratch: &mut crate::animation_blend::BlendEvalScratch,
) -> Result<(), String> {
    let Some(current) = fade else {
        return Ok(());
    };
    validate_shape(current, 0)?;
    if let Some(source) = &mut current.live {
        let node = ctx
            .controller
            .states
            .get(&source.state)
            .ok_or("Missing outgoing state")?;
        let graph = &ctx.controller.graphs[&node.graph];
        source.blend.sampled_parameters = crate::animation_blend::parameters(graph, parameters)?;
        source.blend.sampled_tick = ctx.tick;
        let mut poses = crate::rig::SoaPoseBuffer::default();
        let mut weights = crate::animation_blend::CompactBlendWeights::default();
        super::runtime::evaluate_graph_dense_soa(
            ctx.rig,
            ctx.dense,
            ctx.bindings_valid,
            graph,
            &source.blend,
            &mut poses,
            &mut weights,
            scratch,
        )?;
        weights.write_into(graph, &mut source.blend.weights);
        prepare_dense(ctx, parameters, &mut source.fade, scratch)?;
    }
    Ok(())
}

pub(super) fn apply_dense(
    ctx: DenseFadeContext<'_>,
    state: &AnimationControllerState,
    poses: &mut crate::rig::SoaPoseBuffer,
    scratch: &mut crate::animation_blend::BlendEvalScratch,
) -> Result<(), String> {
    if let Some(fade) = &state.fade {
        validate_shape(fade, 0)?;
        apply_dense_inner(ctx, &state.state, state, fade, poses, scratch)?;
    }
    Ok(())
}

fn apply_dense_inner(
    ctx: DenseFadeContext<'_>,
    selected: &str,
    state: &AnimationControllerState,
    fade: &AnimationControllerFade,
    poses: &mut crate::rig::SoaPoseBuffer,
    scratch: &mut crate::animation_blend::BlendEvalScratch,
) -> Result<(), String> {
    let transition = ctx
        .controller
        .transitions
        .get(fade.transition as usize)
        .ok_or("Unknown fade transition")?;
    if transition.to != selected
        || transition.blend_ticks == 0
        || fade.elapsed_ticks >= transition.blend_ticks
        || (transition.fade_mode == AnimationFadeMode::Live) != fade.live.is_some()
    {
        return Err("Fade source, target or progress disagrees with its transition".into());
    }
    let amount = fade.elapsed_ticks as f32 / transition.blend_ticks as f32;
    if let Some(source) = &fade.live {
        if transition.from != "*" && transition.from != source.state {
            return Err("Live outgoing state disagrees with transition source".into());
        }
        let node = ctx
            .controller
            .states
            .get(&source.state)
            .ok_or("Unknown outgoing state")?;
        let graph = &ctx.controller.graphs[&node.graph];
        crate::animation_blend::validate_clocks(graph, ctx.rig, &source.blend)?;
        validate_sync_clocks(node, ctx.rig, &source.blend.clips)?;
        let mut prior = source.blend.clone();
        prior.clips = source.previous_clips.clone();
        crate::animation_blend::validate_clocks(graph, ctx.rig, &prior)?;
        validate_sync_clocks(node, ctx.rig, &prior.clips)?;
        let expected = if state.advanced {
            advance_clocks(node, ctx.rig, &prior.clips)?
        } else {
            prior.clips
        };
        if expected != source.blend.clips
            || !source.blend.playing
            || source.blend.sampled_tick != state.decision.tick
            || source.blend.sampled_parameters
                != crate::animation_blend::parameters(graph, &state.sampled_parameters)?
        {
            return Err("Live outgoing clocks or sampled parameters disagree".into());
        }
        let mut from_soa = crate::rig::SoaPoseBuffer::default();
        let mut weights = crate::animation_blend::CompactBlendWeights::default();
        super::runtime::evaluate_graph_dense_soa(
            ctx.rig,
            ctx.dense,
            ctx.bindings_valid,
            graph,
            &source.blend,
            &mut from_soa,
            &mut weights,
            scratch,
        )?;
        if !weights.matches_map(graph, &source.blend.weights) {
            return Err("Live outgoing graph weights disagree".into());
        }
        if let Some((def, joint_res)) = ctx.root_motion {
            let joint = joint_res.as_ref().map_err(Clone::clone)?;
            crate::root_motion::strip_pose_soa_for_joint(
                def,
                joint,
                ctx.dense.joints,
                &mut from_soa,
            )?;
        }
        if let Some(nested) = &source.fade {
            apply_dense_inner(ctx, &source.state, state, nested, &mut from_soa, scratch)?;
        }
        if let Some((root, joint_res)) = ctx.root_motion {
            let joint = joint_res.as_ref().map_err(Clone::clone)?;
            let j_idx = ctx
                .dense
                .joints
                .binary_search_by(|j| j.name.as_ref().cmp(joint.name.as_str()))
                .map_err(|_| "Fade source must contain exactly the rig joints")?;
            let trans = from_soa.translations[j_idx].to_array();
            for (axis, &coord) in trans.iter().enumerate() {
                if root.axes[axis] && coord != joint.rest.translation[axis] {
                    return Err("Fade must preserve extracted translation axes at rest".into());
                }
            }
        }
        poses.blend_from_soa(&from_soa, amount);
        poses.validate_all()?;
        return Ok(());
    }

    if ctx.dense.joints.len() != fade.from_pose.len()
        || !ctx
            .dense
            .joints
            .iter()
            .map(|j| j.name.as_ref())
            .eq(fade.from_pose.keys().map(String::as_str))
    {
        return Err("Fade source must contain exactly the rig joints".into());
    }
    if let Some((root, joint_res)) = ctx.root_motion {
        let joint = joint_res.as_ref().map_err(Clone::clone)?;
        let from_joint = fade
            .from_pose
            .get(&joint.name)
            .ok_or("Fade source must contain exactly the rig joints")?;
        for axis in 0..3 {
            if root.axes[axis] && from_joint.translation[axis] != joint.rest.translation[axis] {
                return Err("Fade must preserve extracted translation axes at rest".into());
            }
        }
    }
    poses.blend_from_transforms(fade.from_pose.values(), amount);
    poses.validate_all()?;
    Ok(())
}
