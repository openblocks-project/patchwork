//! Custom nodes expanded for execution (`graph::expand`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::{EXEC_ID_BASE, EXEC_ID_LIMIT};
use crate::document::{CustomNodeFile, custom_node_interface};
use crate::graph::{Graph, ImageData, NodeId, NodeType, PortKind, PortValue};
use crate::node_trait::NodeBehavior;

struct Dir(PathBuf);

impl Dir {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "patchwork_expand_{tag}_{}_{}",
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

fn input(name: &str, kind: PortKind) -> NodeType {
    NodeType::CustomInput {
        name: name.to_string(),
        kind,
    }
}

fn output(name: &str, kind: PortKind) -> NodeType {
    NodeType::CustomOutput {
        name: name.to_string(),
        kind,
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
        parameters: Vec::new(),
    }
    .save(path)
    .unwrap();
}

fn instance(graph: &mut Graph, path: &Path, pos: [f32; 2]) -> NodeId {
    let custom = CustomNodeFile::load(path).unwrap();
    graph.add_node(
        NodeType::CustomNodeInstance {
            file: path.to_string_lossy().into_owned(),
            inputs: custom.inputs,
            outputs: custom.outputs,
            package: None,
            overrides: Default::default(),
        },
        pos,
    )
}

fn float(values: &HashMap<(NodeId, usize), PortValue>, key: (NodeId, usize)) -> f32 {
    match values.get(&key) {
        Some(PortValue::Float(v)) => *v,
        other => panic!("expected float at {key:?}, got {other:?}"),
    }
}

/// One frame as the editor runs it.
fn frame(graph: &mut Graph, now: f64) -> HashMap<(NodeId, usize), PortValue> {
    graph.expand_custom_nodes();
    let mut values = graph.evaluate(now);
    graph.apply_expanded_outputs(&mut values);
    graph.collapse_custom_nodes();
    values
}

/// in → Add(+ Slider 10) → out
fn add_ten(dir: &Dir, name: &str) -> PathBuf {
    let mut def = Graph::new();
    let i = def.add_node(input("Value", PortKind::Number), [0.0, 0.0]);
    let ten = def.add_node(slider(10.0), [0.0, 100.0]);
    let add = def.add_node(catalog_node("Add"), [200.0, 0.0]);
    let o = def.add_node(output("Result", PortKind::Number), [400.0, 0.0]);
    def.add_connection(i, 0, add, 0);
    def.add_connection(ten, 0, add, 1);
    def.add_connection(add, 0, o, 0);
    let path = dir.join(&format!("{name}.pwnode"));
    save(&def, &path, name);
    path
}

#[test]
fn an_expanded_custom_node_computes_like_its_inline_graph() {
    let dir = Dir::new("inline");
    let path = add_ten(&dir, "add_ten");
    let mut g = Graph::new();
    let s = g.add_node(slider(3.0), [0.0, 0.0]);
    let inst = instance(&mut g, &path, [200.0, 0.0]);
    let sink = g.add_node(catalog_node("Multiply"), [400.0, 0.0]);
    let two = g.add_node(slider(2.0), [400.0, 100.0]);
    g.add_connection(s, 0, inst, 0);
    g.add_connection(inst, 0, sink, 0);
    g.add_connection(two, 0, sink, 1);
    let doc_connections = g.connections.clone();
    let doc_nodes: Vec<NodeId> = {
        let mut ids: Vec<NodeId> = g.nodes.keys().copied().collect();
        ids.sort_unstable();
        ids
    };

    let values = frame(&mut g, 1.0);
    assert_eq!(float(&values, (sink, 0)), (3.0 + 10.0) * 2.0);
    // The instance shows what flows out of it.
    assert_eq!(float(&values, (inst, 0)), 13.0);
    // The document is unchanged after the frame.
    assert!(!g.is_expanded());
    assert_eq!(g.connections.len(), doc_connections.len());
    let mut ids: Vec<NodeId> = g.nodes.keys().copied().collect();
    ids.sort_unstable();
    assert_eq!(ids, doc_nodes);
    // Inner nodes went back into the instance's runtime.
    assert_eq!(g.runtime_at(&[inst]).unwrap().nodes.len(), 4);
}

#[test]
fn inner_nodes_run_under_stable_ids_in_the_exact_float_range() {
    let dir = Dir::new("ids");
    let path = add_ten(&dir, "add_ten");
    let mut g = Graph::new();
    let a = instance(&mut g, &path, [0.0, 0.0]);
    let b = instance(&mut g, &path, [0.0, 200.0]);
    g.expand_custom_nodes();
    let first: Vec<NodeId> = {
        let mut ids: Vec<NodeId> = g
            .nodes
            .keys()
            .copied()
            .filter(|&id| id >= EXEC_ID_BASE)
            .collect();
        ids.sort_unstable();
        ids
    };
    g.collapse_custom_nodes();
    // Two instances of the same definition: two independent node sets.
    assert_eq!(first.len(), 4);
    assert!(first.iter().all(|&id| id < EXEC_ID_LIMIT));
    assert!(first.iter().all(|&id| (id as f32) as NodeId == id));
    g.expand_custom_nodes();
    let mut second: Vec<NodeId> = g
        .nodes
        .keys()
        .copied()
        .filter(|&id| id >= EXEC_ID_BASE)
        .collect();
    second.sort_unstable();
    g.collapse_custom_nodes();
    assert_eq!(first, second, "execution ids are stable between frames");
    assert!(g.is_expanded_instance(a) == false && g.is_expanded_instance(b) == false);
}

#[test]
fn nested_custom_nodes_pass_values_through_every_level() {
    let dir = Dir::new("nested");
    let inner = add_ten(&dir, "add_ten");
    // outer: in → add_ten → Multiply(×3) → out
    let mut def = Graph::new();
    let i = def.add_node(input("In", PortKind::Number), [0.0, 0.0]);
    let nested = instance(&mut def, &inner, [200.0, 0.0]);
    let three = def.add_node(slider(3.0), [200.0, 200.0]);
    let mul = def.add_node(catalog_node("Multiply"), [400.0, 0.0]);
    let o = def.add_node(output("Out", PortKind::Number), [600.0, 0.0]);
    def.add_connection(i, 0, nested, 0);
    def.add_connection(nested, 0, mul, 0);
    def.add_connection(three, 0, mul, 1);
    def.add_connection(mul, 0, o, 0);
    let outer = dir.join("outer.pwnode");
    save(&def, &outer, "outer");

    let mut g = Graph::new();
    let s = g.add_node(slider(2.0), [0.0, 0.0]);
    let inst = instance(&mut g, &outer, [200.0, 0.0]);
    let sink = g.add_node(catalog_node("Add"), [400.0, 0.0]);
    g.add_connection(s, 0, inst, 0);
    g.add_connection(inst, 0, sink, 0);
    let values = frame(&mut g, 1.0);
    assert_eq!(float(&values, (sink, 0)), (2.0 + 10.0) * 3.0);
    // Two levels were expanded: 3 regular nodes in add_ten (no boundary),
    // the slider and multiply in outer.
    g.expand_custom_nodes();
    let running = g.nodes.keys().filter(|&&id| id >= EXEC_ID_BASE).count();
    g.collapse_custom_nodes();
    assert_eq!(running, 2 + 2);
}

#[test]
fn every_value_type_crosses_the_boundary_without_copying() {
    let dir = Dir::new("types");
    // in(Image) → Custom Output(Image): a pass-through, plus in(Text) →
    // a consumer inside.
    let mut def = Graph::new();
    let img_in = def.add_node(input("Frame", PortKind::Image), [0.0, 0.0]);
    let text_in = def.add_node(input("Text", PortKind::Text), [0.0, 100.0]);
    let consumer = def.add_node(catalog_node("Add"), [200.0, 0.0]);
    let img_out = def.add_node(output("Frame", PortKind::Image), [400.0, 0.0]);
    def.add_connection(img_in, 0, img_out, 0);
    def.add_connection(img_in, 0, consumer, 0);
    def.add_connection(text_in, 0, consumer, 1);
    let path = dir.join("media.pwnode");
    save(&def, &path, "media");

    let mut g = Graph::new();
    let source = g.add_node(slider(0.0), [0.0, 0.0]);
    let text = g.add_node(slider(0.0), [0.0, 100.0]);
    let inst = instance(&mut g, &path, [200.0, 0.0]);
    let sink = g.add_node(catalog_node("Add"), [400.0, 0.0]);
    g.add_connection(source, 0, inst, 0);
    g.add_connection(text, 0, inst, 1);
    g.add_connection(inst, 0, sink, 0);

    g.expand_custom_nodes();
    // The consumer inside reads straight from the producers outside.
    let inner = *g
        .nodes
        .keys()
        .find(|&&id| id >= EXEC_ID_BASE)
        .expect("inner consumer runs in the graph");
    let image = Arc::new(ImageData::new(4, 4, vec![7u8; 4 * 4 * 4]));
    let mut values: HashMap<(NodeId, usize), PortValue> = HashMap::new();
    values.insert((source, 0), PortValue::Image(image.clone()));
    values.insert((text, 0), PortValue::Text("hello".to_string()));
    let inputs = g.collect_inputs(inner, &values);
    match &inputs[0] {
        PortValue::Image(seen) => assert!(Arc::ptr_eq(seen, &image), "the same buffer"),
        other => panic!("image dropped: {other:?}"),
    }
    assert!(matches!(&inputs[1], PortValue::Text(t) if t == "hello"));
    // The consumer outside reads the image the custom node passes through.
    let sink_inputs = g.collect_inputs(sink, &values);
    assert!(matches!(&sink_inputs[0], PortValue::Image(seen) if Arc::ptr_eq(seen, &image)));
    // So does the instance's own output on the canvas.
    g.apply_expanded_outputs(&mut values);
    assert!(
        matches!(values.get(&(inst, 0)), Some(PortValue::Image(seen)) if Arc::ptr_eq(seen, &image))
    );
    g.collapse_custom_nodes();
}

#[test]
fn inner_state_persists_between_frames() {
    let dir = Dir::new("state");
    let mut def = Graph::new();
    let timer = def.add_node(
        serde_json::from_value(serde_json::json!({"Timer": {"interval": 100.0}})).unwrap(),
        [0.0, 0.0],
    );
    let o = def.add_node(output("Tick", PortKind::Trigger), [200.0, 0.0]);
    def.add_connection(timer, 0, o, 0);
    let path = dir.join("tick.pwnode");
    save(&def, &path, "tick");
    let mut g = Graph::new();
    let inst = instance(&mut g, &path, [0.0, 0.0]);
    let elapsed = |g: &Graph| match &g.runtime_at(&[inst]).unwrap().nodes[&timer].node_type {
        NodeType::Timer { elapsed, .. } => *elapsed,
        _ => unreachable!(),
    };
    frame(&mut g, 1.0);
    let first = elapsed(&g);
    frame(&mut g, 1.1);
    let second = elapsed(&g);
    frame(&mut g, 1.2);
    let third = elapsed(&g);
    assert!(second > first && third > second, "{first} {second} {third}");
    // One evaluation per frame (0.1 s each), not one per pass.
    assert!((third - second - 0.1).abs() < 0.02, "{}", third - second);
}

#[test]
fn pass_through_feedback_through_an_instance_terminates() {
    let dir = Dir::new("loop");
    let mut def = Graph::new();
    let i = def.add_node(input("In", PortKind::Number), [0.0, 0.0]);
    let o = def.add_node(output("Out", PortKind::Number), [200.0, 0.0]);
    def.add_connection(i, 0, o, 0);
    let path = dir.join("wire.pwnode");
    save(&def, &path, "wire");
    let mut g = Graph::new();
    let inst = instance(&mut g, &path, [0.0, 0.0]);
    g.connections.push(crate::graph::Connection {
        from_node: inst,
        from_port: 0,
        to_node: inst,
        to_port: 0,
        label: String::new(),
    });
    let values = frame(&mut g, 1.0);
    assert!(matches!(values.get(&(inst, 0)), Some(PortValue::None)));
}

#[test]
fn errors_inside_a_custom_node_are_shown_on_its_instance() {
    let dir = Dir::new("errors");
    let path = add_ten(&dir, "add_ten");
    let mut g = Graph::new();
    // The error registry is process-wide: ids no other test uses.
    g.use_unique_ids_for_test(731_000);
    let inst = instance(&mut g, &path, [0.0, 0.0]);
    g.expand_custom_nodes();
    let inner = *g.nodes.keys().find(|&&id| id >= EXEC_ID_BASE).unwrap();
    crate::node_errors::report_for(inner, "broken");
    g.collapse_custom_nodes();
    let error = crate::node_errors::get(inst).expect("instance shows it");
    assert!(error.message.starts_with("Inside: "), "{}", error.message);
    assert!(error.message.ends_with("broken"));
    crate::node_errors::remove_for(inner);
    // A clean frame clears it.
    g.expand_custom_nodes();
    g.collapse_custom_nodes();
    assert!(crate::node_errors::get(inst).is_none());
}

#[test]
fn replaced_and_removed_runtimes_release_their_ids() {
    let dir = Dir::new("release");
    let path = add_ten(&dir, "add_ten");
    let mut g = Graph::new();
    let inst = instance(&mut g, &path, [0.0, 0.0]);
    g.expand_custom_nodes();
    let running: Vec<NodeId> = g
        .nodes
        .keys()
        .copied()
        .filter(|&id| id >= EXEC_ID_BASE)
        .collect();
    g.collapse_custom_nodes();
    assert!(g.take_released_runtime_nodes().is_empty());

    // Editing the definition reloads the runtime: its old ids are released.
    std::thread::sleep(std::time::Duration::from_millis(20));
    let mut def = CustomNodeFile::load(&path).unwrap();
    def.graph.add_node(catalog_node("Add"), [0.0, 300.0]);
    def.save(&path).unwrap();
    g.expand_custom_nodes();
    g.collapse_custom_nodes();
    let mut released = g.take_released_runtime_nodes();
    released.sort_unstable();
    let mut expected = running.clone();
    expected.sort_unstable();
    assert_eq!(released, expected);

    // Deleting the instance releases the new ones.
    g.remove_node(inst);
    g.expand_custom_nodes();
    g.collapse_custom_nodes();
    assert_eq!(g.take_released_runtime_nodes().len(), 3);
}

#[test]
fn releasing_a_document_runtime_names_every_id_it_used() {
    let dir = Dir::new("document");
    let path = add_ten(&dir, "add_ten");
    let mut g = Graph::new();
    let s = g.add_node(slider(1.0), [0.0, 0.0]);
    let inst = instance(&mut g, &path, [0.0, 0.0]);
    g.add_connection(s, 0, inst, 0);
    frame(&mut g, 1.0);
    let ids = g.release_runtime();
    assert!(ids.contains(&s) && ids.contains(&inst));
    // The slider and the Add inside (interface nodes do not run).
    assert_eq!(ids.iter().filter(|&&id| id >= EXEC_ID_BASE).count(), 2);
}

#[test]
fn connections_pruned_while_expanded_leave_the_document() {
    let dir = Dir::new("prune");
    let path = add_ten(&dir, "add_ten");
    let mut g = Graph::new();
    let s = g.add_node(slider(1.0), [0.0, 0.0]);
    let inst = instance(&mut g, &path, [0.0, 0.0]);
    let sink = g.add_node(catalog_node("Add"), [0.0, 0.0]);
    g.add_connection(s, 0, inst, 0);
    g.add_connection(s, 0, sink, 0);
    g.expand_custom_nodes();
    assert!(g.remove_connections_where(|c| c.from_node == s && c.to_node == sink));
    g.collapse_custom_nodes();
    assert!(
        !g.connections
            .iter()
            .any(|c| c.from_node == s && c.to_node == sink)
    );
    assert!(g.connections.iter().any(|c| c.to_node == inst));
}

#[test]
fn the_instance_node_is_not_evaluated_while_expanded() {
    let dir = Dir::new("skip");
    let path = add_ten(&dir, "add_ten");
    let mut g = Graph::new();
    let inst = instance(&mut g, &path, [0.0, 0.0]);
    g.expand_custom_nodes();
    assert!(g.is_expanded_instance(inst));
    let values = g.evaluate(1.0);
    assert!(!values.contains_key(&(inst, 0)), "no nested evaluation");
    g.collapse_custom_nodes();
    assert_eq!(g.nodes[&inst].node_type.title(), "Custom Node");
}
