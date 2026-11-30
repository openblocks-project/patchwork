# Custom nodes, tabs and the Library: integrated architecture

This document covers the P2 (custom nodes), P3 (tabs) and P4 (Library and Marketplace) milestone, built on baseline 19b506f. It describes:
- what already existed and is kept;
- what changes, and why;
- the rules every later change must follow.

The acceptance criteria are the requirements in the P1–P6 audit (`P1-P6-AUDIT-19b506f.md`), which lives outside the repository in the workspace `audits` folder.

## 1. Identities

| Thing | Identity | Notes |
|---|---|---|
| Custom-node **definition** | Its canonical file path, or for a packaged definition its `id@version/entry` package reference (`InstancePackageRef`). | Unchanged. Library and Marketplace definitions are packages; project-local definitions are `.pwnode` files. All load through one path: `Graph::ensure_custom_runtime` → `load_custom_runtime`. |
| Definition **port** | The NodeId of its `CustomInput` / `CustomOutput` node inside the definition, recorded as `CustomNodePort.id`. | New. Optional in the file, so old files still load. Ports are matched by id first, then by name and kind, then by index. Renaming a port therefore keeps every instance's wires. |
| **Instance** | A `CustomNodeInstance` node, identified by its NodeId in the graph that contains it. | It names one definition. Any number of instances can name the same definition. |
| Instance **overrides** | `CustomNodeInstance.overrides`: a map from inner NodeId to the saved state of that inner node for this instance. | New. The field is written only when it is not empty, so files without overrides are byte-for-byte unchanged. |
| **Document** | `Document.id`, unique within the process. | Each tab owns one document: its graph, undo history, view, selection, dirty flag and path. |
| **Runtime node** | Execution NodeId (see §3). | Top-level nodes keep their own id. Nodes inside custom nodes get a derived, stable, collision-free id. |

## 2. Definition and instance lifecycle (kept)

These behaviours already existed and are kept unchanged:
- **Loading, authorization and cycles.** An instance's runtime graph is loaded from its definition, after authorization (P4.3.2D/E1) and after the static recursion check, which rejects direct and indirect cycles up to a depth of 8.
- **Reloading on change.** A runtime is reloaded when the definition file's modification time or size changes, or when the trust store changes.
- **Saving a definition tab.** Saving a definition tab refreshes every instance in the live graph and in editable background tabs (`refresh_custom_node_instances`). Each instance's ports are re-synchronized and its connections remapped.

## 3. Execution: custom nodes are expanded into the running graph

### Before

Each instance's runtime graph was evaluated as a separate, nested `Graph::evaluate` inside its parent's `evaluate`. That runs only the scalar kernel. All the editor's later passes in `run_graph_frame` never saw the inner nodes:
- device polling (MIDI, serial, OSC, DMX, Art-Net, HTTP, network, OB);
- value injection (audio analyzer, WGSL, plugins);
- the GPU image loop;
- the Dynamic re-evaluation pass;
- audio engine synchronization.

So images, audio and hardware values never crossed the boundary, and they arrived as `PortValue::None`.

### Now: expand, run, collapse

Before the runtime part of a frame (`run_graph_frame`) and again around audio synchronization, the editor calls `Graph::expand_custom_nodes()`. This moves every eligible instance's inner nodes into the top-level graph for the duration of that step:

- **Inner node ids.** Each inner node is inserted under its execution id: `0x8000_0000_0000_0000 | hash(instance path, inner id)`. The instance path is the chain of instance ids from the top level down. Ids are stable from frame to frame, so the GPU texture cache, audio processors, cameras and video decoders, which are all keyed by node id, keep working.
- **Connections.** The execution connection list is built by resolving each boundary:
  - a consumer inside a custom node reads from whatever feeds the instance's matching input port, at any depth;
  - a consumer outside reads from the inner node that feeds the matching `CustomOutput`.

  `CustomInput` and `CustomOutput` nodes are not executed; they are only wiring.
- **The instance node.** It stays in the graph so the canvas can draw it, but it is not evaluated. After the frame, each of its output values is set to the value of its resolved inner source, so wires and previews on the canvas show real data.
- **Collapsing.** `Graph::collapse_custom_nodes()` moves the inner nodes back into their runtime graphs under their own ids and restores the document's connections. Drawing, undo, saving, the MCP server and every editing path therefore only ever see the document graph.
- **Node state.** Inner nodes keep their state between frames because the same node objects move back and forth; nothing is rebuilt.
- **Value types.** All data types cross the boundary unchanged, because no boundary is evaluated: Float, Text, Image (`Arc`), GpuImage handles, Mesh (`Arc`), and audio-engine wiring. Large buffers are shared, not copied.
- **Evaluation order.** The order is the topological order of the expanded graph. A chain that passes through a custom node is therefore ordered like the same chain inline, and a custom node in a feedback loop runs once per pass, like any other node.
- **Topological order caching.** The order is rebuilt only when the expanded structure changes (a structure hash), not every frame.

### Who is expanded, and with which rights

Every instance whose runtime loads and is allowed to run is expanded: custom nodes authored here, ones allowed by the user, and granted Library or Marketplace packages, at every nesting level. Expansion never gives a custom node more rights than it was approved for.

- **Narrower contexts.** An inner node of a custom node approved for less than the document keeps its custom node's own capability context: its own approval, intersected with its parent's. Each such inner node is registered with `capability::set_node_context`, under its execution id.
- **Where that context is entered.** The graph's evaluation, the editor's GPU image loop, the Dynamic re-evaluation pass and the exposed-parameter widgets all enter it around that node's code (`capability::enter_node`). Managers acting for a node check against it (`capability::check_for`). Every check made by an inner node's code therefore sees exactly the rights the nested evaluator gave it.
- **Revocation and release.** Revoking a decision or grant drops the runtime, which revokes its context at once. The released execution ids lose their registration, and ending a document's session clears every registration.
- **Known limit.** Worker threads that a device manager starts on a node's behalf (for example an OSC listener) are created only after `check_for` passed in the node's context. They then hold the document's context and are stopped when their node is released, rather than when the grant shrinks.

Instances that cannot load (missing, refused or blocked) are not expanded. They report why on the instance, as before.

### Audio nodes inside custom nodes

An audio node applies its wired control inputs (Synth frequency, amplitude and gate; Speaker volume and pan; Sampler triggers; effect amounts) and writes its engine parameters in its node body, which runs while the node is drawn. Inner nodes are never drawn on the canvas.

So, during the audio synchronization, the editor runs the same node body for every inner node that has an audio processor, with the expanded wiring and the frame's values, in a hidden, disabled area (`drive_inner_audio_bodies`). The audio engine therefore hears exactly what it would hear from the same nodes placed inline. No node type is special-cased, and nodes outside custom nodes are unaffected: they keep writing their parameters while drawn.

### Errors inside custom nodes

Inner nodes report errors under their execution ids. After each frame, those errors are attached to the top-level instance as "Inside <definition>: <node>: <message>". They are not attached to an unrelated node that happens to share an inner id.

### Releasing inner nodes

When an expanded runtime is dropped or reloaded (definition edited, trust changed, instance deleted), the graph records the execution ids it held. The editor releases their device claims, using the same `release_node_resources` call as deleting a node, and calls `on_removed`.

## 4. Per-instance overrides and exposed parameters

- **Exposed parameters.** A definition can mark inner nodes as *exposed parameters* (`CustomNodeFile.parameters`: inner id plus label). In the definition tab, the node's context menu has **Expose as Parameter** and **Hide Parameter**.
- **Instance body.** Each instance shows the widgets of its exposed nodes, drawn with the standard node-content renderer against that instance's own runtime copy. Editing one changes only that instance. The node's new state is stored in `overrides[inner id]`, as one undoable change.
- **Applying overrides.** Overrides are applied every time the runtime is (re)loaded. When a definition changes:
  - an override whose inner node still exists with the same node type is kept and applied;
  - an override whose node was removed or changed type is kept in the file but marked stale on the instance ("override for removed parameter"). It is never silently deleted.
- **Library updates.** These go through the same path, so updating a Library node keeps each instance's own values.

## 5. Grouping and ungrouping

- **Grouping.** Unchanged: Ctrl+G, and now also Edit → Group Selection and the selection context menu. It validates the selection, names the group, saves the `.pwnode`, then replaces the selection in one undo step.
- **Group contents.** The group-content allow-list is removed, because expansion runs every node type.
- **Name.** The name typed in the dialog is the definition's `name` and the suggested file name. The instance shows the definition's name as its title.
- **Ungroup** (new: context menu → Ungroup). The definition's inner nodes are inserted into the parent with fresh ids, offset to the instance's position, with this instance's overrides applied. External wires are reconnected through the boundary ports, then the instance is removed, all in one undo step. The `.pwnode` file is left untouched.

## 6. Tabs: documents and runtime ownership

- **Switching moves the graph.** Switching moves the outgoing tab's live graph into its `Document` and moves the incoming tab's graph out, with `std::mem::take`. Nodes are no longer rebuilt from `save_state`, and node runtime state is kept. Undo history is moved the same way. A read-only tab still restores from its authoritative stored copy.
- **Only the active document runs.** A background tab's graph is plain data.
- **Releasing devices.** Device managers (MIDI, serial, OSC, DMX, Art-Net, HTTP, network, OB, audio engine, video players, cameras) are owned by one **runtime session**: the active document plus an activation sequence number. When a document stops being active (switched away or closed), every claim made during its session is released:
  - for every node, including expanded inner nodes, the editor calls `release_node_resources` and `on_removed`;
  - the audio engine is stopped and reset, so the next document rebuilds it from its own graph;
  - nothing a background tab opened survives.

  The incoming document's nodes reconnect through the normal per-frame reconciliation. Because every claim ends with its session, a node in another tab with the same NodeId can never inherit a connection or its queued messages.
- **Testing device ownership.** Tests drive Serial and DMX (Enttec USB Pro framing) through the managers' real open, reader-thread and close paths against simulated serial devices (`serial::sim`), and MIDI input through a simulated input queue. Ignored tests cover the machine's real OS MIDI output and audio output. Physical MIDI controllers, serial boards, DMX adapters and microphones still need a manual check.
- **Camera ownership.** Cameras are now claimed by a process-unique owner token held by each Video In node object, not by NodeId. Two documents' Video In nodes with the same id therefore cannot both believe they own the camera.

## 7. Library and Marketplace (kept, extended)

- **Unchanged:**
  - Library publishing: immutable, versioned packages in `~/.patchwork/library/packages`;
  - verification, authorization, grants and capability contexts;
  - Marketplace fetching, caching, installation and submission.

  Installed nodes never run until they are granted.
- **New:**
  - **Default catalogue.** `openblocks-project/patchwork@catalogue` is used when the user has not configured a source. Today it returns 404 until the catalogue is deployed; this is reported as a blocker, not hidden.
  - **Updates available.** A badge in the palette and the Marketplace compares installed versions with the newest compatible catalogue or Library version. **Update instances…** moves instances to the new version, keeping their overrides, as one undo step.
  - **Missing definitions.** An instance whose definition cannot be found shows the path it needs, plus **Locate…** (choose a replacement file) and, for packages, **Find in Library or Marketplace**.
  - **Share.** After the submission folder is written, Share opens GitHub's pull-request page for the catalogue repository, pre-filled with the title and a body (checklist and package metadata). The user still pushes the files to a fork, and repository review (CODEOWNERS plus the submission guard) decides publication. Nothing is published without review.

## 8. Compatibility rules

- Old projects and `.pwnode` files load unchanged. Every new field is optional, defaults to empty, and is not written when empty.
- Exported apps (P6) run the same graph engine and therefore expand custom nodes the same way. The Player has one document and no tabs.
