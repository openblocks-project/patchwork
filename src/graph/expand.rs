//! Custom nodes run as part of the graph that contains them.
//!
//! Before the runtime part of a frame the editor (and the Player) calls
//! [`Graph::expand_custom_nodes`]: the inner nodes of every eligible
//! custom-node instance, at every nesting level, are moved into the
//! top-level graph under stable execution ids, and the connections are
//! replaced by an execution list in which each boundary is resolved (a
//! consumer inside reads whatever feeds the instance's input; a consumer
//! outside reads the inner node that feeds the `CustomOutput`). Every
//! editor pass (device polling, value injection, the GPU image loop, the
//! Dynamic re-evaluation pass, audio synchronization) then sees inner
//! nodes exactly as if they had been placed inline, so every value type
//! (numbers, text, images, GPU images, meshes, audio wiring) crosses the
//! boundary unchanged. [`Graph::collapse_custom_nodes`] moves the nodes
//! back into their runtime graphs and restores the document's
//! connections, so drawing, undo, saving and editing only ever see the
//! document.
//!
//! Every loaded, allowed instance is expanded. An inner node of a custom
//! node approved for less than the document keeps its custom node's own
//! (narrower) capability context: it is registered with
//! `capability::set_node_context`, and the graph and the editor's per-node
//! passes enter it around that node's code, as the nested evaluator did.
//!
//! See `docs/custom-nodes-tabs-library.md` §3.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

use super::{Connection, Graph, NodeId, NodeType};
use crate::node_trait::NodeBehavior;

/// Execution ids are allocated in `[EXEC_ID_BASE, EXEC_ID_LIMIT)`: above any
/// id a document realistically reaches, and below 2^24 so an id stays exact
/// when nodes pass it as an `f32` (audio sources do).
pub(crate) const EXEC_ID_BASE: NodeId = 1 << 23;
pub(crate) const EXEC_ID_LIMIT: NodeId = 1 << 24;
/// Bound on boundary hops while resolving a source (pass-through wiring
/// can otherwise loop through an instance and back).
const MAX_RESOLVE_DEPTH: usize = 64;

/// The chain of instance ids from the top-level graph to a runtime.
pub(crate) type RuntimePath = Vec<NodeId>;

/// Runtime-only expansion state of a graph (never saved or cloned).
#[derive(Default)]
pub struct ExpandState {
    active: Option<Active>,
    /// Execution id of each inner node, by (runtime path, inner id).
    pub(super) ids: HashMap<(RuntimePath, NodeId), NodeId>,
    used: HashSet<NodeId>,
    next: NodeId,
    /// Identity (address) of each runtime that was expanded, so a replaced
    /// or dropped runtime releases its execution ids.
    runtimes: HashMap<RuntimePath, usize>,
    /// Cached topological order of the expanded graph, by structure hash.
    topo: Option<(u64, Vec<NodeId>, Vec<NodeId>)>,
    last_hash: u64,
    /// Execution ids whose nodes went away; drained by the editor, which
    /// releases their device claims.
    released: Vec<NodeId>,
    /// Runtimes dropped by this graph (reloaded, deleted, refused). Kept
    /// until the next expansion so their nodes get `on_removed` with the id
    /// they ran under.
    pub(crate) graveyard: Vec<(NodeId, Box<Graph>)>,
}

impl Clone for ExpandState {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl std::fmt::Debug for ExpandState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExpandState")
            .field("active", &self.active.is_some())
            .field("ids", &self.ids.len())
            .finish()
    }
}

struct Active {
    doc_connections: Vec<Connection>,
    doc_topo: (Vec<NodeId>, Vec<NodeId>, bool),
    /// Set when the document's own connections changed while expanded.
    doc_changed: bool,
    hash: u64,
    /// (runtime path, inner id, execution id) of every moved node.
    moved: Vec<(RuntimePath, NodeId, NodeId)>,
    /// Each top-level instance output and the execution source it shows.
    aliases: Vec<((NodeId, usize), Option<(NodeId, usize)>)>,
    /// Top-level instances whose runtime is expanded (not evaluated).
    instances: HashSet<NodeId>,
}

/// Interface nodes of a graph in port order (NodeId order, as saved).
fn boundary(graph: &Graph, inputs: bool) -> Vec<NodeId> {
    let mut ids: Vec<NodeId> = graph
        .nodes
        .iter()
        .filter(|(_, n)| {
            if inputs {
                matches!(n.node_type, NodeType::CustomInput { .. })
            } else {
                matches!(n.node_type, NodeType::CustomOutput { .. })
            }
        })
        .map(|(&id, _)| id)
        .collect();
    ids.sort_unstable();
    ids
}

impl Graph {
    /// Whether `id` is a top-level instance whose inner nodes currently run
    /// in this graph (it is then not evaluated itself).
    pub(crate) fn is_expanded_instance(&self, id: NodeId) -> bool {
        self.expand
            .active
            .as_ref()
            .is_some_and(|a| a.instances.contains(&id))
    }

    /// Whether `id` is an inner custom-node node running in this graph
    /// (under its execution id) while it is expanded.
    pub fn is_inner_node(&self, id: NodeId) -> bool {
        self.is_expanded() && self.expand.used.contains(&id) && self.nodes.contains_key(&id)
    }

    /// Whether this graph is currently expanded.
    pub fn is_expanded(&self) -> bool {
        self.expand.active.is_some()
    }

    /// The runtime graph at `path` (the graph itself for an empty path).
    pub(crate) fn runtime_at(&self, path: &[NodeId]) -> Option<&Graph> {
        let mut graph = self;
        for id in path {
            graph = graph.custom_runtimes.get(id)?;
        }
        Some(graph)
    }

    pub(crate) fn runtime_at_mut(&mut self, path: &[NodeId]) -> Option<&mut Graph> {
        let mut graph = self;
        for id in path {
            graph = graph.custom_runtimes.get_mut(id)?;
        }
        Some(graph)
    }

    /// The rights the code calling into this graph has, as `runtime_rights`
    /// computes them for its runtimes.
    pub(crate) fn parent_rights(&self) -> crate::capability::CapSet {
        self.capabilities
            .context()
            .map(|context| context.effective())
            .unwrap_or_else(crate::capability::effective)
    }

    /// Load (if needed) and check one instance for expansion. True when its
    /// runtime and every nested runtime may run in this graph's context.
    fn prepare_expansion(&mut self, id: NodeId) -> bool {
        let Some((file, package)) = self.nodes.get(&id).and_then(|node| match &node.node_type {
            NodeType::CustomNodeInstance { file, package, .. } => {
                Some((file.clone(), package.clone()))
            }
            _ => None,
        }) else {
            return false;
        };
        if self
            .ensure_custom_runtime(id, &file, package.as_ref())
            .is_err()
        {
            // The nested path reports the error when it evaluates.
            return false;
        }
        let (rights, label) = self.runtime_rights(id);
        let Some(runtime) = self.custom_runtimes.get_mut(&id) else {
            return false;
        };
        runtime.capabilities.ensure(rights, &label);
        let _rights = runtime.capabilities.context().map(|c| c.enter());
        let mut nested: Vec<NodeId> = runtime
            .nodes
            .iter()
            .filter(|(_, n)| {
                matches!(n.node_type, NodeType::CustomNodeInstance { .. }) && !n.bypassed
            })
            .map(|(&id, _)| id)
            .collect();
        nested.sort_unstable();
        nested
            .into_iter()
            .all(|child| runtime.prepare_expansion(child))
    }

    /// Paths of `path`'s runtime and every nested (non-bypassed) runtime.
    fn collect_paths(&self, path: RuntimePath, out: &mut Vec<RuntimePath>) {
        let Some(runtime) = self.runtime_at(&path) else {
            return;
        };
        let mut nested: Vec<NodeId> = runtime
            .nodes
            .iter()
            .filter(|(_, n)| {
                matches!(n.node_type, NodeType::CustomNodeInstance { .. }) && !n.bypassed
            })
            .map(|(&id, _)| id)
            .collect();
        nested.sort_unstable();
        out.push(path.clone());
        for child in nested {
            let mut child_path = path.clone();
            child_path.push(child);
            self.collect_paths(child_path, out);
        }
    }

    fn exec_id(&mut self, path: &[NodeId], inner: NodeId) -> NodeId {
        let key = (path.to_vec(), inner);
        if let Some(&id) = self.expand.ids.get(&key) {
            return id;
        }
        if self.expand.next < EXEC_ID_BASE {
            self.expand.next = EXEC_ID_BASE;
        }
        let id = loop {
            let candidate = self.expand.next;
            self.expand.next += 1;
            if self.expand.next >= EXEC_ID_LIMIT {
                self.expand.next = EXEC_ID_BASE;
            }
            if !self.expand.used.contains(&candidate) && !self.nodes.contains_key(&candidate) {
                break candidate;
            }
        };
        self.expand.used.insert(id);
        self.expand.ids.insert(key, id);
        id
    }

    /// Execution id of a node at `path` (its own id at the top level).
    fn exec_of(&self, path: &[NodeId], node: NodeId) -> Option<NodeId> {
        if path.is_empty() {
            return Some(node);
        }
        self.expand.ids.get(&(path.to_vec(), node)).copied()
    }

    /// The execution source of output `port` of `node` at `path`.
    fn resolve_source(
        &self,
        path: &[NodeId],
        node: NodeId,
        port: usize,
        expanded: &HashSet<RuntimePath>,
        depth: usize,
    ) -> Option<(NodeId, usize)> {
        if depth > MAX_RESOLVE_DEPTH {
            return None;
        }
        let level = self.runtime_at(path)?;
        let n = level.nodes.get(&node)?;
        match &n.node_type {
            NodeType::CustomInput { .. } if !path.is_empty() => {
                let index = boundary(level, true).iter().position(|&id| id == node)?;
                let (parent_path, instance) = (&path[..path.len() - 1], *path.last()?);
                let parent = self.runtime_at(parent_path)?;
                let feed = parent
                    .connections
                    .iter()
                    .find(|c| c.to_node == instance && c.to_port == index)?;
                self.resolve_source(
                    parent_path,
                    feed.from_node,
                    feed.from_port,
                    expanded,
                    depth + 1,
                )
            }
            NodeType::CustomNodeInstance { .. } => {
                let mut child = path.to_vec();
                child.push(node);
                if !expanded.contains(&child) {
                    return Some((self.exec_of(path, node)?, port));
                }
                let runtime = self.runtime_at(&child)?;
                let output = *boundary(runtime, false).get(port)?;
                let feed = runtime
                    .connections
                    .iter()
                    .find(|c| c.to_node == output && c.to_port == 0)?;
                self.resolve_source(&child, feed.from_node, feed.from_port, expanded, depth + 1)
            }
            _ => Some((self.exec_of(path, node)?, port)),
        }
    }

    /// Release the execution ids allocated for `path`.
    fn release_path(&mut self, path: &[NodeId]) {
        let keys: Vec<(RuntimePath, NodeId)> = self
            .expand
            .ids
            .keys()
            .filter(|(p, _)| p.as_slice() == path)
            .cloned()
            .collect();
        for key in keys {
            if let Some(id) = self.expand.ids.remove(&key) {
                self.expand.used.remove(&id);
                self.expand.released.push(id);
                crate::capability::set_node_context(id, None);
            }
        }
    }

    /// Give every node of a dropped runtime `on_removed` with the id it ran
    /// under, and release its execution ids.
    fn retire_runtime(&mut self, path: RuntimePath, mut runtime: Box<Graph>) {
        for (&inner, node) in runtime.nodes.iter_mut() {
            let id = self.exec_of(&path, inner).unwrap_or(inner);
            if let NodeType::Dynamic { inner } = &mut node.node_type {
                inner.node.on_removed(id);
            }
        }
        self.release_path(&path);
        let children: Vec<(NodeId, Box<Graph>)> = runtime.custom_runtimes.drain().collect();
        let buried = std::mem::take(&mut runtime.expand.graveyard);
        for (child, graph) in children.into_iter().chain(buried) {
            let mut child_path = path.clone();
            child_path.push(child);
            self.retire_runtime(child_path, graph);
        }
    }

    /// Retire the runtimes dropped anywhere below `path` since last time.
    fn drain_graveyards(&mut self, path: RuntimePath) {
        let Some(level) = self.runtime_at_mut(&path) else {
            return;
        };
        let dead = std::mem::take(&mut level.expand.graveyard);
        let children: Vec<NodeId> = level.custom_runtimes.keys().copied().collect();
        for (instance, runtime) in dead {
            let mut child = path.clone();
            child.push(instance);
            self.retire_runtime(child, runtime);
        }
        for instance in children {
            let mut child = path.clone();
            child.push(instance);
            self.drain_graveyards(child);
        }
    }

    /// Drop a cached runtime, keeping it until the next expansion so its
    /// nodes are released with the ids they ran under.
    pub(crate) fn discard_runtime(&mut self, id: NodeId) -> bool {
        match self.custom_runtimes.remove(&id) {
            Some(mut runtime) => {
                // Its rights end now, as when it was dropped (workers it
                // started stop acting); only the node objects wait.
                runtime.revoke_capabilities();
                self.expand.graveyard.push((id, runtime));
                true
            }
            None => false,
        }
    }

    /// Revoke this graph's capability context and those of all its
    /// runtimes (and of runtimes waiting in its graveyard).
    pub(crate) fn revoke_capabilities(&mut self) {
        self.capabilities.revoke();
        for runtime in self.custom_runtimes.values_mut() {
            runtime.revoke_capabilities();
        }
        for (_, runtime) in self.expand.graveyard.iter_mut() {
            runtime.revoke_capabilities();
        }
    }

    /// Hand this graph's expansion bookkeeping to the graph that replaces
    /// it (undo, redo): see [`Self::restore_expansion_state`].
    pub(crate) fn take_expansion_state(&mut self) -> ExpandState {
        self.collapse_custom_nodes();
        let mut state = std::mem::take(&mut self.expand);
        // Runtimes this graph dropped end with it.
        for (_, runtime) in state.graveyard.iter_mut() {
            runtime.revoke_capabilities();
        }
        state
    }

    /// Take over a replaced graph's execution ids. Runtimes are matched by
    /// identity, so every id of the old graph's runtimes is released at the
    /// next expansion (the replacement's runtimes are other objects).
    pub(crate) fn restore_expansion_state(&mut self, mut state: ExpandState) {
        let paths: Vec<RuntimePath> = state.runtimes.keys().cloned().collect();
        state.runtimes.clear();
        state.topo = None;
        let graveyard = std::mem::take(&mut state.graveyard);
        self.expand = state;
        for path in paths {
            self.release_path(&path);
        }
        for (instance, runtime) in graveyard {
            self.retire_runtime(vec![instance], runtime);
        }
    }

    /// Execution ids whose nodes went away since the last call. The editor
    /// releases their device claims (as for a deleted node).
    pub fn take_released_runtime_nodes(&mut self) -> Vec<NodeId> {
        std::mem::take(&mut self.expand.released)
    }

    /// Move the inner nodes of every eligible custom-node instance into this
    /// graph for execution. No-op when already expanded.
    pub fn expand_custom_nodes(&mut self) {
        if self.expand.active.is_some() {
            return;
        }
        self.drain_graveyards(Vec::new());
        let mut tops: Vec<NodeId> = self
            .nodes
            .iter()
            .filter(|(_, n)| {
                matches!(n.node_type, NodeType::CustomNodeInstance { .. }) && !n.bypassed
            })
            .map(|(&id, _)| id)
            .collect();
        tops.sort_unstable();
        if tops.is_empty() && self.expand.runtimes.is_empty() {
            return;
        }
        let eligible: Vec<NodeId> = {
            let _rights = self.capabilities.context().map(|c| c.enter());
            tops.into_iter()
                .filter(|&id| self.prepare_expansion(id))
                .collect()
        };
        let mut paths: Vec<RuntimePath> = Vec::new();
        for &id in &eligible {
            self.collect_paths(vec![id], &mut paths);
        }
        // Runtimes no longer expanded, or replaced, release their ids.
        let current: HashMap<RuntimePath, usize> = paths
            .iter()
            .filter_map(|p| {
                self.runtime_at(p)
                    .map(|g| (p.clone(), g as *const Graph as usize))
            })
            .collect();
        let stale: Vec<RuntimePath> = self
            .expand
            .runtimes
            .iter()
            .filter(|(p, ptr)| current.get(*p) != Some(*ptr))
            .map(|(p, _)| p.clone())
            .collect();
        for path in stale {
            self.release_path(&path);
        }
        self.expand.runtimes = current;
        if paths.is_empty() {
            return;
        }
        let expanded: HashSet<RuntimePath> = paths.iter().cloned().collect();

        // Execution ids of every inner node that runs.
        let mut moved: Vec<(RuntimePath, NodeId, NodeId)> = Vec::new();
        for path in &paths {
            let Some(level) = self.runtime_at(path) else {
                continue;
            };
            let mut inner: Vec<NodeId> = level
                .nodes
                .iter()
                .filter(|(id, n)| match &n.node_type {
                    NodeType::CustomInput { .. } | NodeType::CustomOutput { .. } => false,
                    NodeType::CustomNodeInstance { .. } => {
                        let mut child = path.clone();
                        child.push(**id);
                        !expanded.contains(&child)
                    }
                    _ => true,
                })
                .map(|(&id, _)| id)
                .collect();
            inner.sort_unstable();
            for id in inner {
                let exec = self.exec_id(path, id);
                moved.push((path.clone(), id, exec));
            }
        }

        // The execution connection list.
        let mut connections: Vec<Connection> = Vec::new();
        let levels: Vec<RuntimePath> = std::iter::once(Vec::new())
            .chain(paths.iter().cloned())
            .collect();
        for path in &levels {
            let Some(level) = self.runtime_at(path) else {
                continue;
            };
            for c in &level.connections {
                let Some(to) = level.nodes.get(&c.to_node) else {
                    continue;
                };
                match &to.node_type {
                    NodeType::CustomOutput { .. } | NodeType::CustomInput { .. }
                        if !path.is_empty() =>
                    {
                        continue;
                    }
                    NodeType::CustomNodeInstance { .. } => {
                        let mut child = path.clone();
                        child.push(c.to_node);
                        if expanded.contains(&child) {
                            continue;
                        }
                    }
                    _ => {}
                }
                let Some((from_node, from_port)) =
                    self.resolve_source(path, c.from_node, c.from_port, &expanded, 0)
                else {
                    continue;
                };
                let Some(to_node) = self.exec_of(path, c.to_node) else {
                    continue;
                };
                connections.push(Connection {
                    from_node,
                    from_port,
                    to_node,
                    to_port: c.to_port,
                    label: c.label.clone(),
                });
            }
        }

        // What each top-level instance output shows.
        let mut aliases = Vec::new();
        for &id in &eligible {
            let outputs = match self.nodes.get(&id).map(|n| &n.node_type) {
                Some(NodeType::CustomNodeInstance { outputs, .. }) => outputs.len(),
                _ => 0,
            };
            for port in 0..outputs {
                aliases.push(((id, port), self.resolve_source(&[], id, port, &expanded, 0)));
            }
        }

        // Structure hash (decides whether the cached order is still valid).
        let mut node_ids: Vec<NodeId> = self
            .nodes
            .keys()
            .copied()
            .chain(moved.iter().map(|m| m.2))
            .collect();
        node_ids.sort_unstable();
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        node_ids.hash(&mut hasher);
        for c in &connections {
            (c.from_node, c.from_port, c.to_node, c.to_port).hash(&mut hasher);
        }
        let hash = hasher.finish();

        // Inner nodes of a custom node approved for less than this graph run
        // in their custom node's own context.
        let own_rights = self.parent_rights();
        for (path, _, exec) in &moved {
            let context = self
                .runtime_at(path)
                .and_then(|runtime| runtime.capabilities.context())
                .filter(|context| context.effective() != own_rights)
                .cloned();
            crate::capability::set_node_context(*exec, context);
        }

        // Move the nodes in.
        for (path, inner, exec) in &moved {
            if let Some(mut node) = self
                .runtime_at_mut(path)
                .and_then(|g| g.nodes.remove(inner))
            {
                node.id = *exec;
                self.nodes.insert(*exec, node);
            }
        }
        let doc_connections = std::mem::replace(&mut self.connections, connections);
        let doc_topo = (
            std::mem::take(&mut self.topo_order),
            std::mem::take(&mut self.cyclic_nodes),
            self.topo_dirty,
        );
        match &self.expand.topo {
            Some((cached, order, cyclic)) if *cached == hash => {
                self.topo_order = order.clone();
                self.cyclic_nodes = cyclic.clone();
                self.topo_dirty = false;
            }
            _ => self.topo_dirty = true,
        }
        if hash != self.expand.last_hash {
            self.expand.last_hash = hash;
            self.audio_topology_dirty = true;
        }
        self.expand.active = Some(Active {
            doc_connections,
            doc_topo,
            doc_changed: false,
            hash,
            moved,
            aliases,
            instances: eligible.into_iter().collect(),
        });
    }

    /// Give each expanded instance's outputs the values of their sources, so
    /// the canvas shows what flows out of the custom node.
    pub fn apply_expanded_outputs(&self, values: &mut HashMap<(NodeId, usize), super::PortValue>) {
        let Some(active) = &self.expand.active else {
            return;
        };
        for ((instance, port), source) in &active.aliases {
            let value = source
                .and_then(|s| values.get(&s).cloned())
                .unwrap_or(super::PortValue::None);
            values.insert((*instance, *port), value);
        }
    }

    /// Move inner nodes back into their runtimes and restore the document's
    /// connections. Errors of inner nodes are shown on their top-level
    /// instance. No-op when not expanded.
    pub fn collapse_custom_nodes(&mut self) {
        let Some(active) = self.expand.active.take() else {
            return;
        };
        // Errors inside a custom node belong to its instance.
        let mut inner_errors: HashMap<NodeId, String> = HashMap::new();
        for (path, _, exec) in &active.moved {
            if let Some(error) = crate::node_errors::get(*exec) {
                let title = self
                    .nodes
                    .get(exec)
                    .map(|n| n.node_type.title().to_string())
                    .unwrap_or_default();
                inner_errors
                    .entry(path[0])
                    .or_insert_with(|| format!("Inside: {title}: {}", error.message));
            }
        }
        for &instance in &active.instances {
            match inner_errors.remove(&instance) {
                Some(message) => crate::node_errors::report_for(instance, message),
                None => crate::node_errors::clear(instance),
            }
        }
        if !self.topo_dirty {
            self.expand.topo = Some((
                active.hash,
                std::mem::take(&mut self.topo_order),
                std::mem::take(&mut self.cyclic_nodes),
            ));
        } else {
            self.expand.topo = None;
        }
        for (path, inner, exec) in active.moved {
            let Some(mut node) = self.nodes.remove(&exec) else {
                continue;
            };
            node.id = inner;
            match self.runtime_at_mut(&path) {
                Some(runtime) => {
                    runtime.nodes.insert(inner, node);
                }
                None => {
                    if let NodeType::Dynamic { inner } = &mut node.node_type {
                        inner.node.on_removed(exec);
                    }
                    self.expand.released.push(exec);
                }
            }
        }
        self.connections = active.doc_connections;
        let (order, cyclic, dirty) = active.doc_topo;
        self.topo_order = order;
        self.cyclic_nodes = cyclic;
        self.topo_dirty = dirty || active.doc_changed;
    }

    /// Remove connections matching `remove`, from the document's own list
    /// as well while expanded (the execution list is rebuilt next frame).
    pub fn remove_connections_where(&mut self, remove: impl Fn(&Connection) -> bool) -> bool {
        let before = self.connections.len();
        self.connections.retain(|c| !remove(c));
        let mut changed = self.connections.len() != before;
        if let Some(active) = &mut self.expand.active {
            let before = active.doc_connections.len();
            active.doc_connections.retain(|c| !remove(c));
            if active.doc_connections.len() != before {
                active.doc_changed = true;
                changed = true;
            }
        }
        if changed {
            self.mark_topo_dirty();
        }
        changed
    }

    /// Every execution and node id this graph's runtime uses (top-level
    /// nodes and inner nodes of expanded custom nodes), giving each
    /// `Dynamic` node `on_removed`. Used when a document stops running:
    /// the caller then releases every device claim for these ids.
    pub fn release_runtime(&mut self) -> Vec<NodeId> {
        self.collapse_custom_nodes();
        self.drain_graveyards(Vec::new());
        let mut ids: Vec<NodeId> = Vec::new();
        for (&id, node) in self.nodes.iter_mut() {
            if let NodeType::Dynamic { inner } = &mut node.node_type {
                inner.node.on_removed(id);
            }
            ids.push(id);
        }
        let keys: Vec<(RuntimePath, NodeId, NodeId)> = self
            .expand
            .ids
            .iter()
            .map(|((p, inner), &exec)| (p.clone(), *inner, exec))
            .collect();
        for (path, inner, exec) in keys {
            if let Some(node) = self
                .runtime_at_mut(&path)
                .and_then(|g| g.nodes.get_mut(&inner))
            {
                if let NodeType::Dynamic { inner } = &mut node.node_type {
                    inner.node.on_removed(exec);
                }
            }
            ids.push(exec);
        }
        ids.extend(std::mem::take(&mut self.expand.released));
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// Node types inside the runtime of `id` that need an editor pass and so
    /// do not run in the nested evaluator.
    pub(crate) fn nested_unsupported_types(runtime: &Graph) -> Vec<String> {
        let mut names: Vec<String> = runtime
            .nodes
            .values()
            .filter(|n| {
                crate::graph::group::group_support(&n.node_type)
                    == crate::graph::group::GroupSupport::Unsupported
            })
            .map(|n| n.node_type.title().to_string())
            .collect();
        names.sort();
        names.dedup();
        names
    }
}

impl Graph {
    /// Test hook: start this graph's node and execution ids at `base`, so a
    /// test using the process-wide error registry shares no id with others.
    #[cfg(test)]
    pub(crate) fn use_unique_ids_for_test(&mut self, base: NodeId) {
        self.next_id = self.next_id.max(base);
        self.expand.next = EXEC_ID_BASE + base;
    }
}

#[cfg(test)]
#[path = "expand_tests.rs"]
mod tests;
