//! Captured, bounded graph work composed with collider-free volume observations.
//! The job callback reads only its saved input; callers revise captured inputs.
use engine_core::{
    Engine, EngineBuilder, EngineWorld, InputState, Transform,
    activation::ActivationPlugin,
    jobs::{
        JobCancellation, JobHandle, JobLimits, JobOptions, JobOutcome, JobStatus, JobStep,
        RUNTIME_JOBS, RuntimeJob, RuntimeJobsPlugin,
    },
    spatial::{
        SPATIAL_ANCHOR, SpatialAnchor, SpatialDimensions, SpatialFilter, SpatialIndex,
        SpatialPlugin,
    },
    spatial_volumes::{
        SPATIAL_VOLUME, SpatialVolume, SpatialVolumeIndex, SpatialVolumePlugin, SpatialVolumeQuery,
        SpatialVolumeShape,
    },
    time::{PausePolicy, TimeDomain, TimePlugin},
};
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const OWNER: &str = "de000000-0000-4000-8000-000000000100";
const NODES: [&str; 5] = [
    "de000000-0000-4000-8000-000000000001",
    "de000000-0000-4000-8000-000000000002",
    "de000000-0000-4000-8000-000000000003",
    "de000000-0000-4000-8000-000000000004",
    "de000000-0000-4000-8000-000000000005",
];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphInput {
    edges: Vec<Vec<usize>>,
    goal: usize,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphProgress {
    queue: Vec<usize>,
    cursor: usize,
    parents: Vec<Option<usize>>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphOutput {
    reachable: bool,
    path: Vec<usize>,
}
pub struct GraphSearch;
impl RuntimeJob for GraphSearch {
    type Input = GraphInput;
    type Progress = GraphProgress;
    type Output = GraphOutput;

    fn validate_input(input: &GraphInput) -> Result<(), String> {
        if input.edges.is_empty() || input.edges.len() > 8 || input.goal >= input.edges.len() {
            return Err("Graph bounds".into());
        }
        for row in &input.edges {
            if row.len() > 8
                || row.iter().any(|n| *n >= input.edges.len())
                || row.windows(2).any(|pair| pair[0] >= pair[1])
            {
                return Err("Graph edge bounds or ordering".into());
            }
        }
        Ok(())
    }
    fn validate_progress(input: &GraphInput, progress: &GraphProgress) -> Result<(), String> {
        if progress.parents.len() != input.edges.len()
            || progress.queue.is_empty()
            || progress.queue.len() > input.edges.len()
            || progress.queue[0] != 0
            || progress.cursor > progress.queue.len()
            || progress.parents[0].is_some()
        {
            return Err("Graph progress bounds".into());
        }
        let mut seen = vec![false; input.edges.len()];
        for (position, node) in progress.queue.iter().copied().enumerate() {
            if node >= seen.len() || seen[node] {
                return Err("Graph queue membership".into());
            }
            if position > 0 {
                let parent = progress.parents[node].ok_or("Missing graph parent")?;
                if parent >= seen.len() || !seen[parent] || !input.edges[parent].contains(&node) {
                    return Err("Invalid graph parent".into());
                }
            }
            seen[node] = true;
        }
        if progress
            .parents
            .iter()
            .enumerate()
            .any(|(node, parent)| !seen[node] && parent.is_some())
        {
            return Err("Unvisited graph parent".into());
        }
        Ok(())
    }
    fn validate_output(
        input: &GraphInput,
        progress: &GraphProgress,
        output: &GraphOutput,
    ) -> Result<(), String> {
        let found = progress.queue[..progress.cursor].contains(&input.goal);
        if output.reachable != found
            || (found && output.path != path(input, progress))
            || (!found && (!output.path.is_empty() || progress.cursor != progress.queue.len()))
        {
            return Err("Invalid graph output".into());
        }
        Ok(())
    }
    fn step(
        input: &GraphInput,
        progress: &GraphProgress,
    ) -> Result<JobStep<GraphProgress, GraphOutput>, String> {
        let mut next = progress.clone();
        let node = *next.queue.get(next.cursor).ok_or("Graph work exhausted")?;
        next.cursor += 1;
        if node == input.goal {
            let output = GraphOutput {
                reachable: true,
                path: path(input, &next),
            };
            return Ok(JobStep::Complete {
                progress: next,
                output,
            });
        }
        // One work unit expands one vertex, with at most eight outgoing edges.
        for &neighbor in &input.edges[node] {
            if !next.queue.contains(&neighbor) {
                next.parents[neighbor] = Some(node);
                next.queue.push(neighbor);
            }
        }
        if next.cursor == next.queue.len() {
            Ok(JobStep::Complete {
                progress: next,
                output: GraphOutput {
                    reachable: false,
                    path: vec![],
                },
            })
        } else {
            Ok(JobStep::Continue(next))
        }
    }
}
fn path(input: &GraphInput, progress: &GraphProgress) -> Vec<usize> {
    let mut result = vec![input.goal];
    while let Some(parent) = progress.parents[*result.last().unwrap()] {
        result.push(parent);
    }
    result.reverse();
    result
}
fn initial(input: &GraphInput) -> GraphProgress {
    GraphProgress {
        queue: vec![0],
        cursor: 0,
        parents: vec![None; input.edges.len()],
    }
}
// A complete transitive-closure oracle uses no saved queue or job callback.
fn oracle(input: &GraphInput, output: &GraphOutput) {
    let n = input.edges.len();
    let mut reachable = vec![vec![false; n]; n];
    for (i, row) in reachable.iter_mut().enumerate() {
        row[i] = true;
        for &j in &input.edges[i] {
            row[j] = true;
        }
    }
    for k in 0..n {
        for i in 0..n {
            for j in 0..n {
                let through = reachable[i][k] && reachable[k][j];
                reachable[i][j] |= through;
            }
        }
    }
    assert_eq!(output.reachable, reachable[0][input.goal]);
    if output.reachable {
        assert_eq!(output.path.first(), Some(&0));
        assert_eq!(output.path.last(), Some(&input.goal));
        assert!(
            output
                .path
                .windows(2)
                .all(|edge| input.edges[edge[0]].contains(&edge[1]))
        );
    } else {
        assert!(output.path.is_empty());
    }
}

fn entity() -> EntityDef {
    EntityDef {
        label: "Job owner".into(),
        parent: None,
        components: BTreeMap::from([("engine.transform3d@1".into(), json!(Transform::default()))]),
    }
}
fn add_volume(node: &mut EntityDef) {
    node.components.insert(
        SPATIAL_VOLUME.into(),
        json!(SpatialVolume {
            offset: [0.; 3],
            shape: SpatialVolumeShape::Box {
                half_extents: [1.; 3]
            },
            layers: 1,
        }),
    );
}
fn add_volume_plugin(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.add_plugin(SpatialVolumePlugin)?;
    Ok(())
}
fn capture_graph(world: &EngineWorld) -> Result<GraphInput, String> {
    let index = SpatialVolumeIndex::sample(world, SpatialDimensions::Xyz)?;
    let mut edges = Vec::with_capacity(NODES.len());
    for id in NODES {
        let center = world
            .world_matrix(id)?
            .transform_point3(glam::Vec3::ZERO)
            .to_array();
        let hits = index.overlap(
            &SpatialVolumeQuery::cuboid(center, [1.; 3], [0., 0., 0., 1.]),
            SpatialFilter::default(),
            8,
        )?;
        let neighbors = hits
            .into_iter()
            .filter(|hit| hit.owner.entity_id != id)
            .map(|hit| {
                NODES
                    .iter()
                    .position(|candidate| *candidate == hit.owner.entity_id)
                    .ok_or_else(|| "Unexpected graph vertex".to_owned())
            })
            .collect::<Result<Vec<_>, _>>()?;
        edges.push(neighbors);
    }
    let input = GraphInput {
        edges,
        goal: NODES.len() - 1,
    };
    GraphSearch::validate_input(&input)?;
    Ok(input)
}
fn scene() -> Scene {
    let mut scene = engine_legacy::sample_scene();
    scene.id = "de000000-0000-4000-8000-000000000000".into();
    scene.label = "Jobs and spatial volumes".into();
    scene.entities = BTreeMap::from([(OWNER.into(), entity())]);
    for (i, id) in NODES.iter().enumerate() {
        let mut node = entity();
        node.label = "Collider-free graph vertex".into();
        node.components.insert(
            "engine.transform3d@1".into(),
            json!(Transform {
                translation: [i as f32 * 1.5, 0., 0.],
                ..Default::default()
            }),
        );
        node.components.insert(
            SPATIAL_ANCHOR.into(),
            json!(SpatialAnchor {
                offset: [0.; 3],
                layers: 1
            }),
        );
        add_volume(&mut node);
        scene.entities.insert((*id).into(), node);
    }
    scene
}
fn builder(quota: u32) -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    b.enable_player_controls("pause")?;
    b.add_plugin(ActivationPlugin)?;
    b.add_plugin(SpatialPlugin)?;
    add_volume_plugin(&mut b)?;
    b.add_plugin(TimePlugin {
        domains: vec![TimeDomain {
            name: "independent".into(),
            pause_policy: PausePolicy::Independent,
            scale: 1024,
        }],
    })?;
    b.add_plugin(RuntimeJobsPlugin {
        limits: JobLimits {
            max_jobs: 8,
            work_units_per_tick: quota,
            ..Default::default()
        },
    })?;
    b.register_job::<GraphSearch>(
        "fixture.volume_graph@1",
        json!({
            "version":1, "work_unit":"one_vertex_at_most_eight_edges", "max_vertices":8
        }),
    )?;
    Ok(b)
}
fn edit(
    e: &mut Engine,
    f: impl FnOnce(&mut EngineWorld) -> Result<(), String>,
) -> Result<(), String> {
    *e = e.edited_candidate(f)?;
    Ok(())
}
fn submit(
    e: &mut Engine,
    input: &GraphInput,
    revision: u64,
) -> Result<JobHandle<GraphSearch>, String> {
    let mut handle = None;
    edit(e, |w| {
        handle = Some(w.submit_job::<GraphSearch>(
            &w.entity_lifetime(OWNER).unwrap(),
            input.clone(),
            initial(input),
            JobOptions {
                input_revision: revision,
                ..Default::default()
            },
        )?);
        Ok(())
    })?;
    Ok(handle.unwrap())
}
fn work(e: &Engine, handle: &JobHandle<GraphSearch>) -> Result<u64, String> {
    Ok(
        match e
            .world()
            .job_observation::<GraphSearch>(handle)?
            .ok_or("Missing graph job")?
            .status
        {
            JobStatus::Running { work_units, .. }
            | JobStatus::Pending { work_units, .. }
            | JobStatus::Completed { work_units, .. } => work_units,
            JobStatus::Cancelled { .. } => 0,
        },
    )
}
fn observe(e: &Engine, handle: &JobHandle<GraphSearch>) -> Result<Value, String> {
    Ok(
        json!({"job":e.world().job_observation::<GraphSearch>(handle)?, "graph":capture_graph(e.world())?.edges}),
    )
}
fn record(
    e: &mut Engine,
    handle: &JobHandle<GraphSearch>,
    label: &str,
    tape: &mut Vec<Value>,
) -> Result<(), String> {
    let checkpoint = e.checkpoint()?;
    let snapshot = e.snapshot()?;
    let observation = observe(e, handle)?;
    let handle: JobHandle<GraphSearch> =
        serde_json::from_value(json!(handle)).map_err(|e| e.to_string())?;
    let mut restored = builder(1)?.restore_checkpoint(
        scene(),
        serde_json::from_value(json!(checkpoint)).map_err(|e| e.to_string())?,
    )?;
    assert_eq!(checkpoint, restored.checkpoint()?);
    assert_eq!(snapshot, restored.snapshot()?);
    assert_eq!(observation, observe(&restored, &handle)?);
    let mut continuation = vec![];
    for _ in 0..4 {
        e.step(InputState::default())?;
        restored.step(InputState::default())?;
        assert_eq!(e.checkpoint()?, restored.checkpoint()?);
        assert_eq!(e.snapshot()?, restored.snapshot()?);
        assert_eq!(observe(e, &handle)?, observe(&restored, &handle)?);
        continuation.push(json!({"checkpoint":e.checkpoint()?, "snapshot":e.snapshot()?, "observation":observe(e, &handle)?}));
    }
    tape.push(json!({"label":label,"checkpoint":checkpoint,"snapshot":snapshot,"observation":observation,"continuation":continuation}));
    e.restore(checkpoint)?;
    Ok(())
}
fn run_until_pending(e: &mut Engine, handle: &JobHandle<GraphSearch>) -> Result<(), String> {
    for _ in 0..9 {
        if matches!(
            e.world()
                .job_observation::<GraphSearch>(handle)?
                .ok_or("Missing job")?
                .status,
            JobStatus::Pending { .. }
        ) {
            return Ok(());
        }
        let before = work(e, handle)?;
        e.step(InputState::default())?;
        assert!(work(e, handle)? - before <= 1);
    }
    Err("Graph job failed to complete within its bounded graph".into())
}
fn take_completed(
    e: &mut Engine,
    handle: &JobHandle<GraphSearch>,
    input: &GraphInput,
) -> Result<(), String> {
    e.step(InputState::default())?;
    let mut receipt = None;
    edit(e, |w| {
        receipt = w.take_job_receipt::<GraphSearch>(handle)?;
        Ok(())
    })?;
    match receipt.ok_or("Missing completed receipt")?.outcome {
        JobOutcome::Completed { output } => oracle(input, &output),
        _ => return Err("Expected completed graph".into()),
    }
    assert!(e.world().job_observation::<GraphSearch>(handle)?.is_none());
    Ok(())
}

pub fn run() -> Result<Value, String> {
    let mut e = builder(1)?.build(scene(), 7)?;
    let original = capture_graph(e.world())?;
    assert_eq!(
        original.edges,
        vec![vec![1], vec![0, 2], vec![1, 3], vec![2, 4], vec![3]]
    );
    let points = SpatialIndex::sample(e.world(), SpatialDimensions::Xyz)?;
    assert_eq!(
        points
            .radius([0.; 3], 0.1, SpatialFilter::default(), 8)?
            .len(),
        1
    );
    assert_eq!(original.edges[0], vec![1]);
    drop(points);
    let mut handle = submit(&mut e, &original, 1)?;
    let mut tape = vec![];
    record(&mut e, &handle, "captured_overlap_graph_queued", &mut tape)?;
    run_until_pending(&mut e, &handle)?;
    record(
        &mut e,
        &handle,
        "pending_completion_before_publication",
        &mut tape,
    )?;
    // Replace the captured graph explicitly when a live volume moves. Pure work
    // never reads that live transform or guesses which inputs became stale.
    edit(&mut e, |w| {
        w.get_mut::<Transform>(NODES[4]).unwrap().translation[0] = 100.;
        Ok(())
    })?;
    let revised = capture_graph(e.world())?;
    let old = handle;
    let mut replacement = None;
    edit(&mut e, |w| {
        replacement = Some(w.replace_job::<GraphSearch>(
            &old,
            revised.clone(),
            initial(&revised),
            JobOptions {
                input_revision: 2,
                ..Default::default()
            },
        )?);
        assert!(w.job_observation::<GraphSearch>(&old)?.is_none());
        assert!(!w.cancel_job::<GraphSearch>(&old)?);
        assert!(w.take_job_receipt::<GraphSearch>(&old)?.is_none());
        Ok(())
    })?;
    handle = replacement.unwrap();
    record(
        &mut e,
        &handle,
        "pending_input_revision_replaced",
        &mut tape,
    )?;
    run_until_pending(&mut e, &handle)?;
    take_completed(&mut e, &handle, &revised)?;
    // A fresh captured request proves owner inactivity freezes both running and
    // pending work, then ordinary processing resumes from the exact frontier.
    handle = submit(&mut e, &revised, 3)?;
    e.step(InputState::default())?;
    edit(&mut e, |w| w.set_entity_active(OWNER, false))?;
    let frozen = e.world().job_observation::<GraphSearch>(&handle)?;
    e.step(InputState::default())?;
    assert_eq!(
        json!(frozen),
        json!(e.world().job_observation::<GraphSearch>(&handle)?)
    );
    e.set_player_paused(true)?;
    let paused_tick = e.tick();
    let independent_before = e
        .world()
        .domain_clock("independent")
        .unwrap()
        .elapsed_subticks;
    assert!(e.needs_paused_steps());
    e.step(InputState::default())?;
    assert_eq!(paused_tick, e.tick());
    assert!(
        e.world()
            .domain_clock("independent")
            .unwrap()
            .elapsed_subticks
            > independent_before
    );
    assert_eq!(
        json!(frozen),
        json!(e.world().job_observation::<GraphSearch>(&handle)?)
    );
    record(
        &mut e,
        &handle,
        "inactive_owner_and_independent_paused_calls",
        &mut tape,
    )?;
    e.set_player_paused(false)?;
    edit(&mut e, |w| w.set_entity_active(OWNER, true))?;
    run_until_pending(&mut e, &handle)?;
    take_completed(&mut e, &handle, &revised)?;
    handle = submit(&mut e, &revised, 4)?;
    edit(&mut e, |w| {
        assert!(w.cancel_job::<GraphSearch>(&handle)?);
        assert!(!w.cancel_job::<GraphSearch>(&handle)?);
        Ok(())
    })?;
    record(&mut e, &handle, "explicit_cancellation_retained", &mut tape)?;
    edit(&mut e, |w| {
        assert!(matches!(
            w.take_job_receipt::<GraphSearch>(&handle)?.unwrap().outcome,
            JobOutcome::Cancelled {
                reason: JobCancellation::Explicit
            }
        ));
        Ok(())
    })?;
    handle = submit(&mut e, &revised, 5)?;
    run_until_pending(&mut e, &handle)?;
    let owner = e.world().entity_lifetime(OWNER).unwrap();
    edit(&mut e, |w| {
        w.despawn(OWNER)?;
        w.spawn(OWNER, entity())?;
        Ok(())
    })?;
    assert_ne!(e.world().entity_lifetime(OWNER).unwrap(), owner);
    record(
        &mut e,
        &handle,
        "pending_owner_recycled_before_publication",
        &mut tape,
    )?;
    e.step(InputState::default())?;
    edit(&mut e, |w| {
        assert!(matches!(
            w.take_job_receipt::<GraphSearch>(&handle)?.unwrap().outcome,
            JobOutcome::Cancelled {
                reason: JobCancellation::OwnerExpired
            }
        ));
        Ok(())
    })?;
    Ok(
        json!({"passed":true,"oracle":true,"stale_revision_rejected":true,"recycled_owner_cancelled":true,"pause_and_inactivity_froze_work":true,"budget":budget_probe(&original)?,"dormancy":dormant_probe(&original)?,"tape":tape}),
    )
}
fn dormant_probe(input: &GraphInput) -> Result<Value, String> {
    let mut e = builder(1)?.build(scene(), 7)?;
    let mut handle = None;
    edit(&mut e, |w| {
        handle = Some(w.submit_job::<GraphSearch>(
            &w.entity_lifetime(OWNER).unwrap(),
            input.clone(),
            initial(input),
            JobOptions {
                input_revision: 1,
                expires_tick: Some(10),
            },
        )?);
        Ok(())
    })?;
    let handle = handle.unwrap();
    run_until_pending(&mut e, &handle)?;
    assert_eq!(e.tick(), 5);
    let units = work(&e, &handle)?;
    let mut resumed = e.dormant_candidate(105)?;
    assert_eq!(work(&resumed, &handle)?, units);
    assert!(matches!(
        resumed
            .world()
            .job_observation::<GraphSearch>(&handle)?
            .unwrap()
            .status,
        JobStatus::Pending { .. }
    ));
    let pending = resumed.world().resource_json(RUNTIME_JOBS)?;
    assert_eq!(pending["entries"]["1"]["submitted_tick"], 100);
    assert_eq!(pending["entries"]["1"]["expires_tick"], 110);
    assert_eq!(pending["entries"]["1"]["state"]["ready_tick"], 105);
    let checkpoint =
        serde_json::from_value(json!(resumed.checkpoint()?)).map_err(|e| e.to_string())?;
    let mut restored = builder(1)?.restore_checkpoint(scene(), checkpoint)?;
    assert_eq!(resumed.checkpoint()?, restored.checkpoint()?);
    assert_eq!(resumed.snapshot()?, restored.snapshot()?);
    let mut continuation = vec![];
    for _ in 0..4 {
        resumed.step(InputState::default())?;
        restored.step(InputState::default())?;
        assert_eq!(resumed.checkpoint()?, restored.checkpoint()?);
        assert_eq!(resumed.snapshot()?, restored.snapshot()?);
        assert_eq!(work(&resumed, &handle)?, units);
        match resumed
            .world()
            .job_observation::<GraphSearch>(&handle)?
            .unwrap()
            .status
        {
            JobStatus::Completed { output, .. } => oracle(input, &output),
            _ => return Err("Dormant pending completion failed to publish".into()),
        }
        continuation.push(json!({"tick":resumed.tick(),"jobs":resumed.world().resource_json(RUNTIME_JOBS)?,"state_hash":resumed.snapshot()?.state_hash}));
    }
    let rearchived = resumed.dormant_candidate(209)?;
    let published = rearchived.world().resource_json(RUNTIME_JOBS)?;
    assert_eq!(published["entries"]["1"]["state"]["published_tick"], 205);
    assert_eq!(published["entries"]["1"]["state"]["ready_tick"], 205);
    assert_eq!(published["entries"]["1"]["expires_tick"], 210);
    assert_eq!(work(&rearchived, &handle)?, units);
    Ok(
        json!({"rebased_without_work":true,"pending":pending,"continuation":continuation,"rearchived_published":published}),
    )
}
fn budget_probe(input: &GraphInput) -> Result<Value, String> {
    let mut e = builder(3)?.build(scene(), 7)?;
    let mut handles = vec![];
    for _ in 0..8 {
        handles.push(submit(&mut e, input, 1)?);
    }
    let mut rounds = vec![];
    let mut finished = false;
    let mut resumed: Option<Engine> = None;
    for tick in 0..24 {
        let before = handles
            .iter()
            .map(|h| work(&e, h))
            .collect::<Result<Vec<_>, _>>()?;
        e.step(InputState::default())?;
        if let Some(branch) = &mut resumed {
            branch.step(InputState::default())?;
            assert_eq!(e.checkpoint()?, branch.checkpoint()?);
            assert_eq!(e.snapshot()?, branch.snapshot()?);
        }
        let after = handles
            .iter()
            .map(|h| work(&e, h))
            .collect::<Result<Vec<_>, _>>()?;
        let used: u64 = after.iter().zip(before).map(|(a, b)| a - b).sum();
        assert!(used <= 3);
        if tick == 2 {
            assert!(
                after.iter().all(|units| *units > 0),
                "Round-robin work must not starve later requests"
            );
            let checkpoint =
                serde_json::from_value(json!(e.checkpoint()?)).map_err(|e| e.to_string())?;
            resumed = Some(builder(3)?.restore_checkpoint(scene(), checkpoint)?);
            assert_eq!(e.checkpoint()?, resumed.as_ref().unwrap().checkpoint()?);
        }
        rounds.push(json!({"work_units":after,"used":used}));
        finished = handles.iter().all(|h| {
            matches!(
                e.world()
                    .job_observation::<GraphSearch>(h)
                    .unwrap()
                    .unwrap()
                    .status,
                JobStatus::Completed { .. }
            )
        });
        if finished {
            break;
        }
    }
    assert!(finished);
    for handle in handles {
        take_completed(&mut e, &handle, input)?;
    }
    // Acknowledging terminal results makes every bounded slot available again.
    for _ in 0..8 {
        submit(&mut e, input, 2)?;
    }
    Ok(
        json!({"requests":8,"quota":3,"rounds":rounds,"saved_cursor_continuation":true,"all_receipts_acknowledged":true,"capacity_reused":true}),
    )
}
