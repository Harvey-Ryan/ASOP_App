//! Clean removal of everything the app keeps on a PC (Settings -> "Remove
//! from this PC", and `--remove-data` for an uninstaller or a portable copy).
//!
//! What the app leaves behind, all per user, nothing machine-wide:
//! - `%APPDATA%\com.asop.player\`: settings (Tauri's `app_config_dir`);
//! - `%LOCALAPPDATA%\com.asop.player\`: the main window's WebView2 data
//!   (Tauri's `app_local_data_dir`, its default WebView2 folder on Windows);
//! - the sign-in token in Credential Manager
//!   ([`crate::auth::CREDENTIAL_TARGET`]), removed by
//!   [`crate::session::Session::forget_sign_in`];
//! - the app's name for notifications and Windows' own per-app notification
//!   settings, both under HKCU, removed by `toast::forget` (Windows).
//!
//! Nothing else: no service, scheduled task, Run key, shortcut, or file
//! elsewhere. The exe itself is the user's to delete (no installer yet).
//!
//! [`remove_app_dir`] deletes only a folder named [`APP_DIR_NAME`] given as a
//! full path, so a wrong path can never take another folder with it, and it
//! does not follow links (`std::fs::remove_dir_all` removes a link, not its
//! target). It retries while files are still held (WebView2 lets go of its
//! folder a moment after the window closes); that wait happens only during a
//! removal, never in the running app.

use std::fmt;
use std::fs;
use std::io;
use std::path::Path;
use std::time::Duration;

/// The folder name the app uses under `%APPDATA%` and `%LOCALAPPDATA%`: the
/// Tauri identifier in `src-tauri/tauri.conf.json`.
pub const APP_DIR_NAME: &str = "com.asop.player";

/// What [`remove_app_dir`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Removed {
    /// The folder was there and is gone.
    Gone,
    /// There was nothing to remove.
    Absent,
}

/// Why a folder was not removed.
#[derive(Debug)]
pub enum CleanupError {
    /// Not a full path to a folder named [`APP_DIR_NAME`]: refused, nothing touched.
    NotOurs,
    /// Still could not be removed after every try (files held open).
    Io(io::Error),
}

impl fmt::Display for CleanupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotOurs => f.write_str("not the app's own folder"),
            Self::Io(e) => write!(f, "could not remove the app's folder: {e}"),
        }
    }
}

impl std::error::Error for CleanupError {}

/// Whether `dir` is a full path to a folder named [`APP_DIR_NAME`] (with a
/// parent: never a drive root).
pub fn is_app_dir(dir: &Path) -> bool {
    dir.is_absolute() && dir.parent().is_some() && dir.file_name().is_some_and(|n| n == APP_DIR_NAME)
}

/// Delete `dir` and everything in it, trying up to `tries` times, `wait`
/// apart, while files are held. Refuses any folder that is not the app's own
/// ([`is_app_dir`]).
pub fn remove_app_dir(dir: &Path, tries: u32, wait: Duration) -> Result<Removed, CleanupError> {
    if !is_app_dir(dir) {
        return Err(CleanupError::NotOurs);
    }
    let mut last = None;
    for i in 0..tries.max(1) {
        if i > 0 {
            std::thread::sleep(wait);
        }
        match fs::symlink_metadata(dir) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(if i == 0 { Removed::Absent } else { Removed::Gone });
            }
            Err(e) => last = Some(e),
            Ok(_) => match fs::remove_dir_all(dir) {
                Ok(()) => return Ok(Removed::Gone),
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Removed::Gone),
                Err(e) => last = Some(e),
            },
        }
    }
    Err(CleanupError::Io(last.unwrap_or_else(|| io::Error::other("not removed"))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A fresh parent folder under the system temp dir, removed on drop.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static N: AtomicU32 = AtomicU32::new(0);
            let p = std::env::temp_dir().join(format!("asop-cleanup-test-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn removes_the_app_folder_with_everything_in_it() {
        let t = TempDir::new();
        let app = t.0.join(APP_DIR_NAME);
        fs::create_dir_all(app.join("EBWebView").join("Default").join("Cache")).unwrap();
        fs::write(app.join("settings.json"), "{}").unwrap();
        fs::write(app.join("EBWebView").join("Default").join("Cache").join("data_0"), [0u8; 4096]).unwrap();
        fs::write(t.0.join("neighbour.txt"), "keep").unwrap();
        assert_eq!(remove_app_dir(&app, 1, Duration::ZERO).unwrap(), Removed::Gone);
        assert!(!app.exists());
        assert_eq!(fs::read_to_string(t.0.join("neighbour.txt")).unwrap(), "keep", "a neighbour was touched");
        assert_eq!(remove_app_dir(&app, 1, Duration::ZERO).unwrap(), Removed::Absent);
    }

    #[test]
    fn refuses_any_other_folder_and_touches_nothing() {
        let t = TempDir::new();
        let other = t.0.join("com.asop.player.old");
        fs::create_dir_all(&other).unwrap();
        fs::write(t.0.join("file"), "keep").unwrap();
        let root = if cfg!(windows) { PathBuf::from("C:\\") } else { PathBuf::from("/") };
        for bad in [
            other.clone(),
            t.0.clone(),
            PathBuf::from(APP_DIR_NAME),            // relative
            PathBuf::from("..").join(APP_DIR_NAME), // relative
            root.clone(),
            PathBuf::new(),
            t.0.join(APP_DIR_NAME).join(".."), // ends in "..", not our name
        ] {
            assert!(matches!(remove_app_dir(&bad, 1, Duration::ZERO), Err(CleanupError::NotOurs)), "{bad:?}");
        }
        assert!(other.is_dir() && t.0.join("file").is_file());
        assert!(is_app_dir(&root.join("x").join(APP_DIR_NAME)));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_named_like_the_app_folder_is_removed_not_followed() {
        let t = TempDir::new();
        let target = t.0.join("elsewhere");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("precious"), "keep").unwrap();
        let link = t.0.join(APP_DIR_NAME);
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert_eq!(remove_app_dir(&link, 1, Duration::ZERO).unwrap(), Removed::Gone);
        assert!(fs::symlink_metadata(&link).is_err(), "link left");
        assert_eq!(fs::read_to_string(target.join("precious")).unwrap(), "keep", "link target was emptied");
    }

    #[test]
    fn folder_name_matches_the_tauri_identifier() {
        let conf: serde_json::Value = serde_json::from_str(include_str!("../../../src-tauri/tauri.conf.json")).unwrap();
        assert_eq!(conf["identifier"], APP_DIR_NAME);
    }
}
