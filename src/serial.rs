use crate::graph::NodeId;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::sync::mpsc;

pub enum SerialAction {
    Connect {
        node_id: NodeId,
        port_name: String,
        baud_rate: u32,
    },
    Disconnect {
        node_id: NodeId,
    },
    Send {
        node_id: NodeId,
        data: String,
    },
}

struct SerialConn {
    writer: Box<dyn serialport::SerialPort>,
    rx: mpsc::Receiver<String>,
    // Keep the thread handle alive (it dies when writer is dropped)
    _handle: std::thread::JoinHandle<()>,
    /// Set when the connection is dropped: the reader thread exits at its
    /// next read timeout and closes its handle, so the port is free again
    /// (it would otherwise stay open until a line arrived).
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

#[cfg(test)]
pub(crate) mod sim;

/// Open a serial port (Serial and DMX nodes). In tests, a simulated device
/// registered under `name` (see `sim`) is opened instead of a system port.
pub(crate) fn open_port(
    name: &str,
    builder: serialport::SerialPortBuilder,
) -> serialport::Result<Box<dyn serialport::SerialPort>> {
    #[cfg(test)]
    if let Some(port) = sim::open(name, std::time::Duration::from_millis(10)) {
        return Ok(port);
    }
    let _ = name;
    builder.open()
}

impl Drop for SerialConn {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

pub struct SerialManager {
    connections: HashMap<NodeId, SerialConn>,
    pub cached_ports: Vec<String>,
}

impl SerialManager {
    pub fn new() -> Self {
        let mut m = Self {
            connections: HashMap::new(),
            cached_ports: Vec::new(),
        };
        m.refresh_ports();
        m
    }

    pub fn refresh_ports(&mut self) {
        self.cached_ports = serialport::available_ports()
            .unwrap_or_default()
            .into_iter()
            .map(|p| p.port_name)
            .collect();
    }

    pub fn set_port_list(&mut self, ports: Vec<String>) {
        self.cached_ports = ports;
    }

    pub fn is_connected(&self, node_id: NodeId) -> bool {
        self.connections.contains_key(&node_id)
    }

    pub fn process(&mut self, actions: Vec<SerialAction>) {
        for action in actions {
            // P4.3.2E2: serial ports are hardware devices.
            let node_id = match &action {
                SerialAction::Connect { node_id, .. } | SerialAction::Send { node_id, .. } => {
                    Some(*node_id)
                }
                SerialAction::Disconnect { .. } => None,
            };
            if let Some(node_id) = node_id {
                if crate::capability::check_for(node_id, crate::capability::Capability::Devices)
                    .is_err()
                {
                    self.cleanup_node(node_id);
                    continue;
                }
            }
            match action {
                SerialAction::Connect {
                    node_id,
                    port_name,
                    baud_rate,
                } => {
                    self.connect(node_id, &port_name, baud_rate);
                }
                SerialAction::Disconnect { node_id } => {
                    self.connections.remove(&node_id);
                }
                SerialAction::Send { node_id, data } => {
                    if let Some(conn) = self.connections.get_mut(&node_id) {
                        let _ = conn.writer.write_all(data.as_bytes());
                        let _ = conn.writer.write_all(b"\n");
                        let _ = conn.writer.flush();
                    }
                }
            }
        }
    }

    fn connect(&mut self, node_id: NodeId, port_name: &str, baud_rate: u32) {
        self.connections.remove(&node_id);

        let Ok(port) = open_port(
            port_name,
            serialport::new(port_name, baud_rate).timeout(std::time::Duration::from_millis(10)),
        ) else {
            return;
        };

        let Ok(reader_port) = port.try_clone() else {
            return;
        };
        let (tx, rx) = mpsc::channel();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stopped = stop.clone();

        let handle = crate::capability::spawn(move || {
            let mut reader = BufReader::new(reader_port);
            let mut line = String::new();
            loop {
                // P4.3.2E2: stop reading once the node's rights are revoked.
                if stopped.load(std::sync::atomic::Ordering::Relaxed)
                    || !crate::capability::still_allowed(crate::capability::Capability::Devices)
                {
                    break;
                }
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) => break, // EOF
                    Ok(_) => {
                        let trimmed = line.trim_end().to_string();
                        if tx.send(trimmed).is_err() {
                            break; // Receiver dropped
                        }
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::TimedOut => continue,
                    Err(_) => break,
                }
            }
        });

        self.connections.insert(
            node_id,
            SerialConn {
                writer: port,
                rx,
                _handle: handle,
                stop,
            },
        );
    }

    /// Drain all received lines for a node.
    pub fn poll(&self, node_id: NodeId) -> Vec<String> {
        if !crate::capability::still_allowed(crate::capability::Capability::Devices) {
            return vec![];
        }
        let Some(conn) = self.connections.get(&node_id) else {
            return vec![];
        };
        let mut lines = Vec::new();
        while let Ok(line) = conn.rx.try_recv() {
            lines.push(line);
        }
        lines
    }

    /// P3: end the running document's session: every connection, whichever
    /// node opened it, is closed (a background tab never keeps a device, and
    /// a node with the same id in another tab cannot inherit one).
    pub fn release_all(&mut self) {
        self.connections.clear();
    }

    #[allow(dead_code)]
    pub fn open_count(&self) -> usize {
        self.connections.len()
    }

    pub fn cleanup_node(&mut self, node_id: NodeId) {
        self.connections.remove(&node_id);
    }
}
