//! Flat topological transform hierarchy and dense deformer reverse index for dirty-row presentation.
use crate::*;

/// Compact compressed-sparse-row adjacency list over row indices `0..N` for zero-alloc
/// O(1) steady-state graph traversal without UUID hashing or `BTreeMap` lookups.
#[derive(Clone, Default)]
pub(super) struct CsrGraph {
    offsets: Vec<usize>,
    edges: Vec<usize>,
}

impl CsrGraph {
    #[inline]
    pub(super) fn is_empty(&self) -> bool {
        self.edges.is_empty()
    }

    #[inline]
    pub(super) fn neighbors(&self, pos: usize) -> &[usize] {
        if pos + 1 >= self.offsets.len() {
            return &[];
        }
        &self.edges[self.offsets[pos]..self.offsets[pos + 1]]
    }
}

/// Flat topological depth-ordered transform hierarchy node.
///
/// Stored in DFS pre-order inside [`DependencyIndex::topo_nodes`]:
/// - Every parent strictly precedes all of its descendants (`parent_topo < topo_idx`).
/// - All descendants of node `topo_idx` occupy the contiguous range
///   `(topo_idx + 1)..subtree_end`, allowing O(subtree) dirty propagation and
///   complete skipping of unchanged subtrees with zero heap allocation.
#[derive(Clone, Copy, Debug)]
pub(super) struct HierarchyNode {
    /// Canonical row index `0..N` in `Rows::base` / `EngineWorld::entities`.
    pub(super) row_pos: u32,
    /// Live `bevy_ecs::Entity` handle for O(1) component lookup.
    pub(super) entity: Entity,
    /// Parent index in `topo_nodes`, or `u32::MAX` for roots / dangling parents.
    pub(super) parent_topo: u32,
    /// Exclusive end index in `topo_nodes` of this node's subtree.
    pub(super) subtree_end: u32,
}

/// Flat topological transform hierarchy and dense deformer reverse index.
/// Replaces `BTreeMap<String, Vec<String>>` and `BTreeMap<String, BTreeSet<String>>`
/// with dense index arrays and zero per-node heap allocations.
#[derive(Clone, Default)]
pub(super) struct DependencyIndex {
    /// Canonical row position `0..N` -> shared entity ID (`Arc::clone` from `EntityTable`).
    row_ids: Vec<Arc<str>>,
    /// Row position `0..N` -> ECS `Entity` handle (parallel to `Rows::base`).
    pub(super) entities: Vec<Entity>,
    /// Row position `0..N` -> whether the entity has a parent (parallel to `Rows::base`).
    pub(super) has_parent: Vec<bool>,
    /// True when any entity declares a parent reference.
    pub(super) has_hierarchy: bool,
    /// True when a hierarchy cycle or dangling parent exists (falls back to
    /// `EngineWorld::presentation_transform_for` for exact legacy error reporting).
    pub(super) has_irregular_hierarchy: bool,
    /// Flat topological DFS pre-order hierarchy nodes (`0..N` when `has_hierarchy`).
    pub(super) topo_nodes: Vec<HierarchyNode>,
    /// Row position `0..N` -> index in `topo_nodes` (populated when `has_hierarchy`).
    pub(super) row_to_topo: Vec<u32>,
    /// Direct live children CSR (built only when `has_irregular_hierarchy`).
    pub(super) irregular_children_csr: CsrGraph,
    /// Row position `0..N` -> live skin/sprite-skin owner row positions (deduplicated).
    pub(super) deformers_csr: CsrGraph,
    /// Sorted `(parent_id, child_row_pos)` for parents not live at index build time (empty in valid worlds).
    dangling_children: Vec<(Arc<str>, u32)>,
    /// Sorted `(joint_id, owner_row_pos)` for joints/bones not live at index build time (empty in valid worlds).
    dangling_deformers: Vec<(Arc<str>, u32)>,
}

impl DependencyIndex {
    #[inline]
    pub(super) fn has_deformers(&self) -> bool {
        !self.deformers_csr.is_empty() || !self.dangling_deformers.is_empty()
    }

    #[inline]
    pub(super) fn has_graph(&self) -> bool {
        self.has_hierarchy || self.has_deformers()
    }

    #[inline]
    fn find_row_pos(&self, id: &str) -> Option<usize> {
        self.row_ids
            .binary_search_by(|entry| entry.as_ref().cmp(id))
            .ok()
    }

    pub(super) fn for_each_child_id(&self, parent_id: &str, mut f: impl FnMut(&str)) {
        if !self.has_hierarchy {
            return;
        }
        if let Some(p_row) = self.find_row_pos(parent_id) {
            if !self.has_irregular_hierarchy {
                let p_topo = self.row_to_topo[p_row] as usize;
                let end = self.topo_nodes[p_topo].subtree_end as usize;
                for node in &self.topo_nodes[(p_topo + 1)..end] {
                    f(self.row_ids[node.row_pos as usize].as_ref());
                }
            } else {
                for &c_row in self.irregular_children_csr.neighbors(p_row) {
                    f(self.row_ids[c_row].as_ref());
                }
            }
        }
        if !self.dangling_children.is_empty() {
            let start = self
                .dangling_children
                .partition_point(|(k, _)| k.as_ref() < parent_id);
            for (k, c_row) in &self.dangling_children[start..] {
                if k.as_ref() != parent_id {
                    break;
                }
                f(self.row_ids[*c_row as usize].as_ref());
            }
        }
    }

    pub(super) fn for_each_deformer_owner_id(&self, joint_id: &str, mut f: impl FnMut(&str)) {
        if !self.has_deformers() {
            return;
        }
        if let Some(j_row) = self.find_row_pos(joint_id) {
            for &owner_row in self.deformers_csr.neighbors(j_row) {
                f(self.row_ids[owner_row].as_ref());
            }
        }
        if !self.dangling_deformers.is_empty() {
            let start = self
                .dangling_deformers
                .partition_point(|(k, _)| k.as_ref() < joint_id);
            for (k, owner_row) in &self.dangling_deformers[start..] {
                if k.as_ref() != joint_id {
                    break;
                }
                f(self.row_ids[*owner_row as usize].as_ref());
            }
        }
    }

    fn build_handle_to_row(world: &EngineWorld) -> Vec<u32> {
        let mut handle_to_row = vec![u32::MAX; world.entities.slot_capacity()];
        for (pos, &handle) in world.entities.ordered_handles().iter().enumerate() {
            handle_to_row[handle.index()] = pos as u32;
        }
        handle_to_row
    }

    pub(super) fn build(world: &EngineWorld) -> Self {
        let n = world.entities.len();
        let mut row_ids = Vec::with_capacity(n);
        let mut entities = Vec::with_capacity(n);
        let mut has_parent = Vec::with_capacity(n);
        let mut has_hierarchy = false;
        for (id_arc, meta) in world.entities.iter_arcs() {
            row_ids.push(Arc::clone(id_arc));
            entities.push(meta.entity);
            let hp = meta.parent.is_some();
            has_parent.push(hp);
            has_hierarchy |= hp;
        }

        let need_deformers =
            world.has_component_type::<Skin>() || world.has_component_type::<SpriteSkin2d>();
        let handle_to_row = if has_hierarchy || need_deformers {
            Self::build_handle_to_row(world)
        } else {
            Vec::new()
        };

        let mut has_irregular_hierarchy = false;
        let mut topo_nodes = Vec::new();
        let mut row_to_topo = Vec::new();
        let mut irregular_children_csr = CsrGraph::default();
        let mut dangling_children: Vec<(Arc<str>, u32)> = Vec::new();

        if has_hierarchy {
            let mut parent_rows = vec![u32::MAX; n];
            let mut child_counts = vec![0usize; n];
            let mut total_live_edges = 0usize;
            for (pos, (_, meta)) in world.entities.iter().enumerate() {
                if let Some(parent) = &meta.parent {
                    if let Some(p_handle) = world.entities.handle(parent) {
                        let p_row = handle_to_row[p_handle.index()];
                        if p_row != u32::MAX {
                            parent_rows[pos] = p_row;
                            child_counts[p_row as usize] += 1;
                            total_live_edges += 1;
                        } else {
                            has_irregular_hierarchy = true;
                            dangling_children.push((Arc::from(parent.as_str()), pos as u32));
                        }
                    } else {
                        has_irregular_hierarchy = true;
                        dangling_children.push((Arc::from(parent.as_str()), pos as u32));
                    }
                }
            }
            if !dangling_children.is_empty() {
                dangling_children.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
            }

            // Build flat CSR of direct live children in 2 contiguous Vecs.
            let mut offsets = Vec::with_capacity(n + 1);
            offsets.push(0usize);
            let mut acc = 0usize;
            for &c in &child_counts {
                acc += c;
                offsets.push(acc);
            }
            let mut edges = vec![0usize; total_live_edges];
            let mut cursor = offsets[..n].to_vec();
            for (child_pos, &p_row) in parent_rows.iter().enumerate() {
                if p_row != u32::MAX {
                    let slot = cursor[p_row as usize];
                    edges[slot] = child_pos;
                    cursor[p_row as usize] = slot + 1;
                }
            }

            // Iterative DFS pre-order from all roots so every parent precedes its
            // descendants and every subtree is a single contiguous slice.
            enum DfsFrame {
                Enter { row_pos: u32, parent_topo: u32 },
                Exit(usize),
            }

            topo_nodes = Vec::with_capacity(n);
            row_to_topo = vec![u32::MAX; n];
            let mut stack: Vec<DfsFrame> = Vec::with_capacity(n.min(256));
            for (root_pos, &parent_row) in parent_rows.iter().enumerate() {
                if parent_row != u32::MAX {
                    continue;
                }
                stack.push(DfsFrame::Enter {
                    row_pos: root_pos as u32,
                    parent_topo: u32::MAX,
                });
                while let Some(frame) = stack.pop() {
                    match frame {
                        DfsFrame::Enter {
                            row_pos,
                            parent_topo,
                        } => {
                            let topo_idx = topo_nodes.len();
                            row_to_topo[row_pos as usize] = topo_idx as u32;
                            topo_nodes.push(HierarchyNode {
                                row_pos,
                                entity: entities[row_pos as usize],
                                parent_topo,
                                subtree_end: (topo_idx + 1) as u32,
                            });
                            stack.push(DfsFrame::Exit(topo_idx));
                            let start = offsets[row_pos as usize];
                            let end = offsets[row_pos as usize + 1];
                            for &child_row in edges[start..end].iter().rev() {
                                stack.push(DfsFrame::Enter {
                                    row_pos: child_row as u32,
                                    parent_topo: topo_idx as u32,
                                });
                            }
                        }
                        DfsFrame::Exit(topo_idx) => {
                            topo_nodes[topo_idx].subtree_end = topo_nodes.len() as u32;
                        }
                    }
                }
            }

            if topo_nodes.len() < n {
                has_irregular_hierarchy = true;
                for row_pos in 0..n {
                    if row_to_topo[row_pos] == u32::MAX {
                        let topo_idx = topo_nodes.len();
                        row_to_topo[row_pos] = topo_idx as u32;
                        topo_nodes.push(HierarchyNode {
                            row_pos: row_pos as u32,
                            entity: entities[row_pos],
                            parent_topo: u32::MAX,
                            subtree_end: (topo_idx + 1) as u32,
                        });
                    }
                }
            }

            if has_irregular_hierarchy {
                irregular_children_csr = CsrGraph { offsets, edges };
            }
        }

        let (deformers_csr, dangling_deformers) = if need_deformers {
            Self::build_deformers(world, n, &handle_to_row)
        } else {
            (CsrGraph::default(), Vec::new())
        };

        Self {
            row_ids,
            entities,
            has_parent,
            has_hierarchy,
            has_irregular_hierarchy,
            topo_nodes,
            row_to_topo,
            irregular_children_csr,
            deformers_csr,
            dangling_children,
            dangling_deformers,
        }
    }

    pub(super) fn with_updated_deformers(&self, world: &EngineWorld) -> Self {
        let n = world.entities.len();
        let need_deformers =
            world.has_component_type::<Skin>() || world.has_component_type::<SpriteSkin2d>();
        let (deformers_csr, dangling_deformers) = if need_deformers {
            let handle_to_row = Self::build_handle_to_row(world);
            Self::build_deformers(world, n, &handle_to_row)
        } else {
            (CsrGraph::default(), Vec::new())
        };
        Self {
            row_ids: self.row_ids.clone(),
            entities: self.entities.clone(),
            has_parent: self.has_parent.clone(),
            has_hierarchy: self.has_hierarchy,
            has_irregular_hierarchy: self.has_irregular_hierarchy,
            topo_nodes: self.topo_nodes.clone(),
            row_to_topo: self.row_to_topo.clone(),
            irregular_children_csr: self.irregular_children_csr.clone(),
            deformers_csr,
            dangling_children: self.dangling_children.clone(),
            dangling_deformers,
        }
    }

    fn build_deformers(
        world: &EngineWorld,
        node_count: usize,
        handle_to_row: &[u32],
    ) -> (CsrGraph, Vec<(Arc<str>, u32)>) {
        let mut live_edges: Vec<(u32, u32)> = Vec::new();
        let mut dangling: Vec<(Arc<str>, u32)> = Vec::new();
        if world.has_component_type::<Skin>() {
            for (owner_handle, skin) in world.iter_handles::<Skin>() {
                let owner_row = handle_to_row[owner_handle.index()];
                for joint in &skin.joints {
                    if let Some(j_handle) = world.entities.handle(joint) {
                        let j_row = handle_to_row[j_handle.index()];
                        if j_row != u32::MAX {
                            live_edges.push((j_row, owner_row));
                            continue;
                        }
                    }
                    dangling.push((Arc::from(joint.as_str()), owner_row));
                }
            }
        }
        if world.has_component_type::<SpriteSkin2d>() {
            for (owner_handle, skin) in world.iter_handles::<SpriteSkin2d>() {
                let owner_row = handle_to_row[owner_handle.index()];
                for bone in &skin.bones {
                    if let Some(b_handle) = world.entities.handle(&bone.entity) {
                        let b_row = handle_to_row[b_handle.index()];
                        if b_row != u32::MAX {
                            live_edges.push((b_row, owner_row));
                            continue;
                        }
                    }
                    dangling.push((Arc::from(bone.entity.as_str()), owner_row));
                }
            }
        }
        if !dangling.is_empty() {
            dangling.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
            dangling.dedup();
        }
        if live_edges.is_empty() {
            return (CsrGraph::default(), dangling);
        }
        live_edges.sort_unstable();
        live_edges.dedup();
        let mut offsets = vec![0usize; node_count + 1];
        for &(j_row, _) in &live_edges {
            offsets[j_row as usize + 1] += 1;
        }
        for i in 0..node_count {
            offsets[i + 1] += offsets[i];
        }
        let edges: Vec<usize> = live_edges
            .iter()
            .map(|&(_, owner)| owner as usize)
            .collect();
        (CsrGraph { offsets, edges }, dangling)
    }
}
