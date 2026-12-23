//! Linear certificates, never graph-search replay. Positive weights make the
//! Bellman fixed point unique, including all unreachable labels.
use super::*;

pub(super) fn validate_input(input: &NavigationDestinationFieldJobInput2d) -> Result<(), String> {
    validate_navigation_source2d(
        &GridMap {
            width: input.width,
            height: input.height,
            costs: input.costs.clone(),
        },
        &input.frame,
    )?;
    validate_navigation_profile2d(&input.profile)?;
    super::super::validation::validate_point(input.goal)?;
    if input.excluded_cells.len() > MAX_NAVIGATION_CELLS2D
        || input.excluded_cells.iter().any(|cell| {
            cell[0] >= input.width
                || cell[1] >= input.height
                || input.costs[usize::from(cell[1] * input.width + cell[0])] != 0
        })
        || [&input.source_hash, &input.preparation_hash]
            .iter()
            .any(|hash| {
                hash.len() != 64
                    || !hash
                        .bytes()
                        .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
            })
        || input.goal_cell != input.containing_cell(input.goal)
        || input.goal_decision == GoalDecision::Clear
            && !input
                .goal_cell
                .is_some_and(|index| input.costs[usize::from(index)] > 0)
        || input.goal_decision == GoalDecision::LinkBlocked && input.goal_cell.is_none()
    {
        return Err("Invalid destination field captured provenance or endpoint".into());
    }
    Ok(())
}

pub(super) fn validate_field(
    input: &NavigationDestinationFieldJobInput2d,
    field: &NavigationDestinationField2d,
) -> Result<(), String> {
    if field.distances.len() != input.costs.len() {
        return Err("Destination field label count differs from graph".into());
    }
    if input.goal_decision != GoalDecision::Clear {
        if field.settled_cells != 0 || field.distances.iter().any(|distance| *distance != UNSEEN) {
            return Err("Blocked destination field retains labels".into());
        }
        return Ok(());
    }
    let goal = input.goal_cell.ok_or("Missing clear destination")?;
    let mut finite = 0;
    for (index, distance) in field.distances.iter().copied().enumerate() {
        if input.costs[index] == 0 {
            if distance != UNSEEN {
                return Err("Blocked destination cell has a label".into());
            }
            continue;
        }
        let expected = if index == usize::from(goal) {
            0
        } else {
            input
                .neighbors(index as u16)
                .filter(|neighbor| input.costs[usize::from(*neighbor)] != 0)
                .filter_map(|neighbor| {
                    field.distances[usize::from(neighbor)]
                        .checked_add(u32::from(input.costs[usize::from(neighbor)]))
                })
                .min()
                .unwrap_or(UNSEEN)
        };
        if distance != expected || distance != UNSEEN && distance > MAX_NAVIGATION_COST2D {
            return Err("Destination field violates complete optimal Bellman labels".into());
        }
        finite += u32::from(distance != UNSEEN);
    }
    if finite != field.settled_cells {
        return Err("Destination field settled count differs from labels".into());
    }
    Ok(())
}

pub(super) fn validate_progress(
    input: &NavigationDestinationFieldJobInput2d,
    progress: &NavigationDestinationFieldJobProgress2d,
) -> Result<(), String> {
    let count = input.costs.len();
    if progress.distances.len() != count
        || progress.settled_cells as usize > count
        || progress.heap.len() > count
    {
        return Err("Destination field continuation exceeds graph bounds".into());
    }
    if progress.done {
        if !progress.heap.is_empty() || !progress.positions.is_empty() {
            return Err("Completed destination field retains a frontier".into());
        }
        return validate_field(
            input,
            &NavigationDestinationField2d {
                distances: progress.distances.clone(),
                settled_cells: progress.settled_cells,
            },
        );
    }
    if progress.positions.len() != count {
        return Err("Destination field indexed frontier shape mismatch".into());
    }
    if input.goal_decision != GoalDecision::Clear {
        if progress.settled_cells != 0
            || !progress.heap.is_empty()
            || progress.distances.iter().any(|d| *d != UNSEEN)
            || progress.positions.iter().any(|p| *p != ABSENT)
        {
            return Err("Blocked destination field has search progress".into());
        }
        return Ok(());
    }
    let goal = usize::from(input.goal_cell.ok_or("Missing destination cell")?);
    if progress.distances[goal] != 0 {
        return Err("Destination label must be zero".into());
    }
    let mut seen = vec![false; count];
    for (position, index) in progress.heap.iter().copied().enumerate() {
        let cell = usize::from(index);
        if cell >= count
            || seen[cell]
            || progress.positions[cell] != position as u16
            || progress.distances[cell] == UNSEEN
            || position > 0 && progress.key(progress.heap[(position - 1) / 2]) > progress.key(index)
        {
            return Err("Invalid destination field indexed heap".into());
        }
        seen[cell] = true;
    }
    let min_frontier = progress
        .heap
        .first()
        .map(|index| progress.distances[usize::from(*index)]);
    let mut settled = 0;
    for (index, queued) in seen.iter().copied().enumerate() {
        let distance = progress.distances[index];
        let position = progress.positions[index];
        if distance == UNSEEN {
            if position != ABSENT {
                return Err("Unseen destination cell belongs to frontier".into());
            }
            continue;
        }
        if input.costs[index] == 0
            || distance > MAX_NAVIGATION_COST2D
            || position == ABSENT
            || position != SETTLED && !queued
        {
            return Err("Invalid destination field finite label state".into());
        }
        // Every finite non-goal label has a real strictly decreasing witness
        // through a settled cell; fabricated disconnected labels cannot pass.
        if index != goal
            && !input.neighbors(index as u16).any(|neighbor| {
                let target = usize::from(neighbor);
                progress.positions[target] == SETTLED
                    && progress.distances[target].checked_add(u32::from(input.costs[target]))
                        == Some(distance)
            })
        {
            return Err("Destination label lacks settled path witness".into());
        }
        if position == SETTLED {
            settled += 1;
            if min_frontier.is_some_and(|minimum| distance > minimum) {
                return Err("Destination settled label exceeds frontier minimum".into());
            }
            let relaxed = distance + u32::from(input.costs[index]);
            if input.neighbors(index as u16).any(|neighbor| {
                input.costs[usize::from(neighbor)] != 0
                    && progress.distances[usize::from(neighbor)] > relaxed
            }) {
                return Err("Destination settled cell has an unrelaxed reverse edge".into());
            }
        }
    }
    if settled != progress.settled_cells || progress.heap.is_empty() {
        return Err("Destination frontier/settled count disagreement".into());
    }
    Ok(())
}
