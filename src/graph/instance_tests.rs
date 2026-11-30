//! Per-instance overrides, exposed parameters, titles, port identity and
//! ungrouping (`graph::instance`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::document::{CustomNodeFile, CustomNodeParameter, custom_node_interface};
use crate::graph::{Graph, NodeId, NodeType, PortKind, PortValue};

struct Dir(PathBuf);

impl Dir {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "patchwork_instance_{tag}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn catalog_node(label: &str) -> NodeType {
    let entry = crate::nodes::catalog()
        .into_iter()
        .find(|e| e.label == label)
        .unwrap_or_else(|| panic!("catalog entry {label}"));
    (entry.factory)()
}

fn slider(value: f32) -> NodeType {
    NodeType::Slider {
        value,
        min: -1000.0,
        max: 1000.0,
        step: 0.01,
        slider_color: [80, 160, 255],
        label: String::new(),
    }
}

fn save(graph: &Graph, path: &Path, name: &str) {
    let (inputs, outputs) = custom_node_interface(graph);
    CustomNodeFile {
        version: 1,
        name: name.to_string(),
        graph: graph.clone(),
        inputs,
        outputs,
        parameters: graph.exposed_parameters(),
    }
    .save(path)
    .unwrap();
}

fn instance(graph: &mut Graph, path: &Path) -> NodeId {
    let custom = CustomNodeFile::load(path).unwrap();
    graph.add_node(
        NodeType::CustomNodeInstance {
            file: path.to_string_lossy().into_owned(),
            inputs: custom.inputs,
            outputs: custom.outputs,
            package: None,
            overrides: Default::default(),
        },
        [0.0, 0.0],
    )
}

fn frame(graph: &mut Graph, now: f64) -> HashMap<(NodeId, usize), PortValue> {
    graph.expand_custom_nodes();
    let mut values = graph.evaluate(now);
    graph.apply_expanded_outputs(&mut values);
    graph.collapse_custom_nodes();
    values
}

fn float(values: &HashMap<(NodeId, usize), PortValue>, key: (NodeId, usize)) -> f32 {
    match values.get(&key) {
        Some(PortValue::Float(v)) => *v,
        other => panic!("expected float at {key:?}, got {other:?}"),
    }
}

struct Gain {
    path: PathBuf,
    factor: NodeId,
    input: NodeId,
    output: NodeId,
}

/// in × Factor(slider, exposed) → out
fn gain(dir: &Dir) -> Gain {
    let mut def = Graph::new();
    let input = def.add_node(
        NodeType::CustomInput {
            name: "In".into(),
            kind: PortKind::Number,
        },
        [0.0, 0.0],
    );
    let factor = def.add_node(slider(2.0), [0.0, 100.0]);
    let mul = def.add_node(catalog_node("Multiply"), [200.0, 0.0]);
    let output = def.add_node(
        NodeType::CustomOutput {
            name: "Out".into(),
            kind: PortKind::Number,
        },
        [400.0, 0.0],
    );
    def.add_connection(input, 0, mul, 0);
    def.add_connection(factor, 0, mul, 1);
    def.add_connection(mul, 0, output, 0);
    assert!(def.set_exposed(factor, Some("Factor".into())));
    let path = dir.join("gain.pwnode");
    save(&def, &path, "Gain");
    Gain {
        path,
        factor,
        input,
        output,
    }
}

fn slider_state(value: f32) -> serde_json::Value {
    serde_json::to_value(slider(value)).unwrap()
}

#[test]
fn exposed_parameters_are_saved_with_the_definition() {
    let dir = Dir::new("exposed");
    let g = gain(&dir);
    let file = CustomNodeFile::load(&g.path).unwrap();
    assert_eq!(
        file.parameters,
        vec![CustomNodeParameter {
            node: g.factor,
            label: "Factor".into()
        }]
    );
    // Files without parameters keep their exact format.
    let mut plain = file.clone();
    plain.parameters.clear();
    let text = serde_json::to_string(&plain).unwrap();
    assert!(!text.contains("parameters"));
}

#[test]
fn each_instance_keeps_its_own_parameter_values() {
    let dir = Dir::new("overrides");
    let g = gain(&dir);
    let mut graph = Graph::new();
    let source = graph.add_node(slider(5.0), [0.0, 0.0]);
    let a = instance(&mut graph, &g.path);
    let b = instance(&mut graph, &g.path);
    let c = instance(&mut graph, &g.path);
    for id in [a, b, c] {
        graph.add_connection(source, 0, id, 0);
    }
    assert!(graph.set_instance_override(b, g.factor, slider_state(3.0)));
    assert!(graph.set_instance_override(c, g.factor, slider_state(-1.0)));
    let values = frame(&mut graph, 1.0);
    assert_eq!(float(&values, (a, 0)), 10.0, "the definition's value");
    assert_eq!(float(&values, (b, 0)), 15.0);
    assert_eq!(float(&values, (c, 0)), -5.0);
    // The instance shows its definition's name and parameters.
    assert_eq!(graph.custom_instance_title(b).as_deref(), Some("Gain"));
    assert_eq!(graph.custom_details(b).unwrap().parameters.len(), 1);
    // Overrides are saved with the project and reloaded.
    let text = serde_json::to_string(&graph).unwrap();
    let mut reloaded: Graph = serde_json::from_str(&text).unwrap();
    reloaded.fix_next_id();
    let values = frame(&mut reloaded, 1.0);
    assert_eq!(float(&values, (b, 0)), 15.0);
    assert_eq!(float(&values, (c, 0)), -5.0);
}

#[test]
fn editing_the_definition_keeps_instance_overrides() {
    let dir = Dir::new("edit");
    let g = gain(&dir);
    let mut graph = Graph::new();
    let source = graph.add_node(slider(1.0), [0.0, 0.0]);
    let a = instance(&mut graph, &g.path);
    let b = instance(&mut graph, &g.path);
    graph.add_connection(source, 0, a, 0);
    graph.add_connection(source, 0, b, 0);
    graph.set_instance_override(b, g.factor, slider_state(7.0));
    frame(&mut graph, 1.0);

    // The definition gains an offset (+100) and its own factor becomes 4.
    std::thread::sleep(std::time::Duration::from_millis(20));
    let mut def = CustomNodeFile::load(&g.path).unwrap();
    def.graph.definition_parameters = def.parameters.clone();
    if let Some(node) = def.graph.nodes.get_mut(&g.factor) {
        node.node_type = slider(4.0);
    }
    let mul = def
        .graph
        .connections
        .iter()
        .find(|c| c.to_node == g.output)
        .unwrap()
        .from_node;
    let hundred = def.graph.add_node(slider(100.0), [0.0, 300.0]);
    let add = def.graph.add_node(catalog_node("Add"), [300.0, 0.0]);
    def.graph
        .remove_connections_where(|c| c.to_node == g.output);
    def.graph.add_connection(mul, 0, add, 0);
    def.graph.add_connection(hundred, 0, add, 1);
    def.graph.add_connection(add, 0, g.output, 0);
    save(&def.graph, &g.path, "Gain");

    let values = frame(&mut graph, 2.0);
    assert_eq!(
        float(&values, (a, 0)),
        1.0 * 4.0 + 100.0,
        "follows the definition"
    );
    assert_eq!(
        float(&values, (b, 0)),
        1.0 * 7.0 + 100.0,
        "keeps its override"
    );
    assert!(graph.custom_details(b).unwrap().stale_overrides.is_empty());
}

#[test]
fn an_override_for_a_removed_parameter_is_kept_and_reported() {
    let dir = Dir::new("stale");
    let g = gain(&dir);
    let mut graph = Graph::new();
    let a = instance(&mut graph, &g.path);
    graph.set_instance_override(a, g.factor, slider_state(9.0));
    frame(&mut graph, 1.0);
    std::thread::sleep(std::time::Duration::from_millis(20));
    let mut def = CustomNodeFile::load(&g.path).unwrap();
    def.graph.remove_node(g.factor);
    save(&def.graph, &g.path, "Gain");
    frame(&mut graph, 2.0);
    assert_eq!(
        graph.custom_details(a).unwrap().stale_overrides,
        vec![g.factor]
    );
    match &graph.nodes[&a].node_type {
        NodeType::CustomNodeInstance { overrides, .. } => {
            assert!(overrides.contains_key(&g.factor), "never silently deleted")
        }
        _ => unreachable!(),
    }
}

#[test]
fn a_renamed_port_keeps_every_instances_wires() {
    let dir = Dir::new("rename");
    let g = gain(&dir);
    let mut graph = Graph::new();
    let source = graph.add_node(slider(1.0), [0.0, 0.0]);
    let sink = graph.add_node(catalog_node("Add"), [400.0, 0.0]);
    let a = instance(&mut graph, &g.path);
    graph.add_connection(source, 0, a, 0);
    graph.add_connection(a, 0, sink, 0);
    frame(&mut graph, 1.0);

    std::thread::sleep(std::time::Duration::from_millis(20));
    let mut def = CustomNodeFile::load(&g.path).unwrap();
    for id in [g.input, g.output] {
        match &mut def.graph.nodes.get_mut(&id).unwrap().node_type {
            NodeType::CustomInput { name, .. } | NodeType::CustomOutput { name, .. } => {
                *name = format!("Renamed {name}")
            }
            _ => unreachable!(),
        }
    }
    save(&def.graph, &g.path, "Gain");
    let values = frame(&mut graph, 2.0);
    let report = graph.take_custom_port_events();
    assert!(
        report.removed.is_empty(),
        "no wire dropped: {:?}",
        report.removed
    );
    assert!(graph.connections.iter().any(|c| c.to_node == a));
    assert!(
        graph
            .connections
            .iter()
            .any(|c| c.from_node == a && c.to_node == sink)
    );
    assert_eq!(float(&values, (a, 0)), 2.0);
    match &graph.nodes[&a].node_type {
        NodeType::CustomNodeInstance { inputs, .. } => assert_eq!(inputs[0].name, "Renamed In"),
        _ => unreachable!(),
    }
}

#[test]
fn ungrouping_restores_the_inline_graph_with_its_overrides() {
    let dir = Dir::new("ungroup");
    let g = gain(&dir);
    let mut graph = Graph::new();
    let source = graph.add_node(slider(3.0), [0.0, 0.0]);
    let sink = graph.add_node(catalog_node("Add"), [400.0, 0.0]);
    let a = instance(&mut graph, &g.path);
    graph.add_connection(source, 0, a, 0);
    graph.add_connection(a, 0, sink, 0);
    graph.connections.last_mut().unwrap().label = "result".into();
    graph.set_instance_override(a, g.factor, slider_state(5.0));
    let before = float(&frame(&mut graph, 1.0), (sink, 0));
    assert_eq!(before, 15.0);

    let new_nodes = graph.ungroup_instance(a).unwrap();
    assert_eq!(
        new_nodes.len(),
        2,
        "factor and multiply; no interface nodes"
    );
    assert!(!graph.nodes.contains_key(&a));
    let after = float(&frame(&mut graph, 2.0), (sink, 0));
    assert_eq!(after, before, "same result inline");
    assert!(
        graph
            .connections
            .iter()
            .any(|c| c.to_node == sink && c.label == "result"),
        "wire labels survive"
    );
    // The .pwnode is untouched.
    assert!(CustomNodeFile::load(&g.path).is_ok());
}

#[test]
fn unloaded_or_packaged_instances_are_not_ungrouped() {
    let dir = Dir::new("ungroup_refused");
    let g = gain(&dir);
    let mut graph = Graph::new();
    let a = instance(&mut graph, &g.path);
    assert!(graph.ungroup_instance(a).is_err(), "not loaded yet");
    let plain = graph.add_node(slider(1.0), [0.0, 0.0]);
    assert!(graph.ungroup_instance(plain).is_err());
}
