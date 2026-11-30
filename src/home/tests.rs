//! QA isolation: with an isolated home (a test's home here; in a
//! `qa-isolated-home` build, `PATCHWORK_QA_HOME`) every profile path lives
//! inside it, and the real profile's Library is never read.

use super::*;

fn assert_inside(home: &std::path::Path, path: Option<PathBuf>, what: &str) {
    let path = path.unwrap_or_else(|| panic!("{what}: no path"));
    assert!(
        path.starts_with(home),
        "{what} escapes the isolated home: {path:?}"
    );
}

#[test]
fn an_isolated_home_owns_every_profile_path() {
    let home = TestHome::new("isolation_paths");
    let h = home.0.clone();
    assert_eq!(isolated_home(), Some(h.clone()));
    assert_inside(&h, home_dir(), "home");
    assert_inside(&h, roaming_app_data(), "roaming AppData");
    assert_inside(&h, documents_dir(), "Documents");
    assert_inside(&h, dialog_start_dir(), "file dialogs");
    assert!(h.join("Documents").is_dir(), "the dialog folder exists");
    assert_inside(&h, crate::library::library_root().ok(), "Library");
    assert_inside(&h, crate::library::library_dir().ok(), "Library nodes");
    if cfg!(windows) {
        assert_inside(&h, crate::library::legacy_library_dir(), "legacy Library");
    }
    assert_inside(
        &h,
        crate::library::marketplace::cache::default_cache_dir().ok(),
        "Marketplace cache",
    );
    assert_inside(&h, crate::settings::Settings::path(), "settings");
    let trust = format!(
        "{:?}",
        crate::library::trust::TrustStore::default_location().unwrap()
    );
    assert!(
        trust.contains(&*h.to_string_lossy().replace('\\', "\\\\")),
        "trust store escapes the isolated home: {trust}"
    );
}

#[test]
fn without_an_isolated_home_the_real_folders_are_used() {
    // Normal behavior is unchanged: no isolated home on a fresh thread.
    let real = std::thread::spawn(|| {
        (
            isolated_home(),
            home_dir(),
            dirs::home_dir(),
            dialog_start_dir(),
            roaming_app_data(),
        )
    })
    .join()
    .unwrap();
    #[cfg(not(feature = "qa-isolated-home"))]
    assert_eq!(real.0, None);
    if real.0.is_none() {
        assert_eq!(real.1, real.2, "home is the system's home");
        assert_eq!(real.3, None, "dialogs open where the system remembers");
        assert_eq!(
            real.4,
            std::env::var_os("APPDATA")
                .filter(|d| !d.is_empty())
                .map(PathBuf::from)
        );
    }
}

#[test]
fn the_library_never_reads_the_real_profile_when_isolated() {
    let home = TestHome::new("isolation_library");
    // The isolated profile's own legacy Library holds one node.
    let legacy = home
        .0
        .join("AppData")
        .join("Roaming")
        .join("Patchwork")
        .join("library")
        .join("nodes");
    std::fs::create_dir_all(&legacy).unwrap();
    std::fs::write(
        legacy.join("qa-only.pwnode"),
        r#"{"version":1,"name":"qa-only","graph":{"nodes":{},"connections":[],"next_id":1},"inputs":[],"outputs":[]}"#,
    )
    .unwrap();

    let mut library = crate::library::LibraryCache::new();
    library.refresh();
    let names: Vec<String> = library
        .entries()
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["qa-only.pwnode"], "only the isolated Library");
    for entry in library.entries() {
        assert!(entry.starts_with(&home.0), "{entry:?}");
    }
    // Nothing from the real profile's legacy Library (read here only to
    // name what must not appear).
    if let Some(real) = std::env::var_os("APPDATA") {
        let real = PathBuf::from(real)
            .join("Patchwork")
            .join("library")
            .join("nodes");
        if let Ok(read) = std::fs::read_dir(&real) {
            for entry in read.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name != "qa-only.pwnode" {
                    assert!(!names.contains(&name), "real Library node {name} listed");
                }
            }
        }
    }
}
