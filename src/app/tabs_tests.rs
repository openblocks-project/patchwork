//! P3: tabs as independent documents, driven through the editor itself
//! (`PatchworkApp::new_for_test`).

use std::net::UdpSocket;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::PatchworkApp;
use crate::document::{CustomNodeFile, custom_node_interface};
use crate::graph::{Graph, NodeId, NodeType, PortKind};
use eframe::egui;

struct Dir(PathBuf);

impl Dir {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "patchwork_tabs_{tag}_{}_{}",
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

fn osc_in(port: u16) -> NodeType {
    serde_json::from_value(serde_json::json!({
        "OscIn": { "port": port, "address_filter": "", "listening": true }
    }))
    .unwrap()
}

fn free_udp_port() -> u16 {
    UdpSocket::bind("0.0.0.0:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn send_osc(port: u16, value: f32) {
    let packet = rosc::OscPacket::Message(rosc::OscMessage {
        addr: "/test".to_string(),
        args: vec![rosc::OscType::Float(value)],
    });
    let bytes = rosc::encoder::encode(&packet).unwrap();
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.send_to(&bytes, ("127.0.0.1", port)).unwrap();
}

/// Whether nothing holds `port` (binding it exclusively succeeds).
fn port_is_free(port: u16) -> bool {
    // The released listener exits at its next read timeout (10 ms).
    for _ in 0..50 {
        if UdpSocket::bind(("0.0.0.0", port)).is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

/// One runtime frame of the active document, as `update` runs it.
fn frame(app: &mut PatchworkApp) {
    thread_local! {
        static CTX: egui::Context = egui::Context::default();
    }
    let ctx = CTX.with(|c| c.clone());
    let _ = ctx.run(Default::default(), |ctx| {
        let rights = app.document_rights();
        let _entered = rights.enter();
        let _ = app.run_graph_frame(ctx);
    });
}

fn osc_log(app: &PatchworkApp, id: NodeId) -> Vec<f32> {
    match &app.graph.nodes[&id].node_type {
        NodeType::OscIn { last_args_text, .. } => last_args_text
            .iter()
            .filter_map(|t| t.parse::<f32>().ok())
            .collect(),
        _ => unreachable!(),
    }
}

#[test]
fn tabs_keep_their_own_graph_history_view_and_selection() {
    let mut app = PatchworkApp::new_for_test();
    let first = app.documents.active().id;
    let a = app.graph.add_node(slider(1.0), [0.0, 0.0]);
    app.push_undo();
    app.graph.add_node(slider(2.0), [0.0, 100.0]);
    app.selected_nodes.insert(a);
    app.canvas_zoom = 2.0;
    app.target_zoom = 2.0;
    app.canvas_offset = egui::vec2(10.0, 20.0);

    assert!(app.create_new_tab());
    let second = app.documents.active().id;
    assert_ne!(first, second);
    assert!(app.graph.nodes.is_empty(), "a new tab is empty");
    assert!(!app.undo_history.can_undo(), "with its own history");
    assert!(app.selected_nodes.is_empty());
    assert_eq!(app.canvas_zoom, 1.0);
    let b = app.graph.add_node(slider(5.0), [0.0, 0.0]);
    app.push_undo();
    app.canvas_zoom = 0.5;
    app.canvas_offset = egui::vec2(-5.0, 0.0);

    assert!(app.switch_document(first));
    assert_eq!(app.graph.nodes.len(), 2);
    assert!(app.selected_nodes.contains(&a));
    assert_eq!(app.canvas_zoom, 2.0);
    assert_eq!(app.canvas_offset, egui::vec2(10.0, 20.0));
    // Undo in this tab restores this tab's earlier state only.
    app.perform_undo();
    assert_eq!(app.graph.nodes.len(), 1);

    assert!(app.switch_document(second));
    assert_eq!(app.graph.nodes.len(), 1);
    assert!(app.graph.nodes.contains_key(&b));
    assert_eq!(app.canvas_zoom, 0.5);
    assert_eq!(app.canvas_offset, egui::vec2(-5.0, 0.0));
    assert!(app.undo_history.can_undo());
}

#[test]
fn tab_titles_show_untitled_the_file_name_and_unsaved_changes() {
    let dir = Dir::new("titles");
    let mut app = PatchworkApp::new_for_test();
    assert!(app.create_new_tab());
    let id = app.documents.active().id;
    let label = |app: &mut PatchworkApp| {
        app.tab_labels()
            .into_iter()
            .find(|(doc, _)| *doc == id)
            .unwrap()
            .1
    };
    assert_eq!(label(&mut app), "Untitled");
    app.graph.add_node(slider(1.0), [0.0, 0.0]);
    app.push_undo();
    assert_eq!(label(&mut app), "Untitled *");
    let project = dir.join("Show");
    std::fs::create_dir_all(&project).unwrap();
    app.project_path = Some(project.to_string_lossy().into_owned());
    app.is_dirty = false;
    assert_eq!(label(&mut app), "Show");
    app.is_dirty = true;
    assert_eq!(label(&mut app), "Show *");
}

#[test]
fn switching_tabs_moves_nodes_instead_of_rebuilding_them() {
    let mut app = PatchworkApp::new_for_test();
    let first = app.documents.active().id;
    let entry = crate::nodes::catalog()
        .into_iter()
        .find(|e| e.label == "Add")
        .unwrap();
    let id = app.graph.add_node((entry.factory)(), [0.0, 0.0]);
    let address = |app: &PatchworkApp| match &app.graph.nodes[&id].node_type {
        NodeType::Dynamic { inner } => &*inner.node as *const _ as *const u8 as usize,
        _ => unreachable!(),
    };
    let before = address(&app);
    assert!(app.create_new_tab());
    assert!(app.switch_document(first));
    assert_eq!(address(&app), before, "the same node object");
}

#[test]
fn tabs_with_identical_node_ids_never_share_a_device() {
    let mut app = PatchworkApp::new_for_test();
    let first = app.documents.active().id;
    let (port_a, port_b) = (free_udp_port(), free_udp_port());
    let a = app.graph.add_node(osc_in(port_a), [0.0, 0.0]);
    frame(&mut app);
    assert!(app.osc.is_listening(a));
    send_osc(port_a, 1.0);
    std::thread::sleep(Duration::from_millis(100));
    frame(&mut app);
    assert_eq!(osc_log(&app, a), vec![1.0], "tab A receives its own port");

    assert!(app.create_new_tab());
    let second = app.documents.active().id;
    let b = app.graph.add_node(osc_in(port_b), [0.0, 0.0]);
    assert_eq!(a, b, "both documents number their first node the same");
    // Leaving tab A closed everything its session opened.
    assert_eq!(app.osc.open_count(), 0);
    assert!(port_is_free(port_a), "tab A's port is released");
    frame(&mut app);
    assert!(app.osc.is_listening(b));
    assert_eq!(app.osc.open_count(), 1);
    // A message for tab A's port never reaches tab B's node.
    send_osc(port_a, 2.0);
    std::thread::sleep(Duration::from_millis(100));
    frame(&mut app);
    assert!(osc_log(&app, b).is_empty(), "no cross-document events");
    send_osc(port_b, 3.0);
    std::thread::sleep(Duration::from_millis(100));
    frame(&mut app);
    assert_eq!(osc_log(&app, b), vec![3.0]);

    // Back to tab A: B's port is released, A listens on its own again.
    assert!(app.switch_document(first));
    assert_eq!(app.osc.open_count(), 0);
    assert!(port_is_free(port_b));
    frame(&mut app);
    assert!(app.osc.is_listening(a));
    send_osc(port_b, 4.0);
    send_osc(port_a, 5.0);
    std::thread::sleep(Duration::from_millis(100));
    frame(&mut app);
    assert_eq!(osc_log(&app, a), vec![5.0]);

    // Closing the active tab releases its devices too.
    assert!(app.close_tab(first));
    assert_eq!(app.documents.active().id, second);
    assert!(port_is_free(port_a));
}

#[test]
fn only_the_active_document_runs() {
    let mut app = PatchworkApp::new_for_test();
    let first = app.documents.active().id;
    let timer: NodeType =
        serde_json::from_value(serde_json::json!({"Timer": {"interval": 100.0}})).unwrap();
    let t = app.graph.add_node(timer, [0.0, 0.0]);
    assert!(app.create_new_tab());
    for _ in 0..3 {
        frame(&mut app);
        std::thread::sleep(Duration::from_millis(10));
    }
    let background = app
        .documents
        .documents
        .iter()
        .find(|d| d.id == first)
        .unwrap();
    match &background.graph.nodes[&t].node_type {
        NodeType::Timer {
            elapsed,
            time_initialized,
            ..
        } => {
            assert_eq!(*elapsed, 0.0);
            assert!(!time_initialized, "a background tab never evaluates");
        }
        _ => unreachable!(),
    }
}

fn save_definition(graph: &Graph, path: &Path, name: &str) {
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

fn instance_of(path: &Path) -> NodeType {
    let custom = CustomNodeFile::load(path).unwrap();
    NodeType::CustomNodeInstance {
        file: path.to_string_lossy().into_owned(),
        inputs: custom.inputs,
        outputs: custom.outputs,
        package: None,
        overrides: Default::default(),
    }
}

#[test]
fn used_count_includes_instances_nested_in_other_custom_nodes() {
    let dir = Dir::new("usage");
    let mut leaf = Graph::new();
    leaf.add_node(
        NodeType::CustomOutput {
            name: "Out".into(),
            kind: PortKind::Number,
        },
        [0.0, 0.0],
    );
    let leaf_path = dir.join("leaf.pwnode");
    save_definition(&leaf, &leaf_path, "leaf");
    let mut pair = Graph::new();
    pair.add_node(instance_of(&leaf_path), [0.0, 0.0]);
    pair.add_node(instance_of(&leaf_path), [0.0, 100.0]);
    let pair_path = dir.join("pair.pwnode");
    save_definition(&pair, &pair_path, "pair");

    let mut app = PatchworkApp::new_for_test();
    let project = app.documents.active().id;
    app.graph.add_node(instance_of(&leaf_path), [0.0, 0.0]);
    app.graph.add_node(instance_of(&pair_path), [0.0, 100.0]);
    let leaf_tab = app.documents.open_custom_node(leaf_path.clone()).unwrap();
    // The project is still the live graph while it is active.
    app.documents.activate(project);
    let usage = app.documents.custom_node_usage(&app.graph);
    assert_eq!(usage[&leaf_tab], 3, "one direct, two inside the pair");
}

#[test]
fn a_definition_changed_on_disk_is_noticed_before_saving() {
    let dir = Dir::new("conflict");
    let mut node = Graph::new();
    node.add_node(slider(1.0), [0.0, 0.0]);
    let path = dir.join("node.pwnode");
    save_definition(&node, &path, "node");
    let mut app = PatchworkApp::new_for_test();
    let id = app.documents.open_custom_node(path.clone()).unwrap();
    let doc = app.documents.documents.iter().find(|d| d.id == id).unwrap();
    assert!(!doc.changed_on_disk());
    std::thread::sleep(Duration::from_millis(20));
    node.add_node(slider(2.0), [0.0, 100.0]);
    save_definition(&node, &path, "node");
    let doc = app.documents.documents.iter().find(|d| d.id == id).unwrap();
    assert!(doc.changed_on_disk());
}

#[test]
fn project_nodes_are_the_project_folders_custom_nodes() {
    let dir = Dir::new("project_nodes");
    let mut node = Graph::new();
    node.add_node(slider(1.0), [0.0, 0.0]);
    save_definition(&node, &dir.join("a.pwnode"), "a");
    std::fs::create_dir_all(dir.join("nodes")).unwrap();
    save_definition(&node, &dir.join("nodes").join("b.pwnode"), "b");
    std::fs::create_dir_all(dir.join("packages").join("lib")).unwrap();
    save_definition(&node, &dir.join("packages").join("c.pwnode"), "c");
    let mut found: Vec<String> = super::group::scan_project_folder(&dir.0)
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    found.sort();
    assert_eq!(found, vec!["a.pwnode", "b.pwnode"]);
}

/// A frame that returns the values the canvas would show.
fn frame_values(
    app: &mut PatchworkApp,
) -> std::collections::HashMap<(NodeId, usize), crate::graph::PortValue> {
    thread_local! {
        static CTX2: egui::Context = egui::Context::default();
    }
    let ctx = CTX2.with(|c| c.clone());
    let mut out = Default::default();
    let _ = ctx.run(Default::default(), |ctx| {
        let rights = app.document_rights();
        let _entered = rights.enter();
        out = app.run_graph_frame(ctx);
    });
    out
}

// P2: a device/network input node inside a custom node is polled by the
// editor like any other node (here OSC over real UDP) and its value flows
// out of the instance.
#[test]
fn an_input_device_node_inside_a_custom_node_receives_and_outputs() {
    let dir = Dir::new("osc_inside");
    let port = free_udp_port();
    let mut def = Graph::new();
    let osc: NodeType = serde_json::from_value(serde_json::json!({
        "OscIn": { "port": port, "address_filter": "", "listening": true, "arg_count": 1 }
    }))
    .unwrap();
    let osc_id = def.add_node(osc, [0.0, 0.0]);
    let out = def.add_node(
        NodeType::CustomOutput {
            name: "Value".into(),
            kind: PortKind::Number,
        },
        [200.0, 0.0],
    );
    def.add_connection(osc_id, 0, out, 0);
    let path = dir.join("osc.pwnode");
    save_definition(&def, &path, "osc");
    // This test's own permission records: the custom node is allowed there
    // (as when its author saved it), never in the tester's own profile.
    let home = crate::home::TestHome::new("osc_inside");
    let store = crate::library::trust::TrustStore::default_location().unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    let digest = crate::library::trust::content::custom_node_digest(&text).unwrap();
    store
        .content_ledger()
        .decide_file(
            crate::library::trust::content::ContentKind::CustomNode,
            &path,
            &digest,
            true,
        )
        .unwrap();

    let mut app = PatchworkApp::new_for_test();
    let inst = app.graph.add_node(instance_of(&path), [0.0, 0.0]);
    frame_values(&mut app);
    assert_eq!(
        app.osc.open_count(),
        1,
        "the inner node opened its port ({:?}; loaded: {})",
        crate::node_errors::get(inst).map(|e| e.message),
        app.graph.custom_details(inst).is_some()
    );
    send_osc(port, 7.0);
    std::thread::sleep(Duration::from_millis(150));
    let values = frame_values(&mut app);
    assert!(
        matches!(values.get(&(inst, 0)), Some(crate::graph::PortValue::Float(v)) if *v == 7.0),
        "{:?}",
        values.get(&(inst, 0))
    );
    // Deleting the instance releases the inner node's port.
    app.graph.remove_node(inst);
    frame_values(&mut app);
    assert_eq!(app.osc.open_count(), 0);
    assert!(port_is_free(port));
}

// P2: audio nodes inside a custom node are part of the graph the audio
// engine is built from, wired to the audio nodes outside.
#[test]
fn audio_nodes_inside_a_custom_node_are_wired_for_the_audio_engine() {
    let dir = Dir::new("audio_inside");
    let catalog = |label: &str| {
        (crate::nodes::catalog()
            .into_iter()
            .find(|e| e.label == label)
            .unwrap()
            .factory)()
    };
    let mut def = Graph::new();
    let input = def.add_node(
        NodeType::CustomInput {
            name: "In".into(),
            kind: PortKind::Audio,
        },
        [0.0, 0.0],
    );
    let gain = def.add_node(catalog("Gain"), [200.0, 0.0]);
    let output = def.add_node(
        NodeType::CustomOutput {
            name: "Out".into(),
            kind: PortKind::Audio,
        },
        [400.0, 0.0],
    );
    def.add_connection(input, 0, gain, 0);
    def.add_connection(gain, 0, output, 0);
    let path = dir.join("gain.pwnode");
    save_definition(&def, &path, "gain");

    let mut graph = Graph::new();
    let synth = graph.add_node(catalog("Synth"), [0.0, 0.0]);
    let inst = graph.add_node(instance_of(&path), [200.0, 0.0]);
    let speaker = graph.add_node(catalog("Speaker"), [400.0, 0.0]);
    graph.add_connection(synth, 0, inst, 0);
    graph.add_connection(inst, 0, speaker, 0);
    graph.expand_custom_nodes();
    let inner_gain = *graph
        .nodes
        .iter()
        .find(|(_, n)| matches!(n.node_type, NodeType::AudioGain { .. }))
        .map(|(id, _)| id)
        .expect("the inner Gain is in the graph the engine sees");
    assert!(
        graph
            .connections
            .iter()
            .any(|c| c.from_node == synth && c.to_node == inner_gain)
    );
    assert!(
        graph
            .connections
            .iter()
            .any(|c| c.from_node == inner_gain && c.to_node == speaker)
    );
    // An audio processor is created for it like for any Gain.
    let mut audio = crate::audio::AudioManager::new();
    assert!(
        audio
            .create_processor_for_node(&graph.nodes[&inner_gain].node_type, inner_gain)
            .is_some()
    );
    graph.collapse_custom_nodes();
}
