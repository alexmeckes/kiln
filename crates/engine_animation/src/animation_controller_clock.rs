//! Integer phase clocks and explicit event intervals. No pose-weight heuristics.
use super::*;

pub(crate) fn advance_leaf(
    clock: &BlendClipState,
    clip: &RigClip,
) -> Result<BlendClipState, String> {
    if clip.duration_ticks == 0
        || clock.position_ticks > clip.duration_ticks
        || clock.cycles > MAX_TICK
        || (!clip.looped && clock.cycles != 0)
    {
        return Err("Invalid animation clock before advancement".into());
    }
    let mut next = clock.clone();
    if clip.looped && clock.position_ticks + 1 >= clip.duration_ticks {
        next.position_ticks = 0;
        next.cycles = clock
            .cycles
            .checked_add(1)
            .filter(|n| *n <= MAX_TICK)
            .ok_or("Animation cycle bound")?;
    } else {
        next.position_ticks = (clock.position_ticks + 1).min(clip.duration_ticks);
    }
    Ok(next)
}
pub(super) fn synchronize(
    node: &AnimationControllerNode,
    rig: &Rig,
    clocks: &mut BTreeMap<String, BlendClipState>,
) -> Result<(), String> {
    for group in &node.sync_groups {
        let leader = clocks
            .get(&group.leader)
            .ok_or("Missing sync leader clock")?
            .clone();
        let duration = rig
            .clips
            .get(&leader.clip)
            .ok_or("Missing sync leader clip")?
            .duration_ticks;
        if duration == 0 {
            return Err("Zero duration sync leader".into());
        }
        for follower in &group.followers {
            let clock = clocks
                .get_mut(follower)
                .ok_or("Missing sync follower clock")?;
            let clip = rig
                .clips
                .get(&clock.clip)
                .ok_or("Missing sync follower clip")?;
            clock.position_ticks = ((leader.position_ticks as u64 * clip.duration_ticks as u64)
                / duration as u64) as u32;
            clock.cycles = leader.cycles;
        }
    }
    Ok(())
}
pub(crate) fn validate_sync_clocks(
    node: &AnimationControllerNode,
    rig: &Rig,
    clocks: &BTreeMap<String, BlendClipState>,
) -> Result<(), String> {
    for clock in clocks.values() {
        let clip = rig
            .clips
            .get(&clock.clip)
            .ok_or("Missing controller clip")?;
        if clip.duration_ticks == 0
            || clock.position_ticks > clip.duration_ticks
            || clock.cycles > MAX_TICK
            || (!clip.looped && clock.cycles != 0)
            || (clip.looped && clock.position_ticks == clip.duration_ticks)
        {
            return Err(
                "Controller clocks require canonical loop positions and bounded cycles".into(),
            );
        }
    }
    let mut expected = clocks.clone();
    synchronize(node, rig, &mut expected)?;
    if expected != *clocks {
        return Err("Controller follower clocks disagree with declared integer phase".into());
    }
    Ok(())
}
pub(crate) fn advance_clocks(
    node: &AnimationControllerNode,
    rig: &Rig,
    previous: &BTreeMap<String, BlendClipState>,
) -> Result<BTreeMap<String, BlendClipState>, String> {
    validate_sync_clocks(node, rig, previous)?;
    let followers: BTreeSet<_> = node
        .sync_groups
        .iter()
        .flat_map(|g| g.followers.iter())
        .collect();
    let mut next = previous.clone();
    for (id, clock) in &mut next {
        if !followers.contains(id) {
            *clock = advance_leaf(clock, &rig.clips[&clock.clip])?;
        }
    }
    synchronize(node, rig, &mut next)?;
    Ok(next)
}
/// Wide arithmetic avoids overflow even at maximum representable cycle counts.
pub(crate) fn interval_steps(
    clip: &RigClip,
    previous: &BlendClipState,
    current: &BlendClipState,
) -> Result<u32, String> {
    if previous.clip != current.clip
        || previous.position_ticks > clip.duration_ticks
        || current.position_ticks > clip.duration_ticks
        || previous.cycles > MAX_TICK
        || current.cycles > MAX_TICK
        || (!clip.looped && (previous.cycles != 0 || current.cycles != 0))
    {
        return Err("Invalid controller clock interval".into());
    }
    let absolute = |c: &BlendClipState| {
        c.cycles as u128 * clip.duration_ticks as u128 + c.position_ticks as u128
    };
    let steps = absolute(current)
        .checked_sub(absolute(previous))
        .filter(|n| *n <= MAX_INTERVAL as u128)
        .ok_or("Controller clock interval exceeds 16 forward ticks")?;
    Ok(steps as u32)
}
/// Event authority is explicit and uses sampled parameters, independently of
/// visual graph weights. Behaviors and producer emission share this admission.
#[doc(hidden)]
pub fn event_leaves<'a>(
    node: &'a AnimationControllerNode,
    parameters: &AnimationParameters,
) -> Result<Vec<&'a str>, String> {
    match &node.events {
        AnimationEventPolicy::None => Ok(Vec::new()),
        AnimationEventPolicy::Leaf { leaf } => Ok(vec![leaf.as_str()]),
        AnimationEventPolicy::Sources { sources, .. } => {
            let mut leaves = Vec::new();
            for source in sources {
                if source
                    .condition
                    .as_ref()
                    .map(|condition| crate::animation_machine::compare(condition, parameters))
                    .transpose()?
                    .unwrap_or(true)
                {
                    leaves.push(source.leaf.as_str());
                }
            }
            Ok(leaves)
        }
    }
}

pub(super) fn events(
    node: &AnimationControllerNode,
    rig: &Rig,
    previous: &BTreeMap<String, BlendClipState>,
    current: &BTreeMap<String, BlendClipState>,
    advanced: bool,
    parameters: &AnimationParameters,
) -> Result<Vec<AnimationControllerEvent>, String> {
    if !advanced {
        return Ok(Vec::new());
    }
    let leaves = event_leaves(node, parameters)?;
    let deduplicate = matches!(
        node.events,
        AnimationEventPolicy::Sources {
            deduplicate_markers: true,
            ..
        }
    );
    let mut result = Vec::new();
    let mut markers = BTreeSet::new();
    for leaf in leaves {
        for event in leaf_events(leaf, rig, previous, current)? {
            if deduplicate
                && event.kind == AnimationControllerEventKind::Marker
                && !markers.insert(event.marker.clone().unwrap_or_default())
            {
                continue;
            }
            result.push(event);
            if result.len() > 256 {
                return Err("Animation event sample exceeds 256 events".into());
            }
        }
    }
    Ok(result)
}
fn leaf_events(
    leaf: &str,
    rig: &Rig,
    previous: &BTreeMap<String, BlendClipState>,
    current: &BTreeMap<String, BlendClipState>,
) -> Result<Vec<AnimationControllerEvent>, String> {
    let mut clock = previous
        .get(leaf)
        .ok_or("Event leaf has no previous clock")?
        .clone();
    let now = current.get(leaf).ok_or("Event leaf has no current clock")?;
    let clip = rig.clips.get(&clock.clip).ok_or("Event clip missing")?;
    let steps = interval_steps(clip, &clock, now)?;
    let mut output = Vec::new();
    for _ in 0..steps {
        let next = advance_leaf(&clock, clip)?;
        let end = (clock.position_ticks + 1).min(clip.duration_ticks);
        // Crossed ticks increase chronologically; same-tick markers retain
        // authored order. A seam emits endpoint markers, zero markers, loop.
        for marker in clip
            .markers
            .iter()
            .filter(|m| m.tick > clock.position_ticks && m.tick <= end)
        {
            output.push(AnimationControllerEvent {
                leaf: leaf.to_owned(),
                clip: clock.clip.clone(),
                kind: AnimationControllerEventKind::Marker,
                tick: marker.tick,
                cycle: clock.cycles,
                marker: Some(marker.name.clone()),
            });
        }
        if next.cycles != clock.cycles {
            for marker in clip.markers.iter().filter(|m| m.tick == 0) {
                output.push(AnimationControllerEvent {
                    leaf: leaf.to_owned(),
                    clip: clock.clip.clone(),
                    kind: AnimationControllerEventKind::Marker,
                    tick: 0,
                    cycle: next.cycles,
                    marker: Some(marker.name.clone()),
                });
            }
            output.push(AnimationControllerEvent {
                leaf: leaf.to_owned(),
                clip: clock.clip.clone(),
                kind: AnimationControllerEventKind::Looped,
                tick: 0,
                cycle: next.cycles,
                marker: None,
            });
        } else if !clip.looped
            && clock.position_ticks < clip.duration_ticks
            && next.position_ticks == clip.duration_ticks
        {
            output.push(AnimationControllerEvent {
                leaf: leaf.to_owned(),
                clip: clock.clip.clone(),
                kind: AnimationControllerEventKind::Finished,
                tick: next.position_ticks,
                cycle: 0,
                marker: None,
            });
        }
        clock = next;
    }
    if clock != *now {
        return Err("Event traversal disagrees with sampled clock".into());
    }
    Ok(output)
}
