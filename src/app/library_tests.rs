//! P4: Library updates and missing definitions, through the editor.

use super::PatchworkApp;
use crate::document::CustomNodeFile;
use crate::graph::instance::MissingDefinition;
use crate::graph::{Graph, NodeId, NodeType, PortValue};
use crate::library::bundle::tests::{leaf, publish, stored};
use crate::library::package::VerifiedPackage;
use crate::library::package::tests::TempDir;

fn add_instance(graph: &mut Graph, v: &VerifiedPackage) -> NodeId {
    let interface = CustomNodeFile::load(&v.entry_path).unwrap();
    graph.add_node(
        NodeType::CustomNodeInstance {
            file: v.entry_path.to_string_lossy().into_owned(),
            inputs: interface.inputs,
            outputs: interface.outputs,
            package: Some(stored(v)),
            overrides: Default::default(),
        },
        [0.0, 0.0],
    )
}

fn version_of(graph: &Graph, id: NodeId) -> String {
    match &graph.nodes[&id].node_type {
        NodeType::CustomNodeInstance {
            package: Some(p), ..
        } => p.version.clone(),
        _ => unreachable!(),
    }
}

fn value(graph: &mut Graph, id: NodeId) -> Option<f32> {
    match graph.evaluate(0.0).get(&(id, 0)) {
        Some(PortValue::Float(v)) => Some(*v),
        _ => None,
    }
}

#[test]
fn every_outdated_instance_is_updated_in_one_undo_step() {
    let tmp = TempDir::new("app_update_instances");
    let library = tmp.0.join("library");
    let v1 = publish(
        &library,
        &leaf(&tmp.0.join("v1"), "Gain", 0.25),
        "Gain",
        None,
        "1.0.0",
    )
    .unwrap();
    let v2 = publish(
        &library,
        &leaf(&tmp.0.join("v2"), "Gain", 0.75),
        "Gain",
        Some(&v1.manifest.id),
        "2.0.0",
    )
    .unwrap();
    let mut app = PatchworkApp::new_for_test();
    app.graph
        .set_package_environment(None, Some(library.clone()));
    let a = add_instance(&mut app.graph, &v1);
    let b = add_instance(&mut app.graph, &v1);
    let current = add_instance(&mut app.graph, &v2);
    let outdated = super::library::outdated_instances(&app.graph, &v1.manifest.id, "2.0.0");
    assert_eq!(
        outdated,
        vec![a, b],
        "the palette's update badge counts these"
    );

    app.update_library_instances(&stored(&v2));
    for id in [a, b, current] {
        assert_eq!(version_of(&app.graph, id), "2.0.0");
    }
    assert_eq!(value(&mut app.graph, a), Some(0.75));
    assert!(super::library::outdated_instances(&app.graph, &v1.manifest.id, "2.0.0").is_empty());
    app.perform_undo();
    assert_eq!(version_of(&app.graph, a), "1.0.0");
    assert_eq!(version_of(&app.graph, b), "1.0.0");
}

#[test]
fn a_missing_definition_is_named_and_can_be_relocated() {
    let tmp = TempDir::new("app_missing_definition");
    let real = leaf(&tmp.0.join("nodes"), "Gain", 0.5);
    let mut graph = Graph::new();
    let gone = tmp.0.join("moved-away.pwnode");
    let interface = CustomNodeFile::load(&real).unwrap();
    let id = graph.add_node(
        NodeType::CustomNodeInstance {
            file: gone.to_string_lossy().into_owned(),
            inputs: interface.inputs,
            outputs: interface.outputs,
            package: None,
            overrides: Default::default(),
        },
        [0.0, 0.0],
    );
    assert_eq!(value(&mut graph, id), None);
    assert_eq!(
        graph.missing_definition(id),
        Some(MissingDefinition::File(gone.to_string_lossy().into_owned()))
    );
    assert!(
        crate::node_errors::get(id).is_some_and(|e| e.message.contains("Custom node load failed")),
        "the node says why it does not run"
    );
    // Locate…: the same ports and wires, now with a file that exists.
    assert!(graph.retarget_custom_instance(id, &real.to_string_lossy()));
    assert_eq!(graph.missing_definition(id), None);
    assert_eq!(value(&mut graph, id), Some(0.5));
}
