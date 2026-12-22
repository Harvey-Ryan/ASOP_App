//! Launcher tab (Phase 2d): the read-only ASOP tab in the RSI Launcher.
//!
//! The RSI Launcher is an Electron app; its code is one archive,
//! `<launcher>\resources\app.asar` (Electron's asar format: a JSON table of
//! files, then their bytes). Its Electron fuses leave asar integrity checks
//! off, so a changed archive still starts (checked on 2.19.3, Electron 45).
//!
//! **What the patch changes**, and nothing else:
//! - adds [`TAB_FILE`], the tab ([`TAB_JS`]): a button and a panel drawn
//!   next to the launcher's own page, from plain DOM (no innerHTML);
//! - adds one `<script>` line to the launcher page ([`INDEX_FILE`]), loaded
//!   from inside the archive, so the page's own policy (`script-src 'self'`)
//!   allows it unchanged;
//! - appends a block to the launcher's preload script ([`PRELOAD_FILE`]) that
//!   gives the tab two calls ([`preload_block`]): read the app's snapshot
//!   file ([`SNAPSHOT_FILE`], at most [`SNAPSHOT_MAX`] bytes) and open this
//!   app on one of a fixed list of views ([`OPEN_VIEWS`]). The app's exe
//!   path is written into the block when the patch is made; nothing the
//!   snapshot says can change what is started.
//!
//! **No token, no network, no port.** The launcher never talks to ASOP. The
//! app writes the snapshot (only what the tab shows) while the tab is on and
//! deletes it when the tab goes off.
//!
//! **Safety:** the patch is made by the app itself, run once as admin
//! (`--launcher-tab=apply|restore`), never by a resident helper. It refuses
//! while the launcher runs, checks the page and preload look as expected
//! ([`patch_texts`]), keeps the original as [`BACKUP_SUFFIX`] with its
//! SHA-256 beside it, writes the new archive next to the old one and swaps
//! it in. Restoring checks the backup against that hash first. A launcher
//! update replaces the archive; the app notices at start ([`is_patched`]) and
//! offers to apply it again.
//!
//! The new archive keeps every original byte: the changed and added files
//! are appended after them and the table points at the new copies.

use ring::digest;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::fmt;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// The tab, added to the archive.
pub const TAB_FILE: &str = "app/launcher/asop-tab.js";
/// The launcher page that loads it.
pub const INDEX_FILE: &str = "app/launcher/index.html";
/// The launcher's preload script (ESM, runs with Node before the page).
pub const PRELOAD_FILE: &str = "lib/preload.js";
/// The archive, under the launcher folder.
pub const ARCHIVE: &str = "resources/app.asar";
/// The launcher's exe, under the launcher folder (to know it is one).
pub const LAUNCHER_EXE: &str = "RSI Launcher.exe";
/// The launcher's process name (the patch refuses while it runs).
pub const LAUNCHER_PROCESS: &str = "RSI Launcher.exe";
/// The original archive is kept beside it with this suffix...
pub const BACKUP_SUFFIX: &str = ".asop-original";
/// ...and its SHA-256 (hex) in a file with this one.
pub const HASH_SUFFIX: &str = ".asop-original.sha256";
/// The new archive is written here first, then swapped in.
pub const NEW_SUFFIX: &str = ".asop-new";
/// The snapshot the tab reads, in `%LOCALAPPDATA%\com.asop.player\`.
pub const SNAPSHOT_FILE: &str = "launcher-tab.json";
/// The most the tab reads of the snapshot.
pub const SNAPSHOT_MAX: usize = 256 * 1024;
/// Views the tab's "Open in app" may ask for (`--open-view=<view>`).
pub const OPEN_VIEWS: [&str; 4] = ["home", "events", "sos", "party"];
/// The argument the tab starts the app with.
pub const OPEN_VIEW_FLAG: &str = "--open-view=";
/// Marks the preload block (and finds it again).
pub const PRELOAD_MARK: &str = "/* ASOP tab (asop-player) */";
/// The tab's own code.
pub const TAB_JS: &str = include_str!("launcher_tab.js");
/// Largest file the patch reads out of the archive (page, preload).
const ENTRY_MAX: u64 = 4 * 1024 * 1024;
/// Largest archive table the patch reads (2.19.3's is about 8 MB).
const HEADER_MAX: u32 = 64 * 1024 * 1024;
/// asar integrity block size (Electron's default).
const BLOCK: usize = 4 * 1024 * 1024;

/// Why the patch or the restore did not happen. Nothing was changed.
#[derive(Debug)]
pub enum LauncherError {
    /// No RSI Launcher in that folder.
    NotFound,
    /// The launcher is running: close it first.
    Running,
    /// The archive is not one this patch knows (page or preload changed).
    Unexpected(&'static str),
    /// Not patched, or no backup to restore.
    NothingToRestore,
    /// The backup does not match the hash recorded with it.
    BackupChanged,
    /// Reading or writing failed.
    Io(io::Error),
}

impl fmt::Display for LauncherError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => f.write_str("The RSI Launcher was not found."),
            Self::Running => f.write_str("Close the RSI Launcher first, then try again."),
            Self::Unexpected(what) => write!(f, "This RSI Launcher version is not one the tab knows ({what}); nothing was changed."),
            Self::NothingToRestore => f.write_str("The launcher has no ASOP tab to remove."),
            Self::BackupChanged => f.write_str("The saved original launcher file has changed; nothing was restored. Reinstall the RSI Launcher to repair it."),
            Self::Io(e) => write!(f, "Could not change the launcher's files: {e}"),
        }
    }
}

impl std::error::Error for LauncherError {}

impl From<io::Error> for LauncherError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// An asar archive's table and where its file bytes start.
#[derive(Debug, Clone)]
pub struct Archive {
    /// The table (`{"files": {...}}`).
    pub header: Value,
    /// Offset of the first file byte (table offsets count from here).
    pub data_start: u64,
    /// Bytes of file data (archive length minus `data_start`).
    pub data_len: u64,
}

/// The table's raw bytes and the data start, without parsing the JSON.
fn read_header_bytes(r: &mut impl Read) -> io::Result<(Vec<u8>, u64)> {
    let mut head = [0u8; 16];
    r.read_exact(&mut head)?;
    let word = |i: usize| u32::from_le_bytes([head[i], head[i + 1], head[i + 2], head[i + 3]]);
    let (first, header_size, payload, json_len) = (word(0), word(4), word(8), word(12));
    if first != 4 || header_size > HEADER_MAX || json_len > payload || payload > header_size.saturating_sub(4) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "not an asar archive"));
    }
    let mut json = vec![0u8; json_len as usize];
    r.read_exact(&mut json)?;
    Ok((json, 8 + u64::from(header_size)))
}

/// Read an archive's table.
pub fn read_archive(path: &Path) -> io::Result<Archive> {
    let mut f = BufReader::new(File::open(path)?);
    let len = f.get_ref().metadata()?.len();
    let (json, data_start) = read_header_bytes(&mut f)?;
    let header: Value = serde_json::from_slice(&json).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    if !header.get("files").is_some_and(Value::is_object) || data_start > len {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "not an asar archive"));
    }
    Ok(Archive { header, data_start, data_len: len - data_start })
}

/// True when the archive already holds the tab. Reads only the table (no
/// JSON parse), so it is cheap enough for the app's start.
pub fn is_patched(path: &Path) -> io::Result<bool> {
    let mut f = BufReader::new(File::open(path)?);
    let (json, _) = read_header_bytes(&mut f)?;
    let needle = b"\"asop-tab.js\"";
    Ok(json.windows(needle.len()).any(|w| w == needle))
}

/// The table entry for `path` (a file, not a folder).
fn entry<'a>(header: &'a Value, path: &str) -> Option<&'a Map<String, Value>> {
    let mut node = header;
    for part in path.split('/') {
        node = node.get("files")?.get(part)?;
    }
    let e = node.as_object()?;
    (e.contains_key("size") && !e.contains_key("files")).then_some(e)
}

/// The bytes of one file in the archive (not an unpacked one).
pub fn read_entry(path: &Path, arch: &Archive, name: &str) -> io::Result<Vec<u8>> {
    let bad = |why: &str| io::Error::new(io::ErrorKind::InvalidData, format!("{name}: {why}"));
    let e = entry(&arch.header, name).ok_or_else(|| bad("missing"))?;
    if e.get("unpacked").and_then(Value::as_bool) == Some(true) {
        return Err(bad("unpacked"));
    }
    let size = e.get("size").and_then(Value::as_u64).ok_or_else(|| bad("no size"))?;
    let offset: u64 = e.get("offset").and_then(Value::as_str).and_then(|s| s.parse().ok()).ok_or_else(|| bad("no offset"))?;
    if size > ENTRY_MAX || offset.checked_add(size).is_none_or(|end| end > arch.data_len) {
        return Err(bad("out of range"));
    }
    let mut f = File::open(path)?;
    f.seek(SeekFrom::Start(arch.data_start + offset))?;
    let mut buf = vec![0u8; size as usize];
    f.read_exact(&mut buf)?;
    Ok(buf)
}

/// SHA-256 as lower-case hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(digest::digest(&digest::SHA256, bytes).as_ref())
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// SHA-256 of a whole file, read in pieces.
pub fn sha256_file(path: &Path) -> io::Result<String> {
    let mut f = BufReader::with_capacity(1 << 20, File::open(path)?);
    let mut ctx = digest::Context::new(&digest::SHA256);
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        ctx.update(&buf[..n]);
    }
    Ok(hex(ctx.finish().as_ref()))
}

/// The asar integrity record for a file's bytes.
fn integrity(bytes: &[u8]) -> Value {
    let blocks: Vec<Value> = if bytes.is_empty() { vec![json!(sha256_hex(&[]))] } else { bytes.chunks(BLOCK).map(|c| json!(sha256_hex(c))).collect() };
    json!({ "algorithm": "SHA256", "hash": sha256_hex(bytes), "blockSize": BLOCK, "blocks": blocks })
}

/// The preload block: `window.asopTab.read()` and `.open(view)`.
pub fn preload_block(exe: &Path) -> String {
    let exe = serde_json::to_string(&exe.to_string_lossy()).unwrap_or_else(|_| "\"\"".into());
    let views = serde_json::to_string(&OPEN_VIEWS).unwrap_or_else(|_| "[]".into());
    let dir = serde_json::to_string(crate::cleanup::APP_DIR_NAME).unwrap_or_default();
    let file = serde_json::to_string(SNAPSHOT_FILE).unwrap_or_default();
    let flag = serde_json::to_string(OPEN_VIEW_FLAG).unwrap_or_default();
    format!(
        r#"
{PRELOAD_MARK}
import {{ contextBridge as asopBridge }} from 'electron';
import {{ openSync as asopOpen, readSync as asopReadSync, closeSync as asopClose }} from 'node:fs';
import {{ join as asopJoin }} from 'node:path';
import {{ spawn as asopSpawn }} from 'node:child_process';
const asopExe = {exe};
const asopViews = {views};
asopBridge.exposeInMainWorld('asopTab', {{
  read() {{
    let fd = null;
    try {{
      fd = asopOpen(asopJoin(process.env.LOCALAPPDATA || '', {dir}, {file}), 'r');
      const buf = Buffer.alloc({max});
      const n = asopReadSync(fd, buf, 0, buf.length, 0);
      return n < buf.length ? buf.toString('utf8', 0, n) : null;
    }} catch {{
      return null;
    }} finally {{
      if (fd !== null) asopClose(fd);
    }}
  }},
  open(view) {{
    if (typeof view !== 'string' || !asopViews.includes(view)) return false;
    try {{
      asopSpawn(asopExe, [{flag} + view], {{ detached: true, stdio: 'ignore', windowsHide: false }}).unref();
      return true;
    }} catch {{
      return false;
    }}
  }},
}});
"#,
        max = SNAPSHOT_MAX
    )
}

/// The page and preload with the tab added. Refuses a page or preload this
/// patch does not know, or one that already has the tab.
pub fn patch_texts(index: &str, preload: &str, exe: &Path) -> Result<(String, String), LauncherError> {
    if index.contains("asop-tab.js") || preload.contains(PRELOAD_MARK) {
        return Err(LauncherError::Unexpected("already has the tab"));
    }
    if index.matches("</head>").count() != 1 {
        return Err(LauncherError::Unexpected("page layout"));
    }
    if !index.contains("script-src 'self'") {
        return Err(LauncherError::Unexpected("page policy"));
    }
    // An ES module preload (imports at top level) is what the block needs.
    if !preload.lines().any(|l| l.starts_with("import ")) {
        return Err(LauncherError::Unexpected("preload kind"));
    }
    let index = index.replacen("</head>", "<script defer src=\"./asop-tab.js\"></script></head>", 1);
    let mut preload = preload.trim_end().to_owned();
    preload.push('\n');
    preload.push_str(&preload_block(exe));
    Ok((index, preload))
}

/// Set a file entry in the table (creating folders), pointing at `offset`.
fn set_entry(header: &mut Value, path: &str, offset: u64, bytes: &[u8]) {
    let mut node = header;
    let parts: Vec<&str> = path.split('/').collect();
    for (i, part) in parts.iter().enumerate() {
        let files = node.as_object_mut().expect("object").entry("files").or_insert_with(|| json!({}));
        let slot = files.as_object_mut().expect("object").entry(*part).or_insert_with(|| json!({}));
        if i + 1 == parts.len() {
            *slot = json!({ "size": bytes.len(), "offset": offset.to_string(), "integrity": integrity(bytes) });
            return;
        }
        node = slot;
    }
}

/// Write `src` with `files` (path, bytes) added or replaced to `dst`.
pub fn write_archive(src: &Path, dst: &Path, files: &[(&str, &[u8])]) -> io::Result<()> {
    let arch = read_archive(src)?;
    let mut header = arch.header.clone();
    let mut at = arch.data_len;
    for (name, bytes) in files {
        set_entry(&mut header, name, at, bytes);
        at += bytes.len() as u64;
    }
    let json = serde_json::to_vec(&header).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let json_len = u32::try_from(json.len()).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "table too big"))?;
    let payload = (json_len + 3) & !3; // the JSON string's pickle, padded to 4
    let header_size = payload + 4;
    let mut out = BufWriter::with_capacity(1 << 20, File::create(dst)?);
    for w in [4u32, header_size, payload, json_len] {
        out.write_all(&w.to_le_bytes())?;
    }
    out.write_all(&json)?;
    out.write_all(&vec![0u8; (payload - json_len) as usize])?;
    let mut f = File::open(src)?;
    f.seek(SeekFrom::Start(arch.data_start))?;
    let copied = io::copy(&mut f.take(arch.data_len), &mut out)?;
    if copied != arch.data_len {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "archive ended early"));
    }
    for (_, bytes) in files {
        out.write_all(bytes)?;
    }
    out.into_inner().map_err(|e| e.into_error())?.sync_all()
}

/// Where the patch files sit for one launcher folder.
#[derive(Debug, Clone)]
pub struct Paths {
    /// `resources\app.asar`.
    pub archive: PathBuf,
    /// `app.asar.asop-original`.
    pub backup: PathBuf,
    /// `app.asar.asop-original.sha256`.
    pub hash: PathBuf,
    /// `app.asar.asop-new`.
    pub new: PathBuf,
}

/// The patch paths for a launcher folder, if it holds the RSI Launcher.
pub fn paths(launcher_dir: &Path) -> Result<Paths, LauncherError> {
    let archive = launcher_dir.join(ARCHIVE);
    if !launcher_dir.join(LAUNCHER_EXE).is_file() || !archive.is_file() {
        return Err(LauncherError::NotFound);
    }
    let with = |s: &str| {
        let mut p = archive.clone().into_os_string();
        p.push(s);
        PathBuf::from(p)
    };
    Ok(Paths { backup: with(BACKUP_SUFFIX), hash: with(HASH_SUFFIX), new: with(NEW_SUFFIX), archive })
}

/// What the tab's state is in a launcher folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TabState {
    /// No launcher found.
    NoLauncher,
    /// Launcher found, no tab.
    Off,
    /// The tab is in.
    On,
}

/// The tab's state (reads the table only).
pub fn state(launcher_dir: &Path) -> TabState {
    match paths(launcher_dir) {
        Err(_) => TabState::NoLauncher,
        Ok(p) => match is_patched(&p.archive) {
            Ok(true) => TabState::On,
            _ => TabState::Off,
        },
    }
}

/// Add the tab. `running` says whether the launcher runs now.
pub fn apply(launcher_dir: &Path, exe: &Path, running: bool) -> Result<(), LauncherError> {
    let p = paths(launcher_dir)?;
    if running {
        return Err(LauncherError::Running);
    }
    if is_patched(&p.archive)? {
        return Ok(());
    }
    let arch = read_archive(&p.archive)?;
    let index = String::from_utf8(read_entry(&p.archive, &arch, INDEX_FILE)?).map_err(|_| LauncherError::Unexpected("page text"))?;
    let preload = String::from_utf8(read_entry(&p.archive, &arch, PRELOAD_FILE)?).map_err(|_| LauncherError::Unexpected("preload text"))?;
    let (index, preload) = patch_texts(&index, &preload, exe)?;
    let _ = fs::remove_file(&p.new);
    write_archive(&p.archive, &p.new, &[(INDEX_FILE, index.as_bytes()), (PRELOAD_FILE, preload.as_bytes()), (TAB_FILE, TAB_JS.as_bytes())]).inspect_err(|_| {
        let _ = fs::remove_file(&p.new);
    })?;
    // The original (this launcher version's) becomes the backup, with its
    // hash; an older version's backup is replaced.
    let original_hash = sha256_file(&p.archive)?;
    let _ = fs::remove_file(&p.backup);
    fs::rename(&p.archive, &p.backup)?;
    fs::write(&p.hash, &original_hash)?;
    if let Err(e) = fs::rename(&p.new, &p.archive) {
        // Put the original back: the launcher must never be left without it.
        let _ = fs::rename(&p.backup, &p.archive);
        let _ = fs::remove_file(&p.hash);
        let _ = fs::remove_file(&p.new);
        return Err(e.into());
    }
    Ok(())
}

/// Remove the tab: the original archive goes back. A launcher that updated
/// since (its archive has no tab) only loses the stale backup.
pub fn restore(launcher_dir: &Path, running: bool) -> Result<(), LauncherError> {
    let p = paths(launcher_dir)?;
    if running {
        return Err(LauncherError::Running);
    }
    if !is_patched(&p.archive)? {
        let _ = fs::remove_file(&p.backup);
        let _ = fs::remove_file(&p.hash);
        return Ok(());
    }
    if !p.backup.is_file() {
        return Err(LauncherError::NothingToRestore);
    }
    let want = fs::read_to_string(&p.hash).map_err(|_| LauncherError::BackupChanged)?;
    if sha256_file(&p.backup)? != want.trim() {
        return Err(LauncherError::BackupChanged);
    }
    let _ = fs::remove_file(&p.new);
    fs::rename(&p.archive, &p.new)?;
    if let Err(e) = fs::rename(&p.backup, &p.archive) {
        let _ = fs::rename(&p.new, &p.archive);
        return Err(e.into());
    }
    let _ = fs::remove_file(&p.new);
    let _ = fs::remove_file(&p.hash);
    Ok(())
}

/// The default launcher folder: `%ProgramFiles%\Roberts Space Industries\RSI Launcher`.
pub fn default_dir() -> Option<PathBuf> {
    std::env::var_os("ProgramFiles").map(|p| PathBuf::from(p).join("Roberts Space Industries").join("RSI Launcher"))
}

/// A folder passed on the command line, accepted only when it is the RSI
/// Launcher's: named "RSI Launcher", with its exe and archive.
pub fn checked_dir(arg: &str) -> Option<PathBuf> {
    let p = PathBuf::from(arg);
    (p.is_absolute() && p.file_name().is_some_and(|n| n == "RSI Launcher") && paths(&p).is_ok()).then_some(p)
}

// ── The snapshot the tab reads ───────────────────────────────────────────────

/// One event line in the tab.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TabEvent {
    /// Event name.
    pub name: String,
    /// Start (ISO 8601).
    pub start: String,
    /// The server it is shown in (tag or name).
    pub server: String,
    /// The player said Yes (or is waitlisted).
    pub signed_up: bool,
    /// Shared from an allied server.
    pub shared: bool,
}

/// One open SOS call in the tab.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TabSos {
    /// Caller's name.
    pub who: String,
    /// Kind of help, in words.
    pub kind: String,
    /// Star system and place, as the caller gave them.
    pub place: String,
    /// When it opened (ISO 8601).
    pub opened_at: String,
}

/// The player's own card.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TabCrew {
    /// Their name.
    pub name: String,
    /// Their ASOP servers (tags or names).
    pub servers: Vec<String>,
    /// People in their party (0 = not in one).
    pub party: u32,
}

/// What the app writes for the tab: only what it shows. No token, no ids,
/// no in-game names, game servers or vitals.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    /// Format version (1).
    pub v: u32,
    /// When the app wrote it (ISO 8601, ASOP's clock).
    pub written_at: String,
    /// The player's card (None when signed out).
    pub crew: Option<TabCrew>,
    /// The next op they signed up for.
    pub next_op: Option<TabEvent>,
    /// Coming up (at most [`TAB_EVENTS`]).
    pub upcoming: Vec<TabEvent>,
    /// Open SOS calls (at most [`TAB_SOS`]).
    pub sos: Vec<TabSos>,
}

/// Events listed in the tab.
pub const TAB_EVENTS: usize = 8;
/// SOS calls listed in the tab.
pub const TAB_SOS: usize = 6;

impl Snapshot {
    /// The snapshot as written: capped lists, short texts.
    pub fn to_json(&self) -> String {
        let mut s = self.clone();
        s.v = 1;
        s.upcoming.truncate(TAB_EVENTS);
        s.sos.truncate(TAB_SOS);
        let cut = |t: &mut String| {
            if t.chars().count() > 120 {
                *t = t.chars().take(119).collect::<String>() + "…";
            }
        };
        for e in s.upcoming.iter_mut().chain(s.next_op.iter_mut()) {
            cut(&mut e.name);
            cut(&mut e.server);
        }
        for c in &mut s.sos {
            cut(&mut c.who);
            cut(&mut c.kind);
            cut(&mut c.place);
        }
        serde_json::to_string(&s).unwrap_or_default()
    }
}

/// Write the snapshot (whole file, replaced in one rename).
pub fn write_snapshot(local_dir: &Path, snap: &Snapshot) -> io::Result<()> {
    fs::create_dir_all(local_dir)?;
    let tmp = local_dir.join(format!("{SNAPSHOT_FILE}.tmp"));
    fs::write(&tmp, snap.to_json())?;
    fs::rename(&tmp, local_dir.join(SNAPSHOT_FILE))
}

/// Delete the snapshot (tab off, sign-out, removal).
pub fn forget_snapshot(local_dir: &Path) {
    let _ = fs::remove_file(local_dir.join(SNAPSHOT_FILE));
    let _ = fs::remove_file(local_dir.join(format!("{SNAPSHOT_FILE}.tmp")));
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const INDEX: &str = "<!DOCTYPE html><html><head><meta http-equiv=\"Content-Security-Policy\" content=\"script-src 'self';\" /><script defer src=\"./static/js/index.js\"></script></head><body><div id=\"root\"></div></body></html>";
    pub(crate) const PRELOAD: &str = "!function(){}();\nimport '@sentry/electron/preload';\nimport { ipcEvents } from '@cig-tbl/rsi-lch-app-shared';\nconsole.log(ipcEvents);\n";

    /// Build an asar like Electron's: table, then each file's bytes.
    pub(crate) fn fake_archive(path: &Path, files: &[(&str, &[u8])]) {
        let mut header = json!({ "files": {} });
        let mut data = Vec::new();
        for (name, bytes) in files {
            set_entry(&mut header, name, data.len() as u64, bytes);
            data.extend_from_slice(bytes);
        }
        // An unpacked native module, as the real one has.
        header["files"]["node_modules"] = json!({ "files": { "koffi.node": { "size": 3, "unpacked": true } } });
        let json = serde_json::to_vec(&header).unwrap();
        let payload = (json.len() as u32 + 3) & !3;
        let mut out = Vec::new();
        for w in [4u32, payload + 4, payload, json.len() as u32] {
            out.extend_from_slice(&w.to_le_bytes());
        }
        out.extend_from_slice(&json);
        out.resize(16 + payload as usize, 0);
        out.extend_from_slice(&data);
        fs::write(path, out).unwrap();
    }

    pub(crate) fn fake_launcher(dir: &Path) -> PathBuf {
        let l = dir.join("RSI Launcher");
        fs::create_dir_all(l.join("resources")).unwrap();
        fs::write(l.join(LAUNCHER_EXE), b"MZ").unwrap();
        fake_archive(
            &l.join(ARCHIVE),
            &[("package.json", b"{\"main\":\"lib/main.js\"}"), (INDEX_FILE, INDEX.as_bytes()), (PRELOAD_FILE, PRELOAD.as_bytes()), ("lib/main.js", &vec![7u8; 5000])],
        );
        l
    }

    fn read(l: &Path, name: &str) -> Vec<u8> {
        let a = l.join(ARCHIVE);
        read_entry(&a, &read_archive(&a).unwrap(), name).unwrap()
    }

    fn tmp() -> tempdir::Dir {
        tempdir::Dir::new()
    }

    mod tempdir {
        use std::path::{Path, PathBuf};
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        pub struct Dir(PathBuf);
        impl Dir {
            pub fn new() -> Self {
                let p = std::env::temp_dir().join(format!("asop-launcher-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
                let _ = std::fs::remove_dir_all(&p);
                std::fs::create_dir_all(&p).unwrap();
                Self(p)
            }
            pub fn path(&self) -> &Path {
                &self.0
            }
        }
        impl Drop for Dir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
    }

    #[test]
    fn sha256_matches_the_standard_vectors() {
        assert_eq!(sha256_hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn apply_adds_the_tab_and_keeps_every_other_file() {
        let d = tmp();
        let l = fake_launcher(d.path());
        let exe = Path::new(r"C:\Tools\ASOP\asop-player.exe");
        let before = fs::read(l.join(ARCHIVE)).unwrap();
        assert_eq!(state(&l), TabState::Off);
        apply(&l, exe, false).unwrap();
        assert_eq!(state(&l), TabState::On);
        // Untouched files read the same; the page loads the tab; the tab is in.
        assert_eq!(read(&l, "lib/main.js"), vec![7u8; 5000]);
        assert_eq!(read(&l, "package.json"), b"{\"main\":\"lib/main.js\"}");
        let index = String::from_utf8(read(&l, INDEX_FILE)).unwrap();
        assert!(index.contains("<script defer src=\"./asop-tab.js\"></script></head>"), "{index}");
        assert!(index.contains("script-src 'self'"), "the page's policy is unchanged");
        assert_eq!(read(&l, TAB_FILE), TAB_JS.as_bytes());
        let preload = String::from_utf8(read(&l, PRELOAD_FILE)).unwrap();
        assert!(preload.starts_with(PRELOAD.trim_end()) && preload.contains(PRELOAD_MARK));
        assert!(preload.contains(r#"const asopExe = "C:\\Tools\\ASOP\\asop-player.exe";"#), "{preload}");
        // The unpacked entry is kept as it was.
        let arch = read_archive(&l.join(ARCHIVE)).unwrap();
        assert_eq!(arch.header["files"]["node_modules"]["files"]["koffi.node"]["unpacked"], json!(true));
        // The integrity record matches the new bytes.
        assert_eq!(entry(&arch.header, TAB_FILE).unwrap()["integrity"]["hash"], json!(sha256_hex(TAB_JS.as_bytes())));
        // The original is kept with its hash.
        let p = paths(&l).unwrap();
        assert_eq!(fs::read(&p.backup).unwrap(), before);
        assert_eq!(fs::read_to_string(&p.hash).unwrap(), sha256_hex(&before));
        assert!(!p.new.exists());
        // Applying again changes nothing.
        let patched = fs::read(&p.archive).unwrap();
        apply(&l, exe, false).unwrap();
        assert_eq!(fs::read(&p.archive).unwrap(), patched);
    }

    #[test]
    fn restore_puts_the_original_back_byte_for_byte() {
        let d = tmp();
        let l = fake_launcher(d.path());
        let before = fs::read(l.join(ARCHIVE)).unwrap();
        apply(&l, Path::new("C:/a.exe"), false).unwrap();
        restore(&l, false).unwrap();
        assert_eq!(fs::read(l.join(ARCHIVE)).unwrap(), before);
        assert_eq!(state(&l), TabState::Off);
        let p = paths(&l).unwrap();
        assert!(!p.backup.exists() && !p.hash.exists() && !p.new.exists());
        // Nothing to do the second time.
        restore(&l, false).unwrap();
        assert_eq!(fs::read(l.join(ARCHIVE)).unwrap(), before);
    }

    #[test]
    fn a_changed_backup_is_never_restored() {
        let d = tmp();
        let l = fake_launcher(d.path());
        apply(&l, Path::new("C:/a.exe"), false).unwrap();
        let p = paths(&l).unwrap();
        let mut b = fs::read(&p.backup).unwrap();
        b.push(0);
        fs::write(&p.backup, b).unwrap();
        let patched = fs::read(&p.archive).unwrap();
        assert!(matches!(restore(&l, false), Err(LauncherError::BackupChanged)));
        assert_eq!(fs::read(&p.archive).unwrap(), patched, "nothing changed");
    }

    #[test]
    fn a_launcher_update_leaves_no_tab_and_restore_only_tidies() {
        let d = tmp();
        let l = fake_launcher(d.path());
        apply(&l, Path::new("C:/a.exe"), false).unwrap();
        // The launcher updates: a new archive without the tab.
        fake_archive(&l.join(ARCHIVE), &[(INDEX_FILE, INDEX.as_bytes()), (PRELOAD_FILE, PRELOAD.as_bytes()), ("lib/main.js", b"v2")]);
        let updated = fs::read(l.join(ARCHIVE)).unwrap();
        assert_eq!(state(&l), TabState::Off);
        // Applying again patches the new version and replaces the old backup.
        apply(&l, Path::new("C:/a.exe"), false).unwrap();
        assert_eq!(fs::read(paths(&l).unwrap().backup).unwrap(), updated);
        assert_eq!(read(&l, "lib/main.js"), b"v2");
        // Updated again, then switched off: the stale backup goes, the archive stays.
        fake_archive(&l.join(ARCHIVE), &[(INDEX_FILE, INDEX.as_bytes()), (PRELOAD_FILE, PRELOAD.as_bytes())]);
        let v3 = fs::read(l.join(ARCHIVE)).unwrap();
        restore(&l, false).unwrap();
        assert_eq!(fs::read(l.join(ARCHIVE)).unwrap(), v3);
        assert!(!paths(&l).unwrap().backup.exists());
    }

    #[test]
    fn nothing_changes_while_the_launcher_runs_or_on_an_unknown_version() {
        let d = tmp();
        let l = fake_launcher(d.path());
        let before = fs::read(l.join(ARCHIVE)).unwrap();
        assert!(matches!(apply(&l, Path::new("C:/a.exe"), true), Err(LauncherError::Running)));
        // A page without the expected policy: refused.
        fake_archive(&l.join(ARCHIVE), &[(INDEX_FILE, b"<html><head></head></html>"), (PRELOAD_FILE, PRELOAD.as_bytes())]);
        let odd = fs::read(l.join(ARCHIVE)).unwrap();
        assert!(matches!(apply(&l, Path::new("C:/a.exe"), false), Err(LauncherError::Unexpected(_))));
        assert_eq!(fs::read(l.join(ARCHIVE)).unwrap(), odd);
        // A CommonJS preload: refused.
        assert!(matches!(patch_texts(INDEX, "require('x');", Path::new("C:/a.exe")), Err(LauncherError::Unexpected(_))));
        assert!(!paths(&l).unwrap().backup.exists());
        let _ = before;
        // Not a launcher folder at all.
        assert!(matches!(apply(d.path(), Path::new("C:/a.exe"), false), Err(LauncherError::NotFound)));
        assert_eq!(state(d.path()), TabState::NoLauncher);
    }

    #[test]
    fn junk_is_not_an_archive() {
        let d = tmp();
        let f = d.path().join("x.asar");
        fs::write(&f, b"PK\x03\x04 not an asar at all").unwrap();
        assert!(read_archive(&f).is_err() && is_patched(&f).is_err());
        // A table that claims more than the file holds.
        let mut b = Vec::new();
        for w in [4u32, 0x7fff_fff0, 8, 4] {
            b.extend_from_slice(&w.to_le_bytes());
        }
        fs::write(&f, b).unwrap();
        assert!(read_archive(&f).is_err());
    }

    #[test]
    fn the_preload_block_opens_only_listed_views_and_reads_one_file() {
        let b = preload_block(Path::new(r#"C:\x\"quoted"\asop-player.exe"#));
        assert!(b.contains(r#"const asopExe = "C:\\x\\\"quoted\"\\asop-player.exe";"#), "the path is a JSON string: {b}");
        assert!(b.contains(r#"const asopViews = ["home","events","sos","party"];"#));
        assert!(b.contains("'com.asop.player'") || b.contains("\"com.asop.player\""));
        assert!(b.contains("\"launcher-tab.json\""));
        for bad in ["eval(", "Function(", "innerHTML", "exec(", "shell:", "http"] {
            assert!(!b.contains(bad), "{bad}");
        }
    }

    #[test]
    fn the_tab_builds_its_page_without_markup_from_data() {
        for bad in ["innerHTML", "outerHTML", "insertAdjacentHTML", "document.write", "eval(", "new Function", "fetch(", "XMLHttpRequest", "WebSocket"] {
            assert!(!TAB_JS.contains(bad), "{bad}");
        }
        // Every "Open in app" button asks for a listed view.
        let calls: Vec<&str> = TAB_JS.split("openButton(\"").skip(1).collect();
        assert!(calls.len() >= 3);
        for c in calls {
            let view = c.split("\", \"").nth(1).and_then(|r| r.split('"').next()).unwrap();
            assert!(OPEN_VIEWS.contains(&view), "{view}");
        }
    }

    #[test]
    fn the_checked_folder_must_be_the_launcher() {
        let d = tmp();
        let l = fake_launcher(d.path());
        assert_eq!(checked_dir(&l.to_string_lossy()), Some(l.clone()));
        assert_eq!(checked_dir("relative/RSI Launcher"), None);
        assert_eq!(checked_dir(&d.path().to_string_lossy()), None);
    }

    #[test]
    fn the_snapshot_holds_only_what_the_tab_shows() {
        let d = tmp();
        let ev = |n: &str| TabEvent { name: n.into(), start: "2026-12-22T20:00:00Z".into(), server: "F919".into(), signed_up: true, shared: false };
        let snap = Snapshot {
            v: 0,
            written_at: "2026-12-22T19:00:00Z".into(),
            crew: Some(TabCrew { name: "Toad".into(), servers: vec!["F919".into()], party: 3 }),
            next_op: Some(ev(&"x".repeat(500))),
            upcoming: (0..20).map(|i| ev(&format!("Op {i}"))).collect(),
            sos: (0..10).map(|i| TabSos { who: format!("P{i}"), kind: "Medical".into(), place: "Stanton · Daymar".into(), opened_at: "2026-12-22T19:00:00Z".into() }).collect(),
        };
        write_snapshot(d.path(), &snap).unwrap();
        let text = fs::read_to_string(d.path().join(SNAPSHOT_FILE)).unwrap();
        let back: Snapshot = serde_json::from_str(&text).unwrap();
        assert_eq!((back.v, back.upcoming.len(), back.sos.len()), (1, TAB_EVENTS, TAB_SOS));
        assert_eq!(back.next_op.unwrap().name.chars().count(), 120);
        assert!(text.len() < SNAPSHOT_MAX);
        forget_snapshot(d.path());
        assert!(!d.path().join(SNAPSHOT_FILE).exists());
    }
}
