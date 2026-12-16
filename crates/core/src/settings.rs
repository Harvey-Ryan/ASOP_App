//! User settings: one schema-versioned JSON file in a caller-given directory
//! (the app passes `%APPDATA%\<identifier>`).
//!
//! Loading never fails the app:
//! - no file: defaults;
//! - unreadable or corrupt JSON: the file is moved aside to
//!   `settings.json.corrupt` and defaults are used;
//! - a `schema_version` this build does not know (for example written by a
//!   newer build): the file is copied to `settings.json.v<N>.bak`, left in
//!   place, and defaults are used; it is only replaced when the user saves;
//! - a known version with an invalid value (unknown theme): that value falls
//!   back to its default.
//!
//! Saving writes a temporary file and renames it over the old one, so a crash
//! mid-write cannot leave a half-written settings file.
//!
//! No secrets ever go in here; the sign-in token lives in Credential Manager.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Schema version written by this build.
pub const SCHEMA_VERSION: u32 = 1;
/// File name inside the settings directory.
pub const FILE_NAME: &str = "settings.json";
/// Theme ids, matching `ui/src/theme/themes.ts`.
pub const THEMES: [&str; 8] = ["toad", "asop", "drake", "origin", "rsi", "aegis", "anvil", "misc"];
/// Default theme: Toad Uplink.
pub const DEFAULT_THEME: &str = "toad";

/// Version 1 of the settings schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Schema version of this document.
    pub schema_version: u32,
    /// Selected UI theme id (one of [`THEMES`]).
    pub theme: String,
    /// Manual Star Citizen install folder (the one holding `LIVE`, `PTU`,
    /// ...), or `None` to find it. Absolute, at most [`MAX_GAME_PATH`]
    /// characters. Added in schema 1 with a default, so older files load.
    pub game_path: Option<String>,
    /// Never show this player as in game on ASOP (default off).
    pub show_as_offline: bool,
}

/// Longest accepted [`Settings::game_path`].
pub const MAX_GAME_PATH: usize = 1024;

impl Default for Settings {
    fn default() -> Self {
        Self { schema_version: SCHEMA_VERSION, theme: DEFAULT_THEME.to_owned(), game_path: None, show_as_offline: false }
    }
}

/// Whether a manual game path is acceptable: absolute, no NUL, not too long.
pub fn game_path_ok(p: &str) -> bool {
    !p.is_empty() && p.chars().count() <= MAX_GAME_PATH && !p.contains('\0') && Path::new(p).is_absolute()
}

impl Settings {
    /// Set the theme. Unknown ids are refused and leave the setting unchanged.
    pub fn set_theme(&mut self, id: &str) -> Result<(), SettingsError> {
        if !THEMES.contains(&id) {
            return Err(SettingsError::UnknownTheme(id.to_owned()));
        }
        self.theme = id.to_owned();
        Ok(())
    }

    /// Set or clear the manual game path. Bad paths are refused.
    pub fn set_game_path(&mut self, p: Option<&str>) -> Result<(), SettingsError> {
        match p {
            Some(p) if !game_path_ok(p) => Err(SettingsError::BadGamePath),
            _ => {
                self.game_path = p.map(str::to_owned);
                Ok(())
            }
        }
    }
}

/// What happened while loading, beyond a clean read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recovery {
    /// No settings file yet.
    Missing,
    /// File was unreadable or not valid JSON for the schema; moved aside.
    Corrupt,
    /// File had a schema version this build does not understand; backed up.
    UnknownVersion(u64),
    /// File was valid but some values were invalid and were reset.
    ValuesReset,
}

/// Errors from saving or changing settings.
#[derive(Debug)]
pub enum SettingsError {
    /// File system error.
    Io(io::Error),
    /// Theme id is not one of [`THEMES`].
    UnknownTheme(String),
    /// Game path is not an absolute path of sane length.
    BadGamePath,
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "settings I/O error: {e}"),
            Self::UnknownTheme(t) => write!(f, "unknown theme '{t}'"),
            Self::BadGamePath => f.write_str("game folder must be a full path"),
        }
    }
}

impl std::error::Error for SettingsError {}

impl From<io::Error> for SettingsError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Reads and writes `settings.json` in one directory.
#[derive(Debug, Clone)]
pub struct SettingsStore {
    dir: PathBuf,
}

impl SettingsStore {
    /// A store for `dir`. Touches nothing on disk until load or save.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// Full path of the settings file.
    pub fn path(&self) -> PathBuf {
        self.dir.join(FILE_NAME)
    }

    fn sibling(&self, suffix: &str) -> PathBuf {
        self.dir.join(format!("{FILE_NAME}{suffix}"))
    }

    /// Load settings. Always returns usable settings, plus what was recovered.
    pub fn load(&self) -> (Settings, Option<Recovery>) {
        let path = self.path();
        let text = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return (Settings::default(), Some(Recovery::Missing)),
            Err(_) => return self.quarantine(&path),
        };
        let value: serde_json::Value = match serde_json::from_slice(&text) {
            Ok(v @ serde_json::Value::Object(_)) => v,
            _ => return self.quarantine(&path),
        };
        let version = value.get("schema_version").and_then(|v| v.as_u64());
        if version != Some(u64::from(SCHEMA_VERSION)) {
            // Older-without-version, newer, or nonsense: keep a copy, use defaults.
            let v = version.unwrap_or(0);
            let _ = fs::copy(&path, self.sibling(&format!(".v{v}.bak")));
            return (Settings::default(), Some(Recovery::UnknownVersion(v)));
        }
        let mut s: Settings = match serde_json::from_value(value) {
            Ok(s) => s,
            Err(_) => return self.quarantine(&path),
        };
        let mut reset = false;
        if !THEMES.contains(&s.theme.as_str()) {
            s.theme = DEFAULT_THEME.to_owned();
            reset = true;
        }
        if s.game_path.as_deref().is_some_and(|p| !game_path_ok(p)) {
            s.game_path = None;
            reset = true;
        }
        (s, reset.then_some(Recovery::ValuesReset))
    }

    fn quarantine(&self, path: &Path) -> (Settings, Option<Recovery>) {
        let _ = fs::rename(path, self.sibling(".corrupt"));
        (Settings::default(), Some(Recovery::Corrupt))
    }

    /// Save settings atomically (write temp file, then rename over).
    pub fn save(&self, settings: &Settings) -> Result<(), SettingsError> {
        if !THEMES.contains(&settings.theme.as_str()) {
            return Err(SettingsError::UnknownTheme(settings.theme.clone()));
        }
        if settings.game_path.as_deref().is_some_and(|p| !game_path_ok(p)) {
            return Err(SettingsError::BadGamePath);
        }
        fs::create_dir_all(&self.dir)?;
        let mut doc = settings.clone();
        doc.schema_version = SCHEMA_VERSION;
        let json = serde_json::to_vec_pretty(&doc).map_err(io::Error::other)?;
        let tmp = self.sibling(".tmp");
        {
            let mut f = fs::File::create(&tmp)?;
            f.write_all(&json)?;
            f.sync_all()?;
        }
        fs::rename(&tmp, self.path())?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A fresh, empty directory under the system temp dir, removed on drop.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static N: AtomicU32 = AtomicU32::new(0);
            let p = std::env::temp_dir().join(format!(
                "asop-core-test-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::SeqCst)
            ));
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

    fn store() -> (TempDir, SettingsStore) {
        let d = TempDir::new();
        let s = SettingsStore::new(&d.0);
        (d, s)
    }

    #[test]
    fn defaults() {
        let s = Settings::default();
        assert_eq!(s.schema_version, SCHEMA_VERSION);
        assert_eq!(s.theme, "toad");
        let (_d, st) = store();
        let (loaded, rec) = st.load();
        assert_eq!(loaded, Settings::default());
        assert_eq!(rec, Some(Recovery::Missing));
        assert!(!st.path().exists(), "load must not create the file");
    }

    #[test]
    fn round_trip_every_theme() {
        let (_d, st) = store();
        for t in THEMES {
            let mut s = Settings::default();
            s.set_theme(t).unwrap();
            st.save(&s).unwrap();
            assert_eq!(st.load(), (s, None));
        }
        assert!(!st.sibling(".tmp").exists(), "temp file left behind");
        let text = fs::read_to_string(st.path()).unwrap();
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["schema_version"], 1);
        assert_eq!(v["theme"], "misc");
    }

    #[test]
    fn save_creates_missing_directory() {
        let d = TempDir::new();
        let st = SettingsStore::new(d.0.join("nested").join("dir"));
        st.save(&Settings::default()).unwrap();
        assert_eq!(st.load(), (Settings::default(), None));
    }

    #[test]
    fn unknown_theme_is_refused() {
        let mut s = Settings::default();
        assert!(matches!(s.set_theme("hotpink"), Err(SettingsError::UnknownTheme(_))));
        assert_eq!(s.theme, "toad");
        let (_d, st) = store();
        let bad = Settings { theme: "../../evil".into(), ..Settings::default() };
        assert!(matches!(st.save(&bad), Err(SettingsError::UnknownTheme(_))));
        assert!(!st.path().exists());
    }

    #[test]
    fn corrupt_file_is_moved_aside_and_defaults_used() {
        for junk in [
            &b"{ not json"[..],
            b"",
            b"\xff\xfe\x00garbage",
            b"[1,2,3]",
            b"\"just a string\"",
            b"{\"schema_version\":1,\"theme\":42}",
        ] {
            let (_d, st) = store();
            fs::write(st.path(), junk).unwrap();
            let (s, rec) = st.load();
            assert_eq!(s, Settings::default(), "{junk:?}");
            assert_eq!(rec, Some(Recovery::Corrupt), "{junk:?}");
            assert!(!st.path().exists());
            assert_eq!(fs::read(st.sibling(".corrupt")).unwrap(), junk);
            // And the app can carry on saving.
            st.save(&Settings::default()).unwrap();
            assert_eq!(st.load(), (Settings::default(), None));
        }
    }

    #[test]
    fn unknown_version_is_backed_up_not_lost() {
        for (doc, v) in [
            (r#"{"schema_version":99,"theme":"rsi","future":true}"#, 99),
            (r#"{"schema_version":0,"theme":"rsi"}"#, 0),
            (r#"{"theme":"rsi"}"#, 0),
            (r#"{"schema_version":"1","theme":"rsi"}"#, 0),
        ] {
            let (_d, st) = store();
            fs::write(st.path(), doc).unwrap();
            let (s, rec) = st.load();
            assert_eq!(s, Settings::default(), "{doc}");
            assert_eq!(rec, Some(Recovery::UnknownVersion(v)), "{doc}");
            // Original left in place and copied aside.
            assert_eq!(fs::read_to_string(st.path()).unwrap(), doc);
            assert_eq!(fs::read_to_string(st.sibling(&format!(".v{v}.bak"))).unwrap(), doc);
        }
    }

    #[test]
    fn invalid_values_reset_and_unknown_fields_ignored() {
        let (_d, st) = store();
        fs::write(st.path(), r#"{"schema_version":1,"theme":"hotpink"}"#).unwrap();
        assert_eq!(st.load(), (Settings::default(), Some(Recovery::ValuesReset)));

        fs::write(st.path(), r#"{"schema_version":1,"theme":"aegis","extra":[1]}"#).unwrap();
        let (s, rec) = st.load();
        assert_eq!(s.theme, "aegis");
        assert_eq!(rec, None);

        // Missing fields take defaults.
        fs::write(st.path(), r#"{"schema_version":1}"#).unwrap();
        assert_eq!(st.load(), (Settings::default(), None));
    }

    #[test]
    fn game_path_and_show_as_offline() {
        let (_d, st) = store();
        // Older files (no new fields) load with defaults.
        fs::write(st.path(), r#"{"schema_version":1,"theme":"rsi"}"#).unwrap();
        let (s, rec) = st.load();
        assert_eq!((s.game_path.clone(), s.show_as_offline, rec), (None, false, None));
        // Round trip.
        let abs = std::env::temp_dir().join("Games").join("StarCitizen");
        let mut s = Settings::default();
        s.set_game_path(Some(abs.to_str().unwrap())).unwrap();
        s.show_as_offline = true;
        st.save(&s).unwrap();
        assert_eq!(st.load(), (s.clone(), None));
        // Bad paths refused, and reset on load.
        for bad in ["", "relative\\path", "a\0b", &"x".repeat(MAX_GAME_PATH + 1)] {
            assert!(matches!(s.clone().set_game_path(Some(bad)), Err(SettingsError::BadGamePath)), "{bad:?}");
            let doc = serde_json::json!({"schema_version":1,"theme":"rsi","game_path":bad,"show_as_offline":true});
            fs::write(st.path(), doc.to_string()).unwrap();
            let (l, rec) = st.load();
            assert_eq!((l.game_path, l.show_as_offline, rec), (None, true, Some(Recovery::ValuesReset)));
            let raw = Settings { game_path: Some(bad.to_owned()), ..Settings::default() };
            assert!(matches!(st.save(&raw), Err(SettingsError::BadGamePath)));
        }
        let mut c = Settings::default();
        c.set_game_path(None).unwrap();
        assert_eq!(c.game_path, None);
    }

    #[test]
    fn themes_match_the_ui_theme_list() {
        let ts = include_str!("../../../ui/src/theme/themes.ts");
        for t in THEMES {
            assert!(ts.contains(&format!("id: \"{t}\"")), "{t} missing from themes.ts");
        }
        assert_eq!(ts.matches("{ id: \"").count(), THEMES.len());
        assert!(ts.contains("DEFAULT_THEME: ThemeId = \"toad\""));
    }
}
