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

use crate::hotkeys::{Binding, BindingError, HotkeyAction};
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
    /// The ASOP server the main window shows (a plain id, see
    /// [`plain_id`]), or `None` for "the first one". Added in schema 1 with a
    /// default, so older files load.
    pub selected_guild: Option<String>,
    /// Which areas may alert (toasts, banner). Areas themselves are always
    /// on while signed in; this only says whether they alert. Added in
    /// schema 1 with defaults, so older files load.
    pub alerts: Alerts,
    /// The in-game overlay: on/off, where and how big, how opaque. Added in
    /// schema 1 with defaults (on, top-centre banner on the primary
    /// monitor), so older files load.
    pub overlay: OverlaySettings,
    /// The in-game hotkeys (drawer, SOS). Added in schema 1 with defaults
    /// (`Ctrl+Shift+O`, `Ctrl+Shift+S`), so older files load.
    pub hotkeys: HotkeySettings,
    /// The mining signature reader (Phase 2c): off by default, no area.
    /// Added in schema 1 with defaults, so older files load.
    pub mining: MiningSettings,
}

/// The mining signature reader's switch and the screen area it reads.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MiningSettings {
    /// Read the area while the game runs (default off).
    pub enabled: bool,
    /// The area (physical pixels of one monitor), or `None` until picked.
    pub region: Option<crate::mining::Region>,
}

impl MiningSettings {
    /// The area, if any, is in range.
    pub fn is_valid(&self) -> bool {
        self.region.is_none_or(|r| r.is_valid())
    }
}

/// The in-game hotkeys, as canonical binding text (`Ctrl+Shift+O`, see
/// [`crate::hotkeys::Binding`]). Each must parse and the two must differ.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct HotkeySettings {
    /// Open or close the overlay drawer.
    pub drawer: String,
    /// Arm, then send, an SOS.
    pub sos: String,
    /// Switch the mining reader on or off (Phase 2c).
    pub mining: String,
}

impl Default for HotkeySettings {
    fn default() -> Self {
        Self { drawer: crate::hotkeys::DEFAULT_DRAWER.to_owned(), sos: crate::hotkeys::DEFAULT_SOS.to_owned(), mining: crate::mining::DEFAULT_HOTKEY.to_owned() }
    }
}

impl HotkeySettings {
    /// Every binding parses and no two are the same.
    pub fn is_valid(&self) -> bool {
        match (Binding::parse(&self.drawer), Binding::parse(&self.sos), Binding::parse(&self.mining)) {
            (Ok(d), Ok(s), Ok(m)) => d != s && d != m && s != m,
            _ => false,
        }
    }

    /// The binding text for a bindable action (`Close` has none).
    pub fn get(&self, a: HotkeyAction) -> Option<&str> {
        match a {
            HotkeyAction::Drawer => Some(&self.drawer),
            HotkeyAction::Sos => Some(&self.sos),
            HotkeyAction::Mining => Some(&self.mining),
            HotkeyAction::Close => None,
        }
    }

    /// The parsed binding for a bindable action.
    pub fn binding(&self, a: HotkeyAction) -> Option<Binding> {
        self.get(a).and_then(|s| Binding::parse(s).ok())
    }

    /// Load-time repair: canonical text, an unreadable binding back to its
    /// default, both back to defaults if they are the same. True if a value
    /// was reset (canonicalising alone is not a reset).
    fn repair(&mut self) -> bool {
        let d = Self::default();
        let mut reset = false;
        for (slot, def) in [(&mut self.drawer, d.drawer.clone()), (&mut self.sos, d.sos.clone()), (&mut self.mining, d.mining.clone())] {
            match crate::hotkeys::canonical(slot) {
                Some(c) => *slot = c,
                None => {
                    *slot = def;
                    reset = true;
                }
            }
        }
        if !self.is_valid() {
            *self = d;
            reset = true;
        }
        reset
    }
}

/// Narrowest / widest overlay, in logical pixels (before clamping to the monitor).
pub const OVERLAY_WIDTH: (u32, u32) = (240, 3840);
/// Lowest / tallest overlay, in logical pixels (before clamping to the monitor).
pub const OVERLAY_HEIGHT: (u32, u32) = (60, 2160);
/// Lowest / highest overlay opacity, in per cent (never invisible).
pub const OVERLAY_OPACITY: (u8, u8) = (30, 100);
/// Furthest an overlay offset may be from its monitor's corner, in logical pixels.
pub const OVERLAY_OFFSET_MAX: i32 = 16_384;
/// Highest monitor index accepted (Windows has no more than this many).
pub const OVERLAY_MONITOR_MAX: u32 = 15;

/// The in-game overlay's switch and layout. Sizes and offsets are logical
/// pixels (scaled by the monitor's DPI); the window is always clamped onto
/// its monitor ([`crate::overlay::place`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct OverlaySettings {
    /// Show the overlay while the game runs (default on).
    pub enabled: bool,
    /// Monitor index in Windows' list, or `None` for the primary monitor.
    pub monitor: Option<u32>,
    /// Offset of the left edge from the monitor's left edge, or `None` to
    /// centre it horizontally.
    pub x: Option<i32>,
    /// Offset of the top edge from the monitor's top edge.
    pub y: i32,
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
    /// Opacity of the banner, per cent ([`OVERLAY_OPACITY`]).
    pub opacity: u8,
}

impl Default for OverlaySettings {
    fn default() -> Self {
        Self { enabled: true, monitor: None, x: None, y: 24, width: 560, height: 180, opacity: 90 }
    }
}

impl OverlaySettings {
    /// Whether every value is in range.
    pub fn is_valid(&self) -> bool {
        let off = -OVERLAY_OFFSET_MAX..=OVERLAY_OFFSET_MAX;
        self.monitor.is_none_or(|m| m <= OVERLAY_MONITOR_MAX)
            && self.x.is_none_or(|x| off.contains(&x))
            && off.contains(&self.y)
            && (OVERLAY_WIDTH.0..=OVERLAY_WIDTH.1).contains(&self.width)
            && (OVERLAY_HEIGHT.0..=OVERLAY_HEIGHT.1).contains(&self.height)
            && (OVERLAY_OPACITY.0..=OVERLAY_OPACITY.1).contains(&self.opacity)
    }
}

/// The ASOP areas, each with its own alert switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Area {
    /// Events and sign-ups.
    Events,
    /// Crew Board jobs.
    Jobs,
    /// Market trades.
    Market,
    /// Loot sessions and picks.
    Loot,
    /// Org notices.
    Notices,
    /// SOS help calls from org mates, and "on my way" to the player's own
    /// call. On by default and independent of every other switch.
    Sos,
    /// Party invites, join requests and party notes.
    Party,
    /// SOS calls from allied servers. Stored now; takes effect once ASOP
    /// shows allies' calls (a server-side change: ASOP decides who sees a
    /// call, the app only filters what it is given).
    Allies,
}

impl Area {
    /// Every area, in the order the UI lists them.
    pub const ALL: [Area; 8] = [
        Area::Events,
        Area::Jobs,
        Area::Market,
        Area::Loot,
        Area::Notices,
        Area::Sos,
        Area::Party,
        Area::Allies,
    ];

    /// The wire name (`"events"`, ...).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Events => "events",
            Self::Jobs => "jobs",
            Self::Market => "market",
            Self::Loot => "loot",
            Self::Notices => "notices",
            Self::Sos => "sos",
            Self::Party => "party",
            Self::Allies => "allies",
        }
    }

    /// Parse a wire name; anything else is `None`.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.as_str() == s)
    }
}

/// Per-area alert switches. Defaults (product spec): events, org notices,
/// SOS, party and allies' SOS on, the rest off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Alerts {
    /// Events and sign-ups.
    pub events: bool,
    /// Crew Board jobs.
    pub jobs: bool,
    /// Market trades.
    pub market: bool,
    /// Loot.
    pub loot: bool,
    /// Org notices.
    pub notices: bool,
    /// SOS calls (on by default; works with every other switch off).
    pub sos: bool,
    /// Party invites and requests.
    pub party: bool,
    /// SOS calls from allied servers (takes effect once ASOP supports it).
    pub allies: bool,
}

impl Default for Alerts {
    fn default() -> Self {
        Self { events: true, jobs: false, market: false, loot: false, notices: true, sos: true, party: true, allies: true }
    }
}

impl Alerts {
    /// The switch for `area`.
    pub fn get(&self, area: Area) -> bool {
        match area {
            Area::Events => self.events,
            Area::Jobs => self.jobs,
            Area::Market => self.market,
            Area::Loot => self.loot,
            Area::Notices => self.notices,
            Area::Sos => self.sos,
            Area::Party => self.party,
            Area::Allies => self.allies,
        }
    }

    /// Set the switch for `area`.
    pub fn set(&mut self, area: Area, on: bool) {
        let slot = match area {
            Area::Events => &mut self.events,
            Area::Jobs => &mut self.jobs,
            Area::Market => &mut self.market,
            Area::Loot => &mut self.loot,
            Area::Notices => &mut self.notices,
            Area::Sos => &mut self.sos,
            Area::Party => &mut self.party,
            Area::Allies => &mut self.allies,
        };
        *slot = on;
    }
}

/// Whether `s` is a plain ASOP id (`[A-Za-z0-9_-]`, 1-64 characters): the
/// only ids the app accepts from the UI or stores.
pub fn plain_id(s: &str) -> bool {
    (1..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Longest accepted [`Settings::game_path`].
pub const MAX_GAME_PATH: usize = 1024;

impl Default for Settings {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            theme: DEFAULT_THEME.to_owned(),
            game_path: None,
            show_as_offline: false,
            selected_guild: None,
            alerts: Alerts::default(),
            overlay: OverlaySettings::default(),
            hotkeys: HotkeySettings::default(),
            mining: MiningSettings::default(),
        }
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

    /// Select an ASOP server (or clear the choice). Ids that are not plain
    /// are refused and leave the setting unchanged.
    pub fn set_selected_guild(&mut self, id: Option<&str>) -> Result<(), SettingsError> {
        match id {
            Some(g) if !plain_id(g) => Err(SettingsError::BadId),
            _ => {
                self.selected_guild = id.map(str::to_owned);
                Ok(())
            }
        }
    }

    /// Set the overlay's switch and layout. Out-of-range values are refused
    /// and leave the setting unchanged.
    pub fn set_overlay(&mut self, o: OverlaySettings) -> Result<(), SettingsError> {
        if !o.is_valid() {
            return Err(SettingsError::BadOverlay);
        }
        self.overlay = o;
        Ok(())
    }

    /// Switch the mining reader on or off.
    pub fn set_mining_enabled(&mut self, on: bool) {
        self.mining.enabled = on;
    }

    /// Set (or forget, `None`) the mining reader's area. Out of range is refused.
    pub fn set_mining_region(&mut self, r: Option<crate::mining::Region>) -> Result<(), SettingsError> {
        let next = MiningSettings { region: r, ..self.mining };
        if !next.is_valid() {
            return Err(SettingsError::BadRegion);
        }
        self.mining = next;
        Ok(())
    }

    /// Set one hotkey (`Drawer`, `Sos` or `Mining`). Refused if it does not
    /// parse, or is another one's binding; stored as canonical text.
    pub fn set_hotkey(&mut self, a: HotkeyAction, text: &str) -> Result<Binding, SettingsError> {
        let b = Binding::parse(text).map_err(SettingsError::BadHotkey)?;
        let mut next = self.hotkeys.clone();
        match a {
            HotkeyAction::Drawer => next.drawer = b.to_string(),
            HotkeyAction::Sos => next.sos = b.to_string(),
            HotkeyAction::Mining => next.mining = b.to_string(),
            HotkeyAction::Close => return Err(SettingsError::BadHotkey(BindingError::Malformed)),
        }
        if !next.is_valid() {
            return Err(SettingsError::SameHotkey);
        }
        self.hotkeys = next;
        Ok(b)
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
    /// A server id is not a plain id.
    BadId,
    /// An overlay value is out of range.
    BadOverlay,
    /// A hotkey binding is not acceptable.
    BadHotkey(BindingError),
    /// Two hotkeys would be the same.
    SameHotkey,
    /// The mining area is out of range.
    BadRegion,
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "settings I/O error: {e}"),
            Self::UnknownTheme(t) => write!(f, "unknown theme '{t}'"),
            Self::BadGamePath => f.write_str("game folder must be a full path"),
            Self::BadId => f.write_str("invalid server id"),
            Self::BadOverlay => f.write_str("overlay value out of range"),
            Self::BadHotkey(e) => write!(f, "{e}"),
            Self::SameHotkey => f.write_str("Each hotkey must be different."),
            Self::BadRegion => f.write_str("mining area out of range"),
        }
    }
}

impl std::error::Error for SettingsError {}

impl From<io::Error> for SettingsError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Whether `name` is a copy [`SettingsStore`] leaves beside the file:
/// `settings.json.corrupt`, `settings.json.tmp`, `settings.json.v<N>.bak`.
fn is_leftover(name: &str) -> bool {
    let Some(rest) = name.strip_prefix(FILE_NAME) else { return false };
    match rest {
        ".corrupt" | ".tmp" => true,
        _ => rest
            .strip_prefix(".v")
            .and_then(|r| r.strip_suffix(".bak"))
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())),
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
        if s.selected_guild.as_deref().is_some_and(|g| !plain_id(g)) {
            s.selected_guild = None;
            reset = true;
        }
        if !s.overlay.is_valid() {
            // Keep the switch (a valid bool); the layout goes back to defaults.
            s.overlay = OverlaySettings { enabled: s.overlay.enabled, ..OverlaySettings::default() };
            reset = true;
        }
        if s.hotkeys.repair() {
            reset = true;
        }
        if !s.mining.is_valid() {
            // Keep the switch; a bad area is forgotten (picked again).
            s.mining.region = None;
            reset = true;
        }
        (s, reset.then_some(Recovery::ValuesReset))
    }

    fn quarantine(&self, path: &Path) -> (Settings, Option<Recovery>) {
        let _ = fs::rename(path, self.sibling(".corrupt"));
        (Settings::default(), Some(Recovery::Corrupt))
    }

    /// Reset to defaults (Settings -> Reset to defaults): saves
    /// [`Settings::default`] and removes the copies loading may have left
    /// beside the file (`.corrupt`, `.v<N>.bak`, `.tmp`). Touches nothing else
    /// in the directory. The sign-in is not a setting and is kept.
    pub fn reset(&self) -> Result<Settings, SettingsError> {
        if let Ok(entries) = fs::read_dir(&self.dir) {
            for e in entries.flatten() {
                let name = e.file_name();
                let Some(name) = name.to_str() else { continue };
                if is_leftover(name) && e.file_type().is_ok_and(|t| t.is_file()) {
                    let _ = fs::remove_file(e.path());
                }
            }
        }
        let fresh = Settings::default();
        self.save(&fresh)?;
        Ok(fresh)
    }

    /// Save settings atomically (write temp file, then rename over).
    pub fn save(&self, settings: &Settings) -> Result<(), SettingsError> {
        if !THEMES.contains(&settings.theme.as_str()) {
            return Err(SettingsError::UnknownTheme(settings.theme.clone()));
        }
        if settings.game_path.as_deref().is_some_and(|p| !game_path_ok(p)) {
            return Err(SettingsError::BadGamePath);
        }
        if settings.selected_guild.as_deref().is_some_and(|g| !plain_id(g)) {
            return Err(SettingsError::BadId);
        }
        if !settings.overlay.is_valid() {
            return Err(SettingsError::BadOverlay);
        }
        if !settings.hotkeys.is_valid() {
            return Err(SettingsError::SameHotkey);
        }
        if !settings.mining.is_valid() {
            return Err(SettingsError::BadRegion);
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
    fn selected_guild_and_alert_switches() {
        let (_d, st) = store();
        // Older files (no new fields) load with the spec's defaults.
        fs::write(st.path(), r#"{"schema_version":1,"theme":"rsi"}"#).unwrap();
        let (s, rec) = st.load();
        assert_eq!(rec, None);
        assert_eq!(s.selected_guild, None);
        let on: Vec<Area> = Area::ALL.into_iter().filter(|a| s.alerts.get(*a)).collect();
        assert_eq!(
            on,
            [Area::Events, Area::Notices, Area::Sos, Area::Party, Area::Allies],
            "defaults: events, org notices, SOS, party and allies' SOS on, the rest off"
        );
        // A file from before the Roles switch was removed still loads; the
        // old key is dropped on the next save.
        fs::write(st.path(), r#"{"schema_version":1,"alerts":{"roles":true,"loot":true}}"#).unwrap();
        let (s, rec) = st.load();
        assert_eq!(rec, None);
        assert!(s.alerts.loot && s.alerts.events);
        // A partial alerts object keeps defaults for the missing areas.
        fs::write(st.path(), r#"{"schema_version":1,"alerts":{"loot":true,"events":false}}"#).unwrap();
        let (s, _) = st.load();
        assert!(s.alerts.loot && !s.alerts.events && s.alerts.notices && !s.alerts.jobs);
        assert!(s.alerts.sos && s.alerts.party && s.alerts.allies, "SOS defaults on in a file written before it existed");
        // Round trip every switch.
        let mut s = Settings::default();
        s.set_selected_guild(Some("1100000000000000919")).unwrap();
        for a in Area::ALL {
            s.alerts.set(a, !s.alerts.get(a));
        }
        st.save(&s).unwrap();
        assert_eq!(st.load(), (s.clone(), None));
        let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(st.path()).unwrap()).unwrap();
        assert_eq!(v["alerts"], serde_json::json!({"events":false,"jobs":true,"market":true,"loot":true,"notices":false,"sos":false,"party":false,"allies":false}));
        // Bad ids refused, and reset on load.
        for bad in ["", "../x", "a/b", "a b", "a%2f", &"a".repeat(65)] {
            assert!(matches!(s.clone().set_selected_guild(Some(bad)), Err(SettingsError::BadId)), "{bad:?}");
            let doc = serde_json::json!({"schema_version":1,"selected_guild":bad});
            fs::write(st.path(), doc.to_string()).unwrap();
            assert_eq!(st.load(), (Settings::default(), Some(Recovery::ValuesReset)), "{bad:?}");
            let raw = Settings { selected_guild: Some(bad.to_owned()), ..Settings::default() };
            assert!(matches!(st.save(&raw), Err(SettingsError::BadId)));
        }
        s.set_selected_guild(None).unwrap();
        assert_eq!(s.selected_guild, None);
        // Area names.
        for a in Area::ALL {
            assert_eq!(Area::parse(a.as_str()), Some(a));
            assert_eq!(serde_json::to_value(a).unwrap(), a.as_str());
        }
        for bad in ["", "Events", "SOS", "events ", "all", "ally"] {
            assert_eq!(Area::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn overlay_defaults_migration_and_ranges() {
        let (_d, st) = store();
        // Older files (no overlay block) load with it on, top-centre, primary monitor.
        fs::write(st.path(), r#"{"schema_version":1,"theme":"rsi"}"#).unwrap();
        let (s, rec) = st.load();
        assert_eq!(rec, None);
        assert_eq!(s.overlay, OverlaySettings::default());
        assert_eq!(
            (s.overlay.enabled, s.overlay.monitor, s.overlay.x, s.overlay.y, s.overlay.opacity),
            (true, None, None, 24, 90),
            "on, primary monitor, centred, near the top"
        );
        // A partial block keeps defaults for the rest (the CI's "overlay off" file).
        fs::write(st.path(), r#"{"schema_version":1,"overlay":{"enabled":false}}"#).unwrap();
        let (s, rec) = st.load();
        assert_eq!(rec, None);
        assert_eq!(s.overlay, OverlaySettings { enabled: false, ..OverlaySettings::default() });
        // Round trip, camelCase on disk.
        let mut s = Settings::default();
        let o = OverlaySettings { enabled: false, monitor: Some(1), x: Some(-40), y: 300, width: 800, height: 240, opacity: 55 };
        s.set_overlay(o).unwrap();
        st.save(&s).unwrap();
        assert_eq!(st.load(), (s.clone(), None));
        let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(st.path()).unwrap()).unwrap();
        assert_eq!(v["overlay"], serde_json::json!({"enabled":false,"monitor":1,"x":-40,"y":300,"width":800,"height":240,"opacity":55}));
        // Out of range: refused by set and save; on load the layout resets, the switch stays.
        let d = OverlaySettings::default();
        let bad = [
            OverlaySettings { width: OVERLAY_WIDTH.0 - 1, ..d },
            OverlaySettings { width: OVERLAY_WIDTH.1 + 1, ..d },
            OverlaySettings { height: OVERLAY_HEIGHT.0 - 1, ..d },
            OverlaySettings { height: OVERLAY_HEIGHT.1 + 1, ..d },
            OverlaySettings { opacity: OVERLAY_OPACITY.0 - 1, ..d },
            OverlaySettings { opacity: 101, ..d },
            OverlaySettings { monitor: Some(OVERLAY_MONITOR_MAX + 1), ..d },
            OverlaySettings { x: Some(OVERLAY_OFFSET_MAX + 1), ..d },
            OverlaySettings { y: -OVERLAY_OFFSET_MAX - 1, ..d },
        ];
        for b in bad {
            let mut c = s.clone();
            assert!(matches!(c.set_overlay(b), Err(SettingsError::BadOverlay)), "{b:?}");
            assert_eq!(c, s, "unchanged");
            assert!(matches!(st.save(&Settings { overlay: b, ..Settings::default() }), Err(SettingsError::BadOverlay)));
            let doc = serde_json::json!({"schema_version":1,"overlay":serde_json::to_value(OverlaySettings { enabled: false, ..b }).unwrap()});
            fs::write(st.path(), doc.to_string()).unwrap();
            let (l, rec) = st.load();
            assert_eq!(rec, Some(Recovery::ValuesReset), "{b:?}");
            assert_eq!(l.overlay, OverlaySettings { enabled: false, ..d });
        }
        // Wrong types are corrupt, like any other field.
        fs::write(st.path(), r#"{"schema_version":1,"overlay":{"opacity":"x"}}"#).unwrap();
        assert_eq!(st.load(), (Settings::default(), Some(Recovery::Corrupt)));
        for edge in [
            OverlaySettings { width: OVERLAY_WIDTH.0, height: OVERLAY_HEIGHT.1, opacity: OVERLAY_OPACITY.0, ..d },
            OverlaySettings { width: OVERLAY_WIDTH.1, height: OVERLAY_HEIGHT.0, opacity: 100, monitor: Some(OVERLAY_MONITOR_MAX), x: Some(-OVERLAY_OFFSET_MAX), y: OVERLAY_OFFSET_MAX, ..d },
        ] {
            assert!(edge.is_valid(), "{edge:?}");
        }
    }

    #[test]
    fn hotkeys_defaults_migration_and_rules() {
        let (_d, st) = store();
        // Older files (no hotkeys block) load with the defaults.
        fs::write(st.path(), r#"{"schema_version":1,"theme":"rsi"}"#).unwrap();
        let (s, rec) = st.load();
        assert_eq!(rec, None);
        assert_eq!((s.hotkeys.drawer.as_str(), s.hotkeys.sos.as_str()), ("Ctrl+Shift+O", "Ctrl+Shift+S"));
        // A partial block keeps the default for the other one; text is made canonical quietly.
        fs::write(st.path(), r#"{"schema_version":1,"hotkeys":{"sos":"alt + f9"}}"#).unwrap();
        let (s, rec) = st.load();
        assert_eq!(rec, None);
        assert_eq!((s.hotkeys.drawer.as_str(), s.hotkeys.sos.as_str()), ("Ctrl+Shift+O", "Alt+F9"));
        // Set, round trip, camelCase on disk.
        let mut s = Settings::default();
        assert_eq!(s.set_hotkey(HotkeyAction::Drawer, "shift+ctrl+d").unwrap().to_string(), "Ctrl+Shift+D");
        s.set_hotkey(HotkeyAction::Sos, "Ctrl+Alt+F12").unwrap();
        st.save(&s).unwrap();
        assert_eq!(st.load(), (s.clone(), None));
        let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(st.path()).unwrap()).unwrap();
        assert_eq!(v["hotkeys"], serde_json::json!({"drawer":"Ctrl+Shift+D","sos":"Ctrl+Alt+F12","mining":"Ctrl+Shift+M"}));
        // The mining key (Phase 2c) follows the same rules: never another key's binding.
        let mut m = s.clone();
        assert!(matches!(m.set_hotkey(HotkeyAction::Mining, "ctrl+shift+d"), Err(SettingsError::SameHotkey)));
        assert_eq!(m.set_hotkey(HotkeyAction::Mining, "Alt+F7").unwrap().to_string(), "Alt+F7");
        fs::write(st.path(), r#"{"schema_version":1,"hotkeys":{"drawer":"Ctrl+Shift+M","mining":"Ctrl+Shift+M"}}"#).unwrap();
        let (l, rec) = st.load();
        assert_eq!(rec, Some(Recovery::ValuesReset));
        assert_eq!(l.hotkeys, HotkeySettings::default());
        // Refused: unparsable, Shift-only letters, the other's binding, Escape's slot; unchanged after.
        for (a, bad) in [(HotkeyAction::Drawer, "O"), (HotkeyAction::Sos, "Shift+S"), (HotkeyAction::Sos, "Ctrl+Shift+D"), (HotkeyAction::Drawer, "ctrl+alt+F12"), (HotkeyAction::Close, "Ctrl+X")] {
            let mut c = s.clone();
            assert!(c.set_hotkey(a, bad).is_err(), "{bad}");
            assert_eq!(c, s, "unchanged after {bad}");
        }
        let same = Settings { hotkeys: HotkeySettings { drawer: "Ctrl+K".into(), sos: "ctrl+k".into(), mining: "Ctrl+Shift+M".into() }, ..Settings::default() };
        assert!(matches!(st.save(&same), Err(SettingsError::SameHotkey)));
        // On load: a bad one goes back to its default, the same pair back to both defaults.
        for (doc, drawer, sos) in [
            (r#"{"schema_version":1,"hotkeys":{"drawer":"Ctrl+Space","sos":"Alt+F9"}}"#, "Ctrl+Shift+O", "Alt+F9"),
            (r#"{"schema_version":1,"hotkeys":{"drawer":"Alt+F9","sos":"Alt+F9"}}"#, "Ctrl+Shift+O", "Ctrl+Shift+S"),
            (r#"{"schema_version":1,"hotkeys":{"drawer":"","sos":"Shift+S"}}"#, "Ctrl+Shift+O", "Ctrl+Shift+S"),
            (r#"{"schema_version":1,"hotkeys":{"drawer":"Ctrl+Shift+S","sos":"x"}}"#, "Ctrl+Shift+O", "Ctrl+Shift+S"),
        ] {
            fs::write(st.path(), doc).unwrap();
            let (l, rec) = st.load();
            assert_eq!(rec, Some(Recovery::ValuesReset), "{doc}");
            assert_eq!((l.hotkeys.drawer.as_str(), l.hotkeys.sos.as_str()), (drawer, sos), "{doc}");
            assert!(l.hotkeys.is_valid());
        }
        // Wrong types are corrupt, like any other field.
        fs::write(st.path(), r#"{"schema_version":1,"hotkeys":{"drawer":5}}"#).unwrap();
        assert_eq!(st.load(), (Settings::default(), Some(Recovery::Corrupt)));
        assert_eq!(HotkeySettings::default().binding(HotkeyAction::Close), None);
        assert_eq!(HotkeySettings::default().binding(HotkeyAction::Sos).map(|b| b.to_string()).as_deref(), Some("Ctrl+Shift+S"));
    }

    #[test]
    fn mining_defaults_migration_and_ranges() {
        use crate::mining::Region;
        let (_d, st) = store();
        // Older files (no mining block) load switched off, with no area.
        fs::write(st.path(), r#"{"schema_version":1,"theme":"rsi"}"#).unwrap();
        let (s, rec) = st.load();
        assert_eq!(rec, None);
        assert_eq!(s.mining, MiningSettings { enabled: false, region: None });
        assert_eq!(s.hotkeys.mining, "Ctrl+Shift+M");
        // Set, round trip, camelCase on disk.
        let mut s = Settings::default();
        s.set_mining_enabled(true);
        let r = Region { monitor: 1, x: 40, y: 400, w: 420, h: 140, origin: None };
        s.set_mining_region(Some(r)).unwrap();
        st.save(&s).unwrap();
        assert_eq!(st.load(), (s.clone(), None));
        let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(st.path()).unwrap()).unwrap();
        assert_eq!(v["mining"], serde_json::json!({"enabled":true,"region":{"monitor":1,"x":40,"y":400,"w":420,"h":140}}));
        // Out of range: refused on set and save, unchanged.
        for bad in [Region { w: 2, ..r }, Region { h: 9000, ..r }, Region { x: -5, ..r }, Region { monitor: 40, ..r }] {
            let mut c = s.clone();
            assert!(matches!(c.set_mining_region(Some(bad)), Err(SettingsError::BadRegion)));
            assert_eq!(c, s);
            let raw = Settings { mining: MiningSettings { enabled: true, region: Some(bad) }, ..Settings::default() };
            assert!(matches!(st.save(&raw), Err(SettingsError::BadRegion)));
        }
        // On load: a bad area is forgotten, the switch kept.
        fs::write(st.path(), r#"{"schema_version":1,"mining":{"enabled":true,"region":{"monitor":0,"x":0,"y":0,"w":1,"h":1}}}"#).unwrap();
        let (l, rec) = st.load();
        assert_eq!(rec, Some(Recovery::ValuesReset));
        assert_eq!(l.mining, MiningSettings { enabled: true, region: None });
        // Wrong types are corrupt.
        fs::write(st.path(), r#"{"schema_version":1,"mining":{"enabled":"yes"}}"#).unwrap();
        assert_eq!(st.load().1, Some(Recovery::Corrupt));
        s.set_mining_region(None).unwrap();
        assert_eq!(s.mining.region, None);
    }

    #[test]
    fn reset_restores_defaults_and_removes_only_its_own_leftovers() {
        let (d, st) = store();
        let mut s = Settings::default();
        s.set_theme("drake").unwrap();
        s.show_as_offline = true;
        s.set_selected_guild(Some("919")).unwrap();
        s.alerts.set(Area::Sos, false);
        s.overlay.enabled = false;
        s.overlay.opacity = 40;
        s.set_hotkey(HotkeyAction::Sos, "Alt+F9").unwrap();
        st.save(&s).unwrap();
        for f in ["settings.json.corrupt", "settings.json.tmp", "settings.json.v0.bak", "settings.json.v99.bak"] {
            fs::write(d.0.join(f), "x").unwrap();
        }
        // Not ours: left alone.
        let keep = ["notes.txt", "settings.json.vx.bak", "settings.json.v.bak", "settings.jsonx", "other.corrupt"];
        for f in keep {
            fs::write(d.0.join(f), "keep").unwrap();
        }
        fs::create_dir(d.0.join("settings.json.v1.bak")).unwrap(); // a folder, not a file: left alone
        assert_eq!(st.reset().unwrap(), Settings::default());
        assert_eq!(st.load(), (Settings::default(), None));
        let mut left: Vec<String> = fs::read_dir(&d.0).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        let mut want: Vec<String> = keep.iter().map(|s| s.to_string()).collect();
        want.push("settings.json".into());
        want.push("settings.json.v1.bak".into());
        want.sort();
        assert_eq!(left, want);
        // Reset with no directory yet: creates the defaults file.
        let fresh = SettingsStore::new(d.0.join("new"));
        assert_eq!(fresh.reset().unwrap(), Settings::default());
        assert!(fresh.path().is_file());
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
