//! Simulated serial devices for tests.
//!
//! A simulated device is registered under a port name on the test's own
//! thread. `crate::serial::open_port` then opens it instead of a system
//! port, so the real open, reader or sender thread, and close paths of the
//! Serial and DMX managers run against it. The device records what was
//! written, serves bytes fed to it, and counts its open handles, so a test
//! can tell when every handle (including a reader thread's clone) has
//! really been closed.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serialport::{ClearBuffer, DataBits, FlowControl, Parity, SerialPort, StopBits};

#[derive(Default)]
struct Shared {
    incoming: Mutex<VecDeque<u8>>,
    written: Mutex<Vec<u8>>,
    open_handles: AtomicUsize,
    opens: AtomicUsize,
}

/// A simulated serial device (cheap to clone; clones share the device).
#[derive(Clone, Default)]
pub(crate) struct SimDevice(Arc<Shared>);

impl SimDevice {
    /// Bytes the device sends to the computer.
    pub(crate) fn feed(&self, bytes: &[u8]) {
        self.0.incoming.lock().unwrap().extend(bytes);
    }

    /// Handles currently open on the device (a port and its clones).
    pub(crate) fn open_handles(&self) -> usize {
        self.0.open_handles.load(Ordering::SeqCst)
    }

    /// How many times the device was opened.
    pub(crate) fn opens(&self) -> usize {
        self.0.opens.load(Ordering::SeqCst)
    }

    /// Wait until every handle is closed.
    pub(crate) fn wait_closed(&self, timeout: Duration) -> bool {
        let end = Instant::now() + timeout;
        while Instant::now() < end {
            if self.open_handles() == 0 {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        self.open_handles() == 0
    }

    fn handle(&self, name: &str, timeout: Duration) -> Box<dyn SerialPort> {
        self.0.open_handles.fetch_add(1, Ordering::SeqCst);
        Box::new(SimPort {
            device: self.clone(),
            name: name.to_string(),
            timeout,
        })
    }
}

thread_local! {
    static DEVICES: RefCell<HashMap<String, SimDevice>> = RefCell::new(HashMap::new());
}

/// Register a simulated device under `name` for this thread.
pub(crate) fn register(name: &str) -> SimDevice {
    let device = SimDevice::default();
    DEVICES.with(|d| d.borrow_mut().insert(name.to_string(), device.clone()));
    device
}

/// Open the simulated device registered under `name`, if any.
pub(super) fn open(name: &str, timeout: Duration) -> Option<Box<dyn SerialPort>> {
    let device = DEVICES.with(|d| d.borrow().get(name).cloned())?;
    device.0.opens.fetch_add(1, Ordering::SeqCst);
    Some(device.handle(name, timeout))
}

struct SimPort {
    device: SimDevice,
    name: String,
    timeout: Duration,
}

impl Drop for SimPort {
    fn drop(&mut self) {
        self.device.0.open_handles.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Read for SimPort {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let end = Instant::now() + self.timeout;
        loop {
            {
                let mut incoming = self.device.0.incoming.lock().unwrap();
                if !incoming.is_empty() {
                    let n = buf.len().min(incoming.len());
                    for byte in buf.iter_mut().take(n) {
                        *byte = incoming.pop_front().unwrap();
                    }
                    return Ok(n);
                }
            }
            if Instant::now() >= end {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "timed out"));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

impl Write for SimPort {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.device.0.written.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl SerialPort for SimPort {
    fn name(&self) -> Option<String> {
        Some(self.name.clone())
    }
    fn baud_rate(&self) -> serialport::Result<u32> {
        Ok(250_000)
    }
    fn data_bits(&self) -> serialport::Result<DataBits> {
        Ok(DataBits::Eight)
    }
    fn flow_control(&self) -> serialport::Result<FlowControl> {
        Ok(FlowControl::None)
    }
    fn parity(&self) -> serialport::Result<Parity> {
        Ok(Parity::None)
    }
    fn stop_bits(&self) -> serialport::Result<StopBits> {
        Ok(StopBits::One)
    }
    fn timeout(&self) -> Duration {
        self.timeout
    }
    fn set_baud_rate(&mut self, _: u32) -> serialport::Result<()> {
        Ok(())
    }
    fn set_data_bits(&mut self, _: DataBits) -> serialport::Result<()> {
        Ok(())
    }
    fn set_flow_control(&mut self, _: FlowControl) -> serialport::Result<()> {
        Ok(())
    }
    fn set_parity(&mut self, _: Parity) -> serialport::Result<()> {
        Ok(())
    }
    fn set_stop_bits(&mut self, _: StopBits) -> serialport::Result<()> {
        Ok(())
    }
    fn set_timeout(&mut self, timeout: Duration) -> serialport::Result<()> {
        self.timeout = timeout;
        Ok(())
    }
    fn write_request_to_send(&mut self, _: bool) -> serialport::Result<()> {
        Ok(())
    }
    fn write_data_terminal_ready(&mut self, _: bool) -> serialport::Result<()> {
        Ok(())
    }
    fn read_clear_to_send(&mut self) -> serialport::Result<bool> {
        Ok(true)
    }
    fn read_data_set_ready(&mut self) -> serialport::Result<bool> {
        Ok(true)
    }
    fn read_ring_indicator(&mut self) -> serialport::Result<bool> {
        Ok(false)
    }
    fn read_carrier_detect(&mut self) -> serialport::Result<bool> {
        Ok(true)
    }
    fn bytes_to_read(&self) -> serialport::Result<u32> {
        Ok(self.device.0.incoming.lock().unwrap().len() as u32)
    }
    fn bytes_to_write(&self) -> serialport::Result<u32> {
        Ok(0)
    }
    fn clear(&self, _: ClearBuffer) -> serialport::Result<()> {
        Ok(())
    }
    fn try_clone(&self) -> serialport::Result<Box<dyn SerialPort>> {
        Ok(self.device.handle(&self.name, self.timeout))
    }
    fn set_break(&self) -> serialport::Result<()> {
        Ok(())
    }
    fn clear_break(&self) -> serialport::Result<()> {
        Ok(())
    }
}
