//! Custom-node instances: exposed parameters, per-instance overrides,
//! titles and ungrouping. See `docs/custom-nodes-tabs-library.md` §4–§5.

use std::collections::HashMap;

use super::{CustomDetails, Graph, Node, NodeId, NodeType};
use crate::document::CustomNodeParameter;
use crate::node_trait::NodeBehavior;

impl Graph {
    /// In a definition: the exposed parameters whose inner node still exists.
    pub fn exposed_parameters(&self) -> Vec<CustomNodeParameter> {
        self.definition_parameters
            .iter()
            .filter(|p| self.nodes.contains_key(&p.node))
            .cloned()
            .collect()
    }

    /// In a definition: whether `node` is exposed as a parameter.
    pub fn is_exposed(&self, node: NodeId) -> bool {
        self.definition_parameters.iter().any(|p| p.node == node)
    }

    /// In a definition: expose `node` as a parameter (with `label`) or, with
    /// `None`, stop exposing it. Interface nodes and instances are not
    /// parameters. Returns whether anything changed.
    pub fn set_exposed(&mut self, node: NodeId, label: Option<String>) -> bool {
        let exposable = self.nodes.get(&node).is_some_and(|n| {
            !matches!(
                n.node_type,
                NodeType::CustomInput { .. }
                    | NodeType::CustomOutput { .. }
                    | NodeType::CustomNodeInstance { .. }
            )
        });
        match label {
            Some(label) if exposable => {
                let label = if label.trim().is_empty() {
                    self.nodes[&node].node_type.title().to_string()
                } else {
                    label
                };
                if let Some(existing) = self
                    .definition_parameters
                    .iter_mut()
                    .find(|p| p.node == node)
                {
                    if existing.label == label {
                        return false;
                    }
                    existing.label = label;
                } else {
                    self.definition_parameters
                        .push(CustomNodeParameter { node, label });
                }
                true
            }
            Some(_) => false,
            None => {
                let before = self.definition_parameters.len();
                self.definition_parameters.retain(|p| p.node != node);
                self.definition_parameters.len() != before
            }
        }
    }

    /// What an instance's missing definition is: the file it looks for
    /// (ordinary custom nodes), or its package reference when that version
    /// cannot be found. `None` when it loads, or fails for another reason.
    pub fn missing_definition(&self, instance: NodeId) -> Option<MissingDefinition> {
        let NodeType::CustomNodeInstance { file, package, .. } =
            &self.nodes.get(&instance)?.node_type
        else {
            return None;
        };
        match package {
            None => (!file.is_empty() && !std::path::Path::new(file).is_file())
                .then(|| MissingDefinition::File(file.clone())),
            Some(reference) => {
                let failed = self.custom_runtime_failures.contains_key(&instance)
                    && !self.custom_blocked.contains_key(&instance)
                    && !self.custom_runtimes.contains_key(&instance);
                failed.then(|| MissingDefinition::Package(reference.to_string()))
            }
        }
    }

    /// The loaded definition details of an instance (name, parameters).
    pub fn custom_details(&self, instance: NodeId) -> Option<&CustomDetails> {
        self.custom_details.get(&instance)
    }

    /// An inner node of an instance's (collapsed) runtime.
    pub fn inner_node_mut(&mut self, instance: NodeId, inner: NodeId) -> Option<&mut Node> {
        self.custom_runtimes
            .get_mut(&instance)
            .and_then(|runtime| runtime.nodes.get_mut(&inner))
    }

    /// The id an inner node runs under while expanded (its values, previews
    /// and device claims use it), if it has run.
    pub fn inner_exec_id(&self, instance: NodeId, inner: NodeId) -> Option<NodeId> {
        self.expand.ids.get(&(vec![instance], inner)).copied()
    }

    /// The title an instance shows: its definition's name (or file name).
    pub fn custom_instance_title(&self, instance: NodeId) -> Option<String> {
        self.custom_instance_title_of(instance, &self.nodes.get(&instance)?.node_type)
    }

    /// [`Self::custom_instance_title`] for a node held outside the graph
    /// (the canvas takes each node out while drawing it).
    pub fn custom_instance_title_of(
        &self,
        instance: NodeId,
        node_type: &NodeType,
    ) -> Option<String> {
        let NodeType::CustomNodeInstance { file, package, .. } = node_type else {
            return None;
        };
        if let Some(details) = self.custom_details.get(&instance) {
            if !details.name.trim().is_empty() {
                return Some(details.name.clone());
            }
        }
        if let Some(package) = package {
            return Some(package.id.clone());
        }
        std::path::Path::new(file)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
    }

    /// Store `state` as this instance's value for exposed inner node
    /// `inner`. Returns whether the instance changed.
    pub fn set_instance_override(
        &mut self,
        instance: NodeId,
        inner: NodeId,
        state: serde_json::Value,
    ) -> bool {
        match self.nodes.get_mut(&instance).map(|n| &mut n.node_type) {
            Some(NodeType::CustomNodeInstance { overrides, .. }) => {
                if overrides.get(&inner) == Some(&state) {
                    return false;
                }
                overrides.insert(inner, state);
                true
            }
            _ => false,
        }
    }

    /// Remove an instance's own value for `inner` (back to the
    /// definition's value at the next reload). Returns whether it changed.
    pub fn clear_instance_override(&mut self, instance: NodeId, inner: NodeId) -> bool {
        let removed = match self.nodes.get_mut(&instance).map(|n| &mut n.node_type) {
            Some(NodeType::CustomNodeInstance { overrides, .. }) => {
                overrides.remove(&inner).is_some()
            }
            _ => false,
        };
        if removed {
            // Reload so the definition's value applies again.
            self.discard_runtime(instance);
            self.custom_runtime_modified.remove(&instance);
        }
        removed
    }

    /// Replace a custom-node instance by the nodes of its definition (with
    /// this instance's overrides), reconnecting the wires that went through
    /// its ports. Returns the new nodes. The `.pwnode` is not touched.
    ///
    /// Only ordinary (loose) custom nodes that are loaded and allowed to run
    /// can be ungrouped: published packages are immutable and stay packages
    /// (Duplicate for Editing makes an editable copy).
    pub fn ungroup_instance(&mut self, instance: NodeId) -> Result<Vec<NodeId>, String> {
        self.ungroup_precheck(instance)?;
        self.ungroup_checked(instance)
    }

    /// Why `instance` cannot be ungrouped, if it cannot (nothing changes).
    pub fn ungroup_precheck(&mut self, instance: NodeId) -> Result<(), String> {
        let Some(NodeType::CustomNodeInstance { file, package, .. }) =
            self.nodes.get(&instance).map(|n| n.node_type.clone())
        else {
            return Err("Only a custom node can be ungrouped.".to_string());
        };
        if package.is_some() || self.file_in_package(instance, &file) {
            return Err(
                "This custom node is a published Library package and cannot be ungrouped. \
                 Use Duplicate for Editing to make an editable copy first."
                    .to_string(),
            );
        }
        if !self.custom_runtimes.contains_key(&instance) {
            return Err(
                "This custom node is not loaded (missing, blocked or not yet run), so it \
                 cannot be ungrouped."
                    .to_string(),
            );
        }
        if self.is_expanded() {
            return Err("Ungrouping is not possible while the graph runs.".to_string());
        }
        Ok(())
    }

    fn ungroup_checked(&mut self, instance: NodeId) -> Result<Vec<NodeId>, String> {
        let Some(runtime) = self.custom_runtimes.get(&instance) else {
            return Err("This custom node is not loaded.".to_string());
        };
        // Copy the definition: every node is rebuilt from its saved state.
        let definition: Graph = (**runtime).clone();
        let inputs = interface_nodes(&definition, true);
        let outputs = interface_nodes(&definition, false);
        let base = self.nodes[&instance].pos;
        let origin = definition
            .nodes
            .values()
            .filter(|n| !is_interface(&n.node_type))
            .fold([f32::MAX, f32::MAX], |m, n| {
                [m[0].min(n.pos[0]), m[1].min(n.pos[1])]
            });

        let external_in: HashMap<usize, (NodeId, usize)> = self
            .connections
            .iter()
            .filter(|c| c.to_node == instance)
            .map(|c| (c.to_port, (c.from_node, c.from_port)))
            .collect();
        let external_out: Vec<(usize, NodeId, usize)> = self
            .connections
            .iter()
            .filter(|c| c.from_node == instance)
            .map(|c| (c.from_port, c.to_node, c.to_port))
            .collect();
        let labels: HashMap<(NodeId, usize, NodeId, usize), String> = self
            .connections
            .iter()
            .filter(|c| c.from_node == instance || c.to_node == instance)
            .map(|c| {
                (
                    (c.from_node, c.from_port, c.to_node, c.to_port),
                    c.label.clone(),
                )
            })
            .collect();

        // New nodes, in id order so their ids follow the definition's order.
        let mut inner_ids: Vec<NodeId> = definition
            .nodes
            .iter()
            .filter(|(_, n)| !is_interface(&n.node_type))
            .map(|(&id, _)| id)
            .collect();
        inner_ids.sort_unstable();
        let mut new_id: HashMap<NodeId, NodeId> = HashMap::new();
        for inner in &inner_ids {
            let node = &definition.nodes[inner];
            let pos = [
                base[0] + node.pos[0] - origin[0],
                base[1] + node.pos[1] - origin[1],
            ];
            let id = self.add_node(node.node_type.clone(), pos);
            if let Some(added) = self.nodes.get_mut(&id) {
                added.bypassed = node.bypassed;
            }
            new_id.insert(*inner, id);
        }

        // The sources each inner consumer reads, through the boundary.
        let mut wires: Vec<(NodeId, usize, NodeId, usize, String)> = Vec::new();
        for c in &definition.connections {
            let to_output = outputs.iter().position(|&o| o == c.to_node);
            let from_input = inputs.iter().position(|&i| i == c.from_node);
            let source = match from_input {
                Some(k) => external_in.get(&k).copied(),
                None => new_id.get(&c.from_node).map(|&id| (id, c.from_port)),
            };
            let Some((from, from_port)) = source else {
                continue;
            };
            match to_output {
                Some(j) => {
                    for &(port, to, to_port) in &external_out {
                        if port == j {
                            let label = labels
                                .get(&(instance, j, to, to_port))
                                .cloned()
                                .unwrap_or_default();
                            wires.push((from, from_port, to, to_port, label));
                        }
                    }
                }
                None => {
                    let Some(&to) = new_id.get(&c.to_node) else {
                        continue;
                    };
                    let label = match from_input {
                        Some(k) => external_in
                            .get(&k)
                            .and_then(|&(f, fp)| labels.get(&(f, fp, instance, k)).cloned())
                            .unwrap_or_default(),
                        None => c.label.clone(),
                    };
                    wires.push((from, from_port, to, c.to_port, label));
                }
            }
        }
        self.remove_node(instance);
        for (from, from_port, to, to_port, label) in wires {
            self.add_connection(from, from_port, to, to_port);
            if !label.is_empty() {
                if let Some(c) = self.connections.iter_mut().rev().find(|c| {
                    (c.from_node, c.from_port, c.to_node, c.to_port)
                        == (from, from_port, to, to_port)
                }) {
                    c.label = label;
                }
            }
        }
        Ok(inner_ids.iter().map(|i| new_id[i]).collect())
    }
}

/// A custom node's definition that cannot be found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MissingDefinition {
    /// An ordinary custom node's file.
    File(String),
    /// A Library package version (`id@version/entry`).
    Package(String),
}

fn is_interface(node_type: &NodeType) -> bool {
    matches!(
        node_type,
        NodeType::CustomInput { .. } | NodeType::CustomOutput { .. }
    )
}

/// Interface nodes in port order (NodeId order, as saved).
fn interface_nodes(graph: &Graph, inputs: bool) -> Vec<NodeId> {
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

#[cfg(test)]
#[path = "instance_tests.rs"]
mod tests;
