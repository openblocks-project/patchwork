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

/// The isolated home folder in use, if any: a test's home, or (in a
/// `qa-isolated-home` build) `PATCHWORK_QA_HOME`. `None` in normal use.
pub fn isolated_home() -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(home) = TEST_HOME.with(|h| h.borrow().clone()) {
        return Some(home);
    }
    #[cfg(feature = "qa-isolated-home")]
    if let Some(home) = std::env::var_os("PATCHWORK_QA_HOME").filter(|h| !h.is_empty()) {
        return Some(PathBuf::from(home));
    }
    None
}

/// The home folder.
pub fn home_dir() -> Option<PathBuf> {
    isolated_home().or_else(dirs::home_dir)
}

/// The roaming application-data folder (`%APPDATA%` on Windows), where the
/// pre-P4 Library lived. With an isolated home it is
/// `<home>\AppData\Roaming`, so the real profile's folder is never read.
pub fn roaming_app_data() -> Option<PathBuf> {
    if let Some(home) = isolated_home() {
        return Some(home.join("AppData").join("Roaming"));
    }
    std::env::var_os("APPDATA")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
}

/// The user's documents folder: `<home>\Documents` with an isolated home.
pub fn documents_dir() -> Option<PathBuf> {
    if let Some(home) = isolated_home() {
        return Some(home.join("Documents"));
    }
    dirs::document_dir()
}

/// Where a file dialog opens when its caller has no folder of its own.
/// `None` in normal use (the system's remembered folder). With an isolated
/// home it is that home's Documents folder (created), so a dialog never
/// starts in a folder remembered from the real profile.
pub fn dialog_start_dir() -> Option<PathBuf> {
    let home = isolated_home()?;
    let dir = home.join("Documents");
    let _ = std::fs::create_dir_all(&dir);
    Some(dir)
}

/// A new file dialog, opening in [`dialog_start_dir`] when isolated.
/// Callers may still choose a folder with `set_directory`.
pub fn file_dialog() -> rfd::FileDialog {
    let dialog = rfd::FileDialog::new();
    match dialog_start_dir() {
        Some(dir) => dialog.set_directory(dir),
        None => dialog,
    }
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

#[cfg(test)]
mod tests;
