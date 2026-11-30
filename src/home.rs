//! The user's home folder, where Patchwork keeps its settings, Library,
//! permission records and caches (`~/.patchwork`).
//!
//! Always the operating system's home folder in normal builds. Tests can
//! point a thread at another folder ([`set_test_home`]), and a build with
//! the `qa-isolated-home` feature (never used for releases) reads
//! `PATCHWORK_QA_HOME`, so acceptance runs of the real editor never touch
//! the tester's own projects, Library or permission records.

use std::path::PathBuf;

#[cfg(test)]
thread_local! {
    static TEST_HOME: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// Point this thread's home folder at `home` (tests only).
#[cfg(test)]
pub fn set_test_home(home: Option<PathBuf>) {
    TEST_HOME.with(|h| *h.borrow_mut() = home);
}

/// The home folder.
pub fn home_dir() -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(home) = TEST_HOME.with(|h| h.borrow().clone()) {
        return Some(home);
    }
    #[cfg(feature = "qa-isolated-home")]
    if let Some(home) = std::env::var_os("PATCHWORK_QA_HOME").filter(|h| !h.is_empty()) {
        return Some(PathBuf::from(home));
    }
    dirs::home_dir()
}

/// A test's own home folder for this thread, removed (and the real home
/// restored) when dropped.
#[cfg(test)]
pub struct TestHome(pub PathBuf);

#[cfg(test)]
impl TestHome {
    pub fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "patchwork_home_{tag}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&path).unwrap();
        set_test_home(Some(path.clone()));
        Self(path)
    }
}

#[cfg(test)]
impl Drop for TestHome {
    fn drop(&mut self) {
        set_test_home(None);
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Whether this thread uses a test home.
#[cfg(test)]
pub fn has_test_home() -> bool {
    TEST_HOME.with(|h| h.borrow().is_some())
}
