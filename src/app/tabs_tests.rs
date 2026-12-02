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

/// Run frames until `done` holds or `within` passes. UDP receipt goes
/// through a reader thread, which a fully loaded machine may delay.
fn frames_within(
    app: &mut PatchworkApp,
    within: Duration,
    mut done: impl FnMut(&PatchworkApp) -> bool,
) -> bool {
    let deadline = std::time::Instant::now() + within;
    loop {
        frame(app);
        if done(app) {
            return true;
        }
        if std::time::Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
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
    // The port is bound before the reader starts; wait for the reader.
    assert!(
        frames_within(&mut app, Duration::from_secs(10), |app| !osc_log(app, a)
            .is_empty()),
        "tab A receives its own port"
    );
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
    assert!(frames_within(&mut app, Duration::from_secs(10), |app| {
        !osc_log(app, b).is_empty()
    }));
    assert_eq!(osc_log(&app, b), vec![3.0]);

    // Back to tab A: B's port is released, A listens on its own again.
    assert!(app.switch_document(first));
    assert_eq!(app.osc.open_count(), 0);
    assert!(port_is_free(port_b));
    frame(&mut app);
    assert!(app.osc.is_listening(a));
    send_osc(port_b, 4.0);
    send_osc(port_a, 5.0);
    frames_within(&mut app, Duration::from_secs(10), |app| {
        osc_log(app, a) == vec![5.0]
    });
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

/// Allow a custom-node file in the current (test) home's permission records,
/// as when its author saved it.
fn allow_custom_node(path: &Path) {
    let store = crate::library::trust::TrustStore::default_location().unwrap();
    let text = std::fs::read_to_string(path).unwrap();
    let digest = crate::library::trust::content::custom_node_digest(&text).unwrap();
    store
        .content_ledger()
        .decide_file(
            crate::library::trust::content::ContentKind::CustomNode,
            path,
            &digest,
            true,
        )
        .unwrap();
}

/// One editor frame as the editor runs it: the graph, then (after drawing)
/// the audio sync with this frame's values.
fn audio_frame(app: &mut PatchworkApp) {
    thread_local! {
        static CTX3: egui::Context = egui::Context::default();
    }
    let ctx = CTX3.with(|c| c.clone());
    let _ = ctx.run(Default::default(), |ctx| {
        let rights = app.document_rights();
        let _entered = rights.enter();
        let values = app.run_graph_frame(ctx);
        app.sync_audio_engine(Some((ctx, &values)));
    });
}

/// Give every audio node of the expanded graph a processor (the engine is
/// not started in tests) and return the inner (execution) ids of the
/// Synths and Speakers, in instance-path order.
fn register_audio(app: &mut PatchworkApp) -> Vec<(NodeId, &'static str)> {
    app.graph.expand_custom_nodes();
    let mut ids: Vec<NodeId> = app.graph.nodes.keys().copied().collect();
    ids.sort();
    let mut inner = Vec::new();
    for id in ids {
        let node_type = app.graph.nodes[&id].node_type.clone();
        if !app.audio.has_processor(id) {
            if let Some((processor, count)) = app.audio.create_processor_for_node(&node_type, id) {
                app.audio.add_processor(id, processor, count);
            }
        }
        if app.graph.is_inner_node(id) {
            match node_type {
                NodeType::Synth { .. } => inner.push((id, "synth")),
                NodeType::Speaker { .. } => inner.push((id, "speaker")),
                _ => {}
            }
        }
    }
    app.graph.collapse_custom_nodes();
    inner
}

fn param(app: &PatchworkApp, id: NodeId, index: usize) -> f32 {
    app.audio.node_params[&id][index].load()
}

// P2: a Synth and a Speaker inside a custom node apply their wired controls
// and write their engine parameters exactly as they do inline: the values
// reach the audio engine, each instance keeps its own exposed values, nested
// custom nodes work, and the values survive save and reopen.
#[test]
fn audio_controls_inside_custom_nodes_reach_the_audio_engine() {
    let dir = Dir::new("audio_controls");
    let _home = crate::home::TestHome::new("audio_controls");
    let catalog = |label: &str| {
        (crate::nodes::catalog()
            .into_iter()
            .find(|e| e.label == label)
            .unwrap()
            .factory)()
    };
    // Definition: Pitch slider -> Synth frequency, Level slider -> Speaker
    // volume, Synth -> Speaker. Pitch is an exposed parameter.
    let mut def = Graph::new();
    let pitch = def.add_node(slider(440.0), [0.0, 0.0]);
    let level = def.add_node(slider(0.25), [0.0, 100.0]);
    let synth = def.add_node(catalog("Synth"), [200.0, 0.0]);
    let speaker = def.add_node(catalog("Speaker"), [400.0, 0.0]);
    def.add_connection(pitch, 0, synth, 0);
    def.add_connection(synth, 0, speaker, 0);
    def.add_connection(level, 0, speaker, 2);
    let path = dir.join("tone.pwnode");
    let (inputs, outputs) = custom_node_interface(&def);
    CustomNodeFile {
        version: 1,
        name: "tone".into(),
        graph: def,
        inputs,
        outputs,
        parameters: vec![crate::document::CustomNodeParameter {
            node: pitch,
            label: "Pitch".into(),
        }],
    }
    .save(&path)
    .unwrap();
    allow_custom_node(&path);

    let mut app = PatchworkApp::new_for_test();
    let a = app.graph.add_node(instance_of(&path), [0.0, 0.0]);
    let b = app.graph.add_node(instance_of(&path), [0.0, 300.0]);
    // Instance B's own Pitch value.
    if let NodeType::CustomNodeInstance { overrides, .. } =
        &mut app.graph.nodes.get_mut(&b).unwrap().node_type
    {
        overrides.insert(pitch, serde_json::to_value(slider(220.0)).unwrap());
    }
    // A Synth outside any custom node, wired from a slider.
    let outside_pitch = app.graph.add_node(slider(550.0), [600.0, 0.0]);
    let outside = app.graph.add_node(catalog("Synth"), [800.0, 0.0]);
    app.graph.add_connection(outside_pitch, 0, outside, 0);
    audio_frame(&mut app);
    let inner = register_audio(&mut app);
    assert_eq!(inner.len(), 4, "{inner:?}");
    audio_frame(&mut app);
    let exec = |app: &PatchworkApp, instance, node| {
        app.graph.inner_exec_id(instance, node).expect("expanded")
    };
    let (a_synth, a_speaker) = (exec(&app, a, synth), exec(&app, a, speaker));
    let (b_synth, b_speaker) = (exec(&app, b, synth), exec(&app, b, speaker));
    // Wired controls reach the engine: frequency, amplitude, gate, volume.
    assert_eq!(param(&app, a_synth, 0), 440.0);
    assert_eq!(param(&app, a_synth, 1), 0.5);
    assert_eq!(param(&app, a_synth, 2), 1.0);
    assert_eq!(param(&app, a_speaker, 0), 0.25);
    assert_eq!(param(&app, a_speaker, 1), 1.0);
    // Each instance keeps its own exposed value.
    assert_eq!(param(&app, b_synth, 0), 220.0);
    assert_eq!(param(&app, b_speaker, 0), 0.25);
    // Audio outside custom nodes is unchanged: a drawn node writes its own
    // parameters when its body is drawn; the hidden pass never runs it.
    assert!(app.audio.has_processor(outside));
    assert_eq!(param(&app, outside, 0), 0.0);

    // A change made on the canvas (the exposed Pitch widget edits this
    // instance's copy) reaches the engine on the next frame.
    if let Some(NodeType::Slider { value, .. }) =
        app.graph.inner_node_mut(a, pitch).map(|n| &mut n.node_type)
    {
        *value = 330.0;
    }
    audio_frame(&mut app);
    assert_eq!(param(&app, a_synth, 0), 330.0);
    assert_eq!(param(&app, b_synth, 0), 220.0);

    // Save and reopen: the override travels with the instance.
    let saved = serde_json::to_string(&app.graph).unwrap();
    let project = dir.join("project.json");
    std::fs::write(&project, &saved).unwrap();
    let mut reopened = PatchworkApp::new_for_test();
    reopened.graph = crate::app::io::load_project_graph(&project).unwrap();
    // Its author reopens it: it runs as authored.
    reopened.graph.content = crate::library::trust::content::ContentState::Authored;
    audio_frame(&mut reopened);
    register_audio(&mut reopened);
    audio_frame(&mut reopened);
    let b_synth = exec(&reopened, b, synth);
    reopened.graph.expand_custom_nodes();
    reopened.graph.collapse_custom_nodes();
    assert_eq!(param(&reopened, b_synth, 0), 220.0);

    // Nested: the tone custom node inside another custom node.
    let mut outer = Graph::new();
    outer.add_node(instance_of(&path), [0.0, 0.0]);
    let outer_path = dir.join("outer.pwnode");
    save_definition(&outer, &outer_path, "outer");
    allow_custom_node(&outer_path);
    let mut nested = PatchworkApp::new_for_test();
    nested.graph.add_node(instance_of(&outer_path), [0.0, 0.0]);
    audio_frame(&mut nested);
    let inner = register_audio(&mut nested);
    audio_frame(&mut nested);
    let synth_exec = inner.iter().find(|(_, k)| *k == "synth").unwrap().0;
    let speaker_exec = inner.iter().find(|(_, k)| *k == "speaker").unwrap().0;
    assert_eq!(param(&nested, synth_exec, 0), 440.0);
    assert_eq!(param(&nested, speaker_exec, 0), 0.25);
}

// A custom node's exposed parameter is captioned by its label, never by
// its internal execution id; other nodes keep "Slider #N".
#[test]
fn exposed_parameter_captions_use_the_parameter_label() {
    let ctx = egui::Context::default();
    assert_eq!(
        crate::nodes::default_caption(&ctx, "Slider", 7),
        "Slider #7"
    );
    crate::nodes::set_default_caption(&ctx, 8_388_616, "Pitch");
    assert_eq!(
        crate::nodes::default_caption(&ctx, "Slider", 8_388_616),
        "Pitch"
    );
    assert_eq!(
        crate::nodes::default_caption(&ctx, "Button", 7),
        "Button #7"
    );
}

fn serial_node(port: &str) -> NodeType {
    NodeType::Serial {
        port_name: port.into(),
        baud_rate: 115_200,
        log: Vec::new(),
        last_line: String::new(),
        send_buf: String::new(),
    }
}

fn midi_in_node() -> NodeType {
    // No port name: the simulated input stands in for an open port.
    NodeType::MidiIn {
        port_name: String::new(),
        channel: 0,
        note: 0,
        velocity: 0,
        log: Vec::new(),
    }
}

fn dmx_in_node(port: &str) -> NodeType {
    serde_json::from_value(serde_json::json!({
        "DmxIn": { "port_name": port, "channel_count": 3, "start_at": 1, "listening": true }
    }))
    .unwrap()
}

/// An Enttec USB Pro "received DMX" packet (label 5): start code, channels.
fn usb_pro_receive(channels: &[u8]) -> Vec<u8> {
    let mut data = vec![0u8];
    data.extend_from_slice(channels);
    let len = data.len() as u16;
    let mut packet = vec![0x7E, 5, (len & 0xFF) as u8, (len >> 8) as u8];
    packet.extend_from_slice(&data);
    packet.push(0xE7);
    packet
}

fn serial_log(app: &PatchworkApp, id: NodeId) -> Vec<String> {
    match &app.graph.nodes[&id].node_type {
        NodeType::Serial { log, .. } => log.clone(),
        _ => unreachable!(),
    }
}

fn midi_log(app: &PatchworkApp, id: NodeId) -> Vec<String> {
    match &app.graph.nodes[&id].node_type {
        NodeType::MidiIn { log, .. } => log.clone(),
        _ => unreachable!(),
    }
}

fn dmx_values(app: &PatchworkApp, id: NodeId) -> Vec<u8> {
    match &app.graph.nodes[&id].node_type {
        NodeType::DmxIn { last_values, .. } => last_values.clone(),
        _ => unreachable!(),
    }
}

/// Run frames until `done` holds (device threads deliver asynchronously).
fn frames_until(app: &mut PatchworkApp, mut done: impl FnMut(&PatchworkApp) -> bool) -> bool {
    for _ in 0..100 {
        frame(app);
        if done(app) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

// P3: device ownership across tabs, against simulated devices driven
// through the managers' real open, reader-thread and close paths: Serial
// and DMX (Enttec USB Pro framing) over a simulated serial port, MIDI input
// over a simulated input queue, and the audio engine's per-node state. The
// two documents number their nodes identically. Switching away from a tab
// and closing it both close everything its session opened, and nothing
// queued for one document's node reaches the other's node with the same id.
#[test]
fn device_sessions_end_with_their_tab_for_serial_dmx_midi_and_audio() {
    use crate::serial::sim;
    let serial_a = sim::register("SIM-SERIAL-A");
    let serial_b = sim::register("SIM-SERIAL-B");
    let dmx_a = sim::register("SIM-DMX-A");

    let mut app = PatchworkApp::new_for_test();
    let first = app.documents.active().id;
    let serial = app.graph.add_node(serial_node("SIM-SERIAL-A"), [0.0, 0.0]);
    let midi = app.graph.add_node(midi_in_node(), [0.0, 100.0]);
    let dmx = app.graph.add_node(dmx_in_node("SIM-DMX-A"), [0.0, 200.0]);
    let synth_type = (crate::nodes::catalog()
        .into_iter()
        .find(|e| e.label == "Synth")
        .unwrap()
        .factory)();
    let synth = app.graph.add_node(synth_type.clone(), [0.0, 300.0]);

    // Tab A's devices open and deliver.
    frame(&mut app);
    assert!(app.serial.is_connected(serial));
    assert_eq!(serial_a.opens(), 1);
    serial_a.feed(b"hello from A\n");
    assert!(frames_until(&mut app, |app| serial_log(app, serial) == ["hello from A"]));
    let midi_a = app.midi.simulate_input(midi);
    midi_a.send(vec![0x90, 60, 100]).unwrap();
    frame(&mut app);
    assert_eq!(midi_log(&app, midi).len(), 1);
    {
        // The DMX In node's body asks for its adapter (as when drawn).
        let rights = app.document_rights();
        let _entered = rights.enter();
        app.dmx.process(vec![crate::dmx::DmxAction::StartListening {
            node_id: dmx,
            port_name: "SIM-DMX-A".into(),
            adapter: crate::dmx::DmxAdapter::UsbPro,
        }]);
    }
    assert!(app.dmx.is_listening(dmx));
    dmx_a.feed(&usb_pro_receive(&[10, 20, 30]));
    assert!(frames_until(&mut app, |app| dmx_values(app, dmx) == [10, 20, 30]));
    // The audio engine holds per-node state for tab A's node.
    let (processor, count) = app
        .audio
        .create_processor_for_node(&synth_type, synth)
        .unwrap();
    let params = app.audio.add_processor(synth, processor, count);
    params[0].store(330.0);
    assert!(app.audio.has_processor(synth));

    // Switch to a new tab whose nodes have the same ids.
    assert!(app.create_new_tab());
    let second = app.documents.active().id;
    // Everything tab A's session opened is closed: no connection is left
    // and every handle on the simulated ports (reader threads included) is
    // really closed.
    assert_eq!(app.serial.open_count(), 0);
    assert_eq!(app.dmx.open_count(), 0);
    assert_eq!(app.midi.open_count(), 0);
    assert!(
        serial_a.wait_closed(Duration::from_secs(2)),
        "serial port A closed"
    );
    assert!(
        dmx_a.wait_closed(Duration::from_secs(2)),
        "DMX adapter closed"
    );
    assert!(!app.audio.has_processor(synth), "no audio state survives");
    assert!(app.audio.node_params.is_empty());
    let send_after_close = midi_a.send(vec![0x90, 61, 100]);
    assert!(send_after_close.is_err(), "tab A's MIDI input was dropped");

    let serial_2 = app.graph.add_node(serial_node("SIM-SERIAL-B"), [0.0, 0.0]);
    let midi_2 = app.graph.add_node(midi_in_node(), [0.0, 100.0]);
    let dmx_2 = app.graph.add_node(dmx_in_node("SIM-DMX-A"), [0.0, 200.0]);
    assert_eq!((serial, midi, dmx), (serial_2, midi_2, dmx_2));
    // Data arriving on tab A's devices now never reaches tab B's nodes.
    serial_a.feed(b"late from A\n");
    dmx_a.feed(&usb_pro_receive(&[99, 99, 99]));
    frame(&mut app);
    assert!(app.serial.is_connected(serial_2));
    assert_eq!(serial_b.opens(), 1);
    assert_eq!(serial_a.opens(), 1, "tab B never opened tab A's port");
    serial_b.feed(b"hello from B\n");
    assert!(frames_until(&mut app, |app| !serial_log(app, serial_2).is_empty()));
    assert_eq!(serial_log(&app, serial_2), ["hello from B"]);
    assert!(midi_log(&app, midi_2).is_empty());
    assert!(dmx_values(&app, dmx_2).iter().all(|&v| v == 0));
    assert!(
        !app.dmx.is_listening(dmx_2),
        "B's DMX In opens only when it asks"
    );

    // Back to tab A: B's port is closed; A's reopens through its own node.
    assert!(app.switch_document(first));
    assert!(
        serial_b.wait_closed(Duration::from_secs(2)),
        "serial port B closed"
    );
    frame(&mut app);
    assert_eq!(serial_a.opens(), 2);
    assert!(frames_until(&mut app, |app| serial_log(app, serial).len() >= 2));
    // A's own data, never B's.
    assert!(
        serial_log(&app, serial)
            .iter()
            .all(|l| !l.contains("from B"))
    );

    // Closing the active tab releases its devices too.
    assert!(app.close_tab(first));
    assert_eq!(app.documents.active().id, second);
    assert!(serial_a.wait_closed(Duration::from_secs(2)));
    assert_eq!(app.serial.open_count(), 0);
}

// P3 on this machine's real devices (not run by default: they need an OS
// MIDI output and an audio output device). Run with
// `cargo test --bin patchwork real_device -- --ignored --test-threads=1`.
// A MIDI output port opened by tab A's node is closed when the tab is left
// (the OS port can be opened again by tab B's node with the same id), and
// the audio output stream stops. No note is sent; the stream plays silence.
#[test]
#[ignore = "needs a real OS MIDI output and audio output device"]
fn real_device_midi_output_and_audio_output_end_with_their_tab() {
    let mut app = PatchworkApp::new_for_test();
    app.midi.refresh_ports();
    let port = app
        .midi
        .cached_output_ports
        .first()
        .cloned()
        .expect("an OS MIDI output port (Windows: Microsoft GS Wavetable Synth)");
    eprintln!("MIDI output: {port}");
    let midi_out = |name: &str| NodeType::MidiOut {
        port_name: name.into(),
        mode: crate::graph::MidiMode::Note,
        channel: 0,
        manual_d1: 0,
        manual_d2: 0,
    };
    let a = app.graph.add_node(midi_out(&port), [0.0, 0.0]);
    {
        let rights = app.document_rights();
        let _entered = rights.enter();
        app.midi
            .process(vec![crate::midi::MidiAction::ConnectOutput {
                node_id: a,
                port_name: port.clone(),
            }]);
    }
    assert_eq!(app.midi.open_count(), 1, "tab A opened {port}");
    app.audio
        .start_output(None)
        .expect("a default audio output device");
    assert!(app.audio.is_running());

    assert!(app.create_new_tab());
    assert_eq!(app.midi.open_count(), 0, "tab A's MIDI output closed");
    assert!(!app.audio.is_running(), "audio output stopped with tab A");
    let b = app.graph.add_node(midi_out(&port), [0.0, 0.0]);
    assert_eq!(a, b);
    {
        let rights = app.document_rights();
        let _entered = rights.enter();
        app.midi
            .process(vec![crate::midi::MidiAction::ConnectOutput {
                node_id: b,
                port_name: port.clone(),
            }]);
    }
    assert_eq!(app.midi.open_count(), 1, "the OS port was free for tab B");
    let second = app.documents.active().id;
    assert!(app.close_tab(second));
    assert_eq!(app.midi.open_count(), 0, "closing tab B closed its port");
}

/// Left-channel samples and the pitch (zero crossings) of `seconds` of
/// the engine's master output, rendered offline in 512-frame blocks.
fn render_offline(engine: &mut crate::audio::engine::AudioEngine, seconds: usize) -> (f32, f32) {
    let rate = 48_000usize;
    let mut left = Vec::with_capacity(rate * seconds);
    let mut block = vec![0.0f32; 512 * 2];
    while left.len() < rate * seconds {
        engine.execute(&mut block, 2);
        left.extend(block.iter().step_by(2).copied());
    }
    // Skip the first block (parameters ramp in), then measure.
    let measured = &left[512..];
    let rms = (measured.iter().map(|s| s * s).sum::<f32>() / measured.len() as f32).sqrt();
    let crossings = measured
        .windows(2)
        .filter(|w| (w[0] <= 0.0) != (w[1] <= 0.0))
        .count();
    let pitch = crossings as f32 / 2.0 / (measured.len() as f32 / rate as f32);
    (rms, pitch)
}

// P2, audible result: the audio engine (run offline, as the output stream
// runs it) renders a Synth inside a custom node at the pitch wired to it
// inside the custom node, and follows a change made on the canvas.
#[test]
fn a_synth_inside_a_custom_node_sounds_at_its_wired_pitch() {
    let dir = Dir::new("audio_render");
    let _home = crate::home::TestHome::new("audio_render");
    let catalog = |label: &str| {
        (crate::nodes::catalog()
            .into_iter()
            .find(|e| e.label == label)
            .unwrap()
            .factory)()
    };
    let mut def = Graph::new();
    let pitch = def.add_node(slider(330.0), [0.0, 0.0]);
    let synth = def.add_node(catalog("Synth"), [200.0, 0.0]);
    let speaker = def.add_node(catalog("Speaker"), [400.0, 0.0]);
    def.add_connection(pitch, 0, synth, 0);
    def.add_connection(synth, 0, speaker, 0);
    def.add_connection(synth, 0, speaker, 1);
    let path = dir.join("tone.pwnode");
    save_definition(&def, &path, "tone");
    allow_custom_node(&path);

    let mut app = PatchworkApp::new_for_test();
    let inst = app.graph.add_node(instance_of(&path), [0.0, 0.0]);
    // An offline engine in place of the output stream.
    let (tx, rx) = crossbeam_channel::unbounded();
    app.audio.engine_tx = Some(tx);
    app.audio.engine_sample_rate = 48_000.0;
    let mut engine =
        crate::audio::engine::AudioEngine::new(rx, 48_000.0, app.audio.master_volume.clone());
    audio_frame(&mut app);
    app.graph.expand_custom_nodes();
    app.audio.rebuild_engine_from_graph(&app.graph);
    app.graph.collapse_custom_nodes();
    audio_frame(&mut app);

    let (rms, hz) = render_offline(&mut engine, 1);
    assert!(rms > 0.05, "the inner Synth is audible (rms {rms})");
    assert!((hz - 330.0).abs() < 3.0, "at the wired pitch ({hz} Hz)");

    // The exposed/inner Pitch changes on the canvas: the tone follows.
    if let Some(NodeType::Slider { value, .. }) = app
        .graph
        .inner_node_mut(inst, pitch)
        .map(|n| &mut n.node_type)
    {
        *value = 440.0;
    }
    audio_frame(&mut app);
    let (_, hz) = render_offline(&mut engine, 1);
    assert!((hz - 440.0).abs() < 3.0, "follows the new pitch ({hz} Hz)");
}

// A project loaded through MCP names its tab after its folder (as File →
// Open does), so Save and Export as App know where it lives.
#[test]
fn a_project_loaded_through_mcp_names_its_tab() {
    let dir = Dir::new("mcp_title");
    let _home = crate::home::TestHome::new("mcp_title");
    let project = dir.join("Stage Show");
    std::fs::create_dir_all(&project).unwrap();
    let mut graph = Graph::new();
    graph.add_node(slider(4.0), [0.0, 0.0]);
    std::fs::write(
        project.join("project.json"),
        serde_json::to_string(&graph).unwrap(),
    )
    .unwrap();

    let mut app = PatchworkApp::new_for_test();
    let id = app.documents.active().id;
    let (tx, rx) = std::sync::mpsc::channel();
    app.mcp_rx = Some(rx);
    let (response_tx, response_rx) = std::sync::mpsc::channel();
    tx.send(crate::mcp::McpRequest {
        command: crate::mcp::McpCommand::LoadProject {
            path: project.to_string_lossy().into_owned(),
        },
        response_tx,
    })
    .unwrap();
    app.process_mcp_commands(&Default::default());
    assert!(matches!(
        response_rx.recv().unwrap(),
        crate::mcp::McpResult::Json(_)
    ));
    assert_eq!(app.documents.active().id, id, "the same tab");
    let labels = app.tab_labels();
    assert_eq!(labels.len(), 1);
    assert_eq!(labels[0].1, "Stage Show", "not \"Untitled\"");
    assert_eq!(
        app.project_path.as_deref().map(std::path::PathBuf::from),
        Some(project.clone())
    );

    // A failed load changes nothing.
    let (response_tx, response_rx) = std::sync::mpsc::channel();
    tx.send(crate::mcp::McpRequest {
        command: crate::mcp::McpCommand::LoadProject {
            path: dir.join("missing").to_string_lossy().into_owned(),
        },
        response_tx,
    })
    .unwrap();
    app.process_mcp_commands(&Default::default());
    assert!(matches!(
        response_rx.recv().unwrap(),
        crate::mcp::McpResult::Error { .. }
    ));
    assert_eq!(app.tab_labels()[0].1, "Stage Show");
}

// The "not running / Review" banner is a top panel below the tab bar:
// pinned nodes (kept below `chrome_bottom`) and canvas clicks stay below it.
#[test]
fn pinned_nodes_stay_below_the_review_banner() {
    let _home = crate::home::TestHome::new("review_banner");
    let mut app = PatchworkApp::new_for_test();
    // A document whose origin is not verified shows the banner.
    app.graph.content = crate::library::trust::content::ContentState::Unverified {
        kind: crate::library::trust::content::ContentKind::Project,
        digest: None,
        note: None,
    };
    let ctx = egui::Context::default();
    let mut banner = None;
    let mut tabs_bottom = 0.0;
    for _ in 0..2 {
        let _ = ctx.run(Default::default(), |ctx| {
            let tabs = egui::TopBottomPanel::top("document_tabs").show(ctx, |ui| {
                ui.label("tabs");
            });
            tabs_bottom = tabs.response.rect.bottom();
            app.chrome_bottom = tabs_bottom;
            app.render_permissions(ctx);
            app.update_canvas_top(ctx);
            banner = egui::containers::panel::PanelState::load(
                ctx,
                egui::Id::new("package_permission_banner"),
            )
            .map(|state| state.rect);
        });
    }
    let banner = banner.expect("the Review banner is shown");
    assert!(banner.top() >= tabs_bottom - 1.0, "below the tabs");
    assert!(
        app.chrome_bottom >= banner.bottom(),
        "canvas top {} must not be above the banner bottom {}",
        app.chrome_bottom,
        banner.bottom()
    );
}
