use super::*;
use BehaviorTreeNode as Node;
use BehaviorTreeStatus as Status;
use engine_core::{EngineWorld, MAX_TICK, TickContext};
fn registry(w: &EngineWorld) -> Result<BehaviorRegistry, String> {
    w.extension::<BehaviorRegistry>()
        .cloned()
        .ok_or("Missing behavior registry".into())
}
fn initial(s: &BehaviorTree, tick: u64) -> Result<BehaviorTreeState, String> {
    Ok(BehaviorTreeState {
        source_hash: engine_core::canonical_hash(s)?,
        admitted_tick: tick,
        sampled_tick: tick,
        paused: false,
        cancelled: false,
        executing: false,
        parameters: s.parameters.clone(),
        previous_input: validation::actions(s)
            .into_iter()
            .map(|a| (a, 0.))
            .collect(),
        memory: s
            .nodes
            .keys()
            .map(|id| (id.clone(), BehaviorTreeMemory::default()))
            .collect(),
        visited: vec![],
    })
}
pub(crate) fn initialize_with_scene(
    w: &mut EngineWorld,
    shared_scene: &mut Option<engine_model::Scene>,
) -> Result<(), String> {
    if !w.has_component_type::<BehaviorTree>() {
        return Ok(());
    }
    let ids = w.query::<BehaviorTree>();
    if ids.is_empty() {
        return Ok(());
    }
    if ids.len() > 128 {
        return Err("At most128 behavior trees".into());
    }
    let r = registry(w)?;
    let scene = match shared_scene {
        Some(scene) => scene,
        None => shared_scene.insert(w.scene()?),
    };
    for id in ids {
        let s = w.get::<BehaviorTree>(&id).unwrap().clone();
        validation::source(&r, scene, &id, &s, &s.parameters)?;
        for a in validation::actions(&s) {
            if !w.has_action(&a) {
                return Err(format!("Unknown tree input action {a}"));
            }
        }
        if let Some(state) = w.get::<BehaviorTreeState>(&id) {
            validation::pair(&s, state)?;
        } else {
            w.insert(&id, initial(&s, w.tick())?)?;
        }
    }
    Ok(())
}
pub fn inspect_behavior_tree(w: &EngineWorld, id: &str) -> Result<BehaviorTreeState, String> {
    let source = w.get::<BehaviorTree>(id).ok_or("Missing behavior tree")?;
    let s = w.get::<BehaviorTreeState>(id).ok_or("Missing tree state")?;
    validation::pair(source, s)?;
    Ok(s.clone())
}
pub fn pause_behavior_tree(w: &mut EngineWorld, id: &str, paused: bool) -> Result<(), String> {
    let mut s = inspect_behavior_tree(w, id)?;
    s.paused = paused;
    w.insert(id, s)
}
pub fn set_behavior_tree_parameter(
    w: &mut EngineWorld,
    id: &str,
    name: &str,
    value: BehaviorValue,
) -> Result<(), String> {
    value.validate()?;
    let source = w
        .get::<BehaviorTree>(id)
        .ok_or("Missing behavior tree")?
        .clone();
    let mut s = inspect_behavior_tree(w, id)?;
    if s.parameters
        .get(name)
        .is_none_or(|p| p.value_type() != value.value_type())
    {
        return Err("Tree parameter must exist and retain its type".into());
    }
    s.parameters.insert(name.into(), value);
    validation::source(&registry(w)?, &w.scene()?, id, &source, &s.parameters)?;
    w.insert(id, s)
}
pub fn restart_behavior_tree(w: &mut EngineWorld, id: &str) -> Result<(), String> {
    let source = w
        .get::<BehaviorTree>(id)
        .ok_or("Missing behavior tree")?
        .clone();
    let s = inspect_behavior_tree(w, id)?;
    if s.executing || s.memory.values().any(|m| m.status == Status::Running) {
        return Err(
            "Stop a running tree before restarting; controls cannot reenter tree callbacks".into(),
        );
    }
    let mut fresh = initial(&source, w.tick())?;
    fresh.parameters = s.parameters;
    fresh.previous_input = s.previous_input;
    fresh.paused = s.paused;
    w.insert(id, fresh)
}
struct Evaluation<'a> {
    world: &'a mut EngineWorld,
    registry: BehaviorRegistry,
    owner: &'a str,
    source: &'a BehaviorTree,
    adapter: Behavior,
    context: &'a TickContext,
    signals: &'a [BehaviorSignal],
    previous: BTreeMap<String, f32>,
}
impl Evaluation<'_> {
    fn control(&self, s: &BehaviorTreeState) -> Result<BehaviorState, String> {
        let mut c = super::super::runtime::initial(&self.adapter, self.context.tick)?;
        c.parameters = s.parameters.clone();
        Ok(c)
    }
    fn commands(
        &mut self,
        s: &mut BehaviorTreeState,
        calls: &[BehaviorCall],
    ) -> Result<(), String> {
        for call in calls {
            self.world.insert(self.owner, s.clone())?;
            self.registry.execute(
                self.world,
                self.owner,
                &self.adapter,
                &self.control(s)?,
                call,
                self.context,
            )?;
            let next = inspect_behavior_tree(self.world, self.owner)?;
            let mut expected = s.clone();
            expected.parameters = next.parameters.clone();
            expected.paused = next.paused;
            if next != expected {
                return Err("Tree callback may change parameters/pause only; structural controls cannot reenter evaluation".into());
            }
            *s = next;
        }
        Ok(())
    }
    fn condition(&self, s: &BehaviorTreeState, call: &BehaviorCall) -> Result<bool, String> {
        self.registry.evaluate(
            self.world,
            self.owner,
            &self.adapter,
            &self.control(s)?,
            call,
            self.context,
        )
    }
    fn reset(&self, s: &mut BehaviorTreeState, id: &str) {
        s.memory.insert(id.into(), BehaviorTreeMemory::default());
        for c in validation::children(&self.source.nodes[id]) {
            self.reset(s, c);
        }
    }
    // Interrupt children in authored order, completing cleanup before a replacement
    // may acquire movement or other subsystem authority. Reset also clears clocks.
    fn cancel_subtree(&mut self, s: &mut BehaviorTreeState, id: &str) -> Result<(), String> {
        if s.memory[id].status == Status::Running
            && let Node::Task { cancel, .. } = &self.source.nodes[id]
        {
            self.commands(s, cancel)?;
        }
        for child in validation::children(&self.source.nodes[id]) {
            self.cancel_subtree(s, child)?;
        }
        s.memory.insert(id.into(), BehaviorTreeMemory::default());
        Ok(())
    }
    fn visit(&mut self, s: &mut BehaviorTreeState, id: &str) -> Result<Status, String> {
        if s.visited.len() >= 32 || s.visited.iter().any(|n| n == id) {
            return Err("Tree visit budget exceeded".into());
        }
        s.visited.push(id.into());
        let old = s.memory[id].clone();
        if matches!(old.status, Status::Success | Status::Failure) {
            return Ok(old.status);
        }
        s.memory.get_mut(id).unwrap().status = Status::Running;
        let result = match &self.source.nodes[id] {
            Node::Sequence { children } | Node::Selector { children } => {
                let sequence = matches!(&self.source.nodes[id], Node::Sequence { .. });
                let exhausted = if sequence {
                    Status::Success
                } else {
                    Status::Failure
                };
                let mut result = exhausted;
                for (index, child) in children.iter().enumerate().skip(old.cursor as usize) {
                    s.memory.get_mut(id).unwrap().cursor = index as u32;
                    let child_status = self.visit(s, child)?;
                    if child_status == Status::Running || child_status != exhausted {
                        result = child_status;
                        break;
                    }
                    s.memory.get_mut(id).unwrap().cursor = index as u32 + 1;
                }
                result
            }
            Node::ReactiveSelector { branches } => {
                // Conditions are pure. Choose before invoking any cancellation or
                // task callback, so callbacks cannot change this tick's decision.
                let mut selected = branches.len();
                for (index, branch) in branches.iter().enumerate() {
                    let mut eligible = true;
                    for condition in &branch.conditions {
                        if !self.condition(s, condition)? {
                            eligible = false;
                            break;
                        }
                    }
                    if eligible {
                        selected = index;
                        break;
                    }
                }
                if old.status == Status::Running && old.cursor as usize != selected {
                    self.cancel_subtree(s, &branches[old.cursor as usize].child)?;
                }
                s.memory.get_mut(id).unwrap().cursor = selected as u32;
                if selected == branches.len() {
                    Status::Failure
                } else {
                    self.visit(s, &branches[selected].child)?
                }
            }
            Node::ReactiveSequence { conditions, child } => {
                let mut eligible = true;
                for condition in conditions {
                    if !self.condition(s, condition)? {
                        eligible = false;
                        break;
                    }
                }
                if eligible {
                    self.visit(s, child)?
                } else {
                    if s.memory[child].status == Status::Running {
                        self.cancel_subtree(s, child)?;
                    }
                    Status::Failure
                }
            }
            Node::Parallel { children, success } => {
                let all = *success == BehaviorTreeParallelSuccess::All;
                let decisive = if all {
                    Status::Failure
                } else {
                    Status::Success
                };
                let exhausted = if all {
                    Status::Success
                } else {
                    Status::Failure
                };
                let mut result = exhausted;
                for child in children {
                    let status = self.visit(s, child)?;
                    if status == decisive {
                        result = decisive;
                        break;
                    }
                    if status == Status::Running {
                        result = Status::Running;
                    }
                }
                if result != Status::Running {
                    for child in children {
                        if s.memory[child].status == Status::Running {
                            self.cancel_subtree(s, child)?;
                        }
                    }
                }
                result
            }
            Node::Invert { child } => match self.visit(s, child)? {
                Status::Success => Status::Failure,
                Status::Failure => Status::Success,
                other => other,
            },
            Node::Repeat { child, count } => match self.visit(s, child)? {
                Status::Success => {
                    let m = s.memory.get_mut(id).unwrap();
                    m.cursor += 1;
                    if m.cursor == *count {
                        Status::Success
                    } else {
                        self.reset(s, child);
                        Status::Running
                    }
                }
                other => other,
            },
            Node::Condition { call } => {
                if self.condition(s, call)? {
                    Status::Success
                } else {
                    Status::Failure
                }
            }
            Node::Wait { trigger } => {
                let c = self.control(s)?;
                let (eligible, _) = super::super::runtime::trigger(
                    self.world,
                    &super::super::runtime::TriggerContext {
                        owner: self.owner,
                        source: &self.adapter,
                        state: &c,
                        elapsed_ticks: old.elapsed_ticks,
                        previous_input: &self.previous,
                        signals: self.signals,
                        context: self.context,
                    },
                    trigger,
                )?;
                if eligible {
                    Status::Success
                } else {
                    Status::Running
                }
            }
            Node::Task {
                start,
                tick,
                cancel,
                success,
                failure,
                timeout_ticks,
            } => {
                if old.status == Status::Idle {
                    self.commands(s, start)?;
                }
                if old.elapsed_ticks >= u64::from(*timeout_ticks) {
                    self.commands(s, cancel)?;
                    Status::Failure
                } else {
                    self.commands(s, tick)?;
                    if failure
                        .as_ref()
                        .map(|c| self.condition(s, c))
                        .transpose()?
                        .unwrap_or(false)
                    {
                        Status::Failure
                    } else if success
                        .as_ref()
                        .map(|c| self.condition(s, c))
                        .transpose()?
                        .unwrap_or(true)
                    {
                        Status::Success
                    } else {
                        Status::Running
                    }
                }
            }
        };
        let m = s.memory.get_mut(id).unwrap();
        m.status = result;
        if result == Status::Running {
            m.elapsed_ticks = m
                .elapsed_ticks
                .checked_add(1)
                .filter(|v| *v <= MAX_TICK)
                .ok_or("Tree timer overflow")?;
        }
        Ok(result)
    }
}
pub fn stop_behavior_tree(
    w: &mut EngineWorld,
    id: &str,
    context: &TickContext,
) -> Result<(), String> {
    if context.tick != w.tick() {
        return Err("Tree cancellation requires the current fixed-tick context".into());
    }
    let source = w
        .get::<BehaviorTree>(id)
        .ok_or("Missing behavior tree")?
        .clone();
    let mut s = inspect_behavior_tree(w, id)?;
    if s.executing {
        return Err("Cannot cancel a tree reentrantly".into());
    }
    if s.cancelled {
        return Ok(());
    }
    s.executing = true;
    let r = registry(w)?;
    let mut eval = Evaluation {
        world: w,
        registry: r,
        owner: id,
        adapter: adapter(&source),
        source: &source,
        context,
        signals: &[],
        previous: s.previous_input.clone(),
    };
    for (node, n) in &source.nodes {
        if s.memory[node].status == Status::Running
            && let Node::Task { cancel, .. } = n
        {
            eval.commands(&mut s, cancel)?;
        }
    }
    for m in s.memory.values_mut() {
        if m.status == Status::Running {
            m.status = Status::Failure;
        }
    }
    s.memory.get_mut(&source.root).unwrap().status = Status::Failure;
    s.cancelled = true;
    s.executing = false;
    eval.world.insert(id, s)
}
pub(crate) fn update(
    w: &mut EngineWorld,
    context: &TickContext,
    signals: &[BehaviorSignal],
) -> Result<(), String> {
    let ids = w.query::<BehaviorTree>();
    if ids.len() > 128 {
        return Err("At most128 behavior trees".into());
    }
    for id in ids {
        let source = w.get::<BehaviorTree>(&id).unwrap().clone();
        let mut s = inspect_behavior_tree(w, &id)?;
        let previous = s.previous_input.clone();
        for a in validation::actions(&source) {
            s.previous_input.insert(a.clone(), context.input.action(&a));
        }
        if !s.paused
            && w.is_entity_active(&id)
            && !s.cancelled
            && !matches!(
                s.memory[&source.root].status,
                Status::Success | Status::Failure
            )
        {
            s.visited.clear();
            s.executing = true;
            let r = registry(w)?;
            Evaluation {
                world: w,
                registry: r,
                owner: &id,
                source: &source,
                adapter: adapter(&source),
                context,
                signals,
                previous,
            }
            .visit(&mut s, &source.root)?;
            s.executing = false;
            s.sampled_tick = context.tick;
        }
        w.insert(&id, s)?;
    }
    Ok(())
}
pub(crate) fn validate_world_with_scene(
    w: &EngineWorld,
    shared_scene: &mut Option<engine_model::Scene>,
) -> Result<(), String> {
    if !w.has_component_type::<BehaviorTree>() && !w.has_component_type::<BehaviorTreeState>() {
        return Ok(());
    }
    let count = w.iter::<BehaviorTree>().count();
    if count > 128 {
        return Err("Tree capacity exceeded".into());
    }
    if count > 0 {
        let scene = match shared_scene {
            Some(scene) => scene,
            None => shared_scene.insert(w.scene()?),
        };
        let r = registry(w)?;
        for (id, source) in w.iter::<BehaviorTree>() {
            let s = inspect_behavior_tree(w, id)?;
            validation::source(&r, scene, id, source, &s.parameters)?;
            if s.executing
                || s.admitted_tick > w.tick()
                || s.sampled_tick > w.tick()
                || s.memory
                    .values()
                    .any(|m| m.elapsed_ticks > w.tick().saturating_sub(s.admitted_tick))
            {
                return Err("Tree clock or in-progress callback is invalid on restore".into());
            }
            for a in validation::actions(source) {
                if !w.has_action(&a) {
                    return Err("Unknown tree action".into());
                }
            }
        }
    }
    for (id, _) in w.iter::<BehaviorTreeState>() {
        if w.get::<BehaviorTree>(id).is_none() {
            return Err("Orphan tree state".into());
        }
    }
    Ok(())
}
