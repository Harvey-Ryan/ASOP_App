//! Mining signature reader (Phase 2c): the scan number on the game's HUD,
//! read with Windows' own text reader (OCR), matched to ASOP's rocks.
//!
//! - **What it reads:** a small screen area the player picked
//!   ([`Region`], physical pixels of one monitor, in `settings.mining`).
//!   Nothing else on the screen, and nothing leaves the PC: no pixels, no
//!   reading. The only network call is ASOP's public rock list,
//!   `GET /api/game-tools/mining` ([`crate::asop::Client::mining`]), once
//!   when the reader starts, kept in memory for the session and asked again
//!   at most once a day ([`DATA_MAX_AGE`]).
//! - **The thread** ([`MiningService`]): ONE, `asop-mining`, only while the
//!   game runs AND the switch is on AND an area is set. Every
//!   [`READ_EVERY`] (750 ms) it copies the area (GDI `BitBlt`) and hashes
//!   it ([`frame_hash`]); an unchanged picture is not read again
//!   ([`ChangeGate`]). A changed one is prepared ([`prepare`]: brightest
//!   channel, Otsu cut, dark text on white, scaled up) and read by
//!   `Windows.Media.Ocr`; the number is pulled out ([`parse_number`]) and
//!   matched ([`match_signature`]). A new reading is reported once
//!   ([`MiningEvent::Reading`]). Stopped (signal + join) on switch off, game
//!   exit, Quit, reset and removal. A capture or OCR set-up error is
//!   reported once ([`MiningEvent::Failed`]) and ends the thread.
//! - **Matching** (ASOP's `matchSignature`, as ASOP RockCrawler does it):
//!   a reading is `count` rocks of one signature, never more than that
//!   rock's `maxCluster`; rock types sharing a signature are one hit.
//!
//! The Windows calls (GDI and WinRT OCR) live in `mining_win` (Windows only,
//! `unsafe` with `SAFETY:` notes). Everything here is portable and tested on
//! Linux with fake eyes.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The reader thread's name (CI looks for it).
pub const THREAD_NAME: &str = "asop-mining";
/// How often the area is copied while the reader runs.
pub const READ_EVERY: Duration = Duration::from_millis(750);
/// The rock list is asked for again after this long (at the next start).
pub const DATA_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);
/// Default mining hotkey (toggles the reader in game).
pub const DEFAULT_HOTKEY: &str = "Ctrl+Shift+M";
/// Smallest / largest area side, physical pixels.
pub const REGION_MIN: (u32, u32) = (16, 8);
/// Largest area, physical pixels (a HUD number is far smaller).
pub const REGION_MAX: (u32, u32) = (1600, 600);
/// Furthest an area may start from its monitor's corner, physical pixels.
pub const REGION_MAX_OFFSET: i32 = 16384;
/// Readings accepted: 3 to 6 digits.
pub const VALUE_RANGE: (u32, u32) = (100, 999_999);
/// Places shown per hit in the banner.
pub const BANNER_PLACES: usize = 2;
/// Places kept per hit for the drawer.
pub const VIEW_PLACES: usize = 8;
/// Hits kept per reading.
pub const MAX_HITS: usize = 6;
/// Prepared images aim for characters about this tall (Windows OCR reads
/// best near 40 px).
pub const TARGET_TEXT_PX: u32 = 40;

// ── The area ────────────────────────────────────────────────────────────────

/// The screen area to read: physical pixels, relative to the top-left corner
/// of monitor `monitor` (an index into the app's monitor list). `origin` is
/// that monitor's top-left corner on the desktop when the area was picked:
/// Windows can list monitors in another order after a restart or a display
/// change, so the monitor is found by its corner first ([`region_monitor`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Region {
    /// Monitor index.
    pub monitor: u32,
    /// Left, from the monitor's left edge.
    pub x: i32,
    /// Top, from the monitor's top edge.
    pub y: i32,
    /// Width.
    pub w: u32,
    /// Height.
    pub h: u32,
    /// The monitor's desktop corner when picked (areas saved before it was
    /// kept: none, found by index only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<[i32; 2]>,
}

/// Which monitor `r` is on, given each monitor's desktop corner in the app's
/// list order: the one at the corner it was picked on, else the one at its
/// index, else none.
pub fn region_monitor(r: &Region, corners: &[(i32, i32)]) -> Option<usize> {
    if let Some([x, y]) = r.origin {
        if let Some(i) = corners.iter().position(|&c| c == (x, y)) {
            return Some(i);
        }
    }
    let i = r.monitor as usize;
    (i < corners.len()).then_some(i)
}

impl Region {
    /// Sizes and offsets in range (the monitor itself is checked when used).
    pub fn is_valid(&self) -> bool {
        self.monitor < 16
            && (0..=REGION_MAX_OFFSET).contains(&self.x)
            && (0..=REGION_MAX_OFFSET).contains(&self.y)
            && (REGION_MIN.0..=REGION_MAX.0).contains(&self.w)
            && (REGION_MIN.1..=REGION_MAX.1).contains(&self.h)
    }
}

/// An area on the virtual screen, physical pixels (what `BitBlt` takes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ScreenRect {
    /// Left.
    pub x: i32,
    /// Top.
    pub y: i32,
    /// Width.
    pub w: u32,
    /// Height.
    pub h: u32,
}

/// The area on the screen: `r` moved onto the monitor at (`mx`, `my`) of
/// `mw` x `mh` physical pixels and cut to fit it. `None` if what is left is
/// smaller than [`REGION_MIN`] (the monitor shrank, or the area is off it).
pub fn clamp_region(r: &Region, mx: i32, my: i32, mw: u32, mh: u32) -> Option<ScreenRect> {
    if !r.is_valid() {
        return None;
    }
    let (mw, mh) = (i64::from(mw), i64::from(mh));
    let x0 = i64::from(r.x).min(mw);
    let y0 = i64::from(r.y).min(mh);
    let x1 = (i64::from(r.x) + i64::from(r.w)).min(mw);
    let y1 = (i64::from(r.y) + i64::from(r.h)).min(mh);
    let (w, h) = (x1 - x0, y1 - y0);
    if w < i64::from(REGION_MIN.0) || h < i64::from(REGION_MIN.1) {
        return None;
    }
    Some(ScreenRect { x: mx.checked_add(i32::try_from(x0).ok()?)?, y: my.checked_add(i32::try_from(y0).ok()?)?, w: w as u32, h: h as u32 })
}

/// A box the player dragged on the overlay, in CSS pixels of a page whose
/// window covers the monitor exactly.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct Drag {
    /// Left.
    pub x: f64,
    /// Top.
    pub y: f64,
    /// Width.
    pub w: f64,
    /// Height.
    pub h: f64,
}

/// A [`Drag`] as a [`Region`] of monitor `monitor` (`mw` x `mh` physical
/// pixels): scaled by `scale`, cut to the monitor. `None` if too small.
pub fn region_from_drag(monitor: u32, d: Drag, scale: f64, (mw, mh): (u32, u32)) -> Option<Region> {
    let Drag { x, y, w, h } = d;
    if ![x, y, w, h, scale].iter().all(|v| v.is_finite()) || scale <= 0.0 || w <= 0.0 || h <= 0.0 {
        return None;
    }
    let px = |v: f64| (v * scale).round();
    let (x0, y0) = (px(x).max(0.0), px(y).max(0.0));
    let x1 = px(x + w).min(f64::from(mw));
    let y1 = px(y + h).min(f64::from(mh));
    let (rw, rh) = ((x1 - x0).min(f64::from(REGION_MAX.0)), (y1 - y0).min(f64::from(REGION_MAX.1)));
    if rw < f64::from(REGION_MIN.0) || rh < f64::from(REGION_MIN.1) {
        return None;
    }
    let r = Region { monitor, x: x0 as i32, y: y0 as i32, w: rw as u32, h: rh as u32, origin: None };
    r.is_valid().then_some(r)
}

// ── The number ──────────────────────────────────────────────────────────────

/// Letters OCR often returns for digits (RockCrawler's table); only applied
/// inside words that are at least half digits, so a label stays a label.
fn ocr_fix(c: char) -> char {
    match c {
        'O' | 'o' | 'D' | 'Q' | 'U' => '0',
        'I' | 'l' | '|' | 'i' | '!' | ']' | '[' => '1',
        'S' | 's' => '5',
        'B' => '8',
        'Z' | 'z' => '2',
        'g' | 'q' => '9',
        'G' | 'b' => '6',
        'T' => '7',
        c => c,
    }
}

fn is_sep(c: char) -> bool {
    matches!(c, ',' | '.' | ' ' | '\'' | '\u{a0}' | '\u{202f}')
}

/// The signature number in OCR text such as `3,170`, `RS 16.300`, `3 17O`:
/// letters that stand for digits fixed, thousands separators (`,` `.`
/// space `'`) joined, then the longest run of digits. Accepted only with 3
/// to 6 digits and no leading zero ([`VALUE_RANGE`]).
pub fn parse_number(text: &str) -> Option<u32> {
    if text.len() > 512 {
        return None;
    }
    let mut fixed = String::with_capacity(text.len());
    for (i, word) in text.split_whitespace().enumerate() {
        if i > 0 {
            fixed.push(' ');
        }
        let core = word.trim_matches(is_sep);
        let digits = core.chars().filter(char::is_ascii_digit).count();
        let n = core.chars().count().max(1);
        if digits > 0 && digits * 2 >= n {
            fixed.extend(word.chars().map(ocr_fix));
        } else {
            fixed.push_str(word);
        }
    }
    // Join "3,170" / "3 170" / "16.300": a separator between a digit and
    // exactly three digits (not four) is dropped.
    let c: Vec<char> = fixed.chars().collect();
    let mut joined = String::with_capacity(c.len());
    for (i, &ch) in c.iter().enumerate() {
        if is_sep(ch) && i > 0 && c[i - 1].is_ascii_digit() {
            let after: Vec<char> = c[i + 1..].iter().take(4).copied().collect();
            if after.len() >= 3 && after[..3].iter().all(char::is_ascii_digit) && after.get(3).is_none_or(|d| !d.is_ascii_digit()) {
                continue;
            }
        }
        joined.push(ch);
    }
    let best = joined.split(|ch: char| !ch.is_ascii_digit()).filter(|r| !r.is_empty()).max_by_key(|r| r.len())?;
    if !(3..=6).contains(&best.len()) || best.starts_with('0') {
        return None;
    }
    let v: u32 = best.parse().ok()?;
    (VALUE_RANGE.0..=VALUE_RANGE.1).contains(&v).then_some(v)
}

/// `3170` as `3,170`.
pub fn group_thousands(v: u32) -> String {
    let s = v.to_string();
    let mut out = String::with_capacity(s.len() + 2);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

// ── ASOP's rock list and the match ──────────────────────────────────────────

/// One rock (or salvage panel) signature from ASOP's `/api/game-tools/mining`
/// (`RockSignature`). Unknown fields are ignored.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RockSignature {
    /// Rock name, e.g. `Quantanium (Raw)`.
    pub rock: String,
    /// Ore key (`salvage` for wrecks).
    #[serde(default)]
    pub ore: String,
    /// `ship`, `roc`, `hand` or `salvage`.
    #[serde(default = "ship")]
    pub method: String,
    /// One rock's signature.
    pub signature: u32,
    /// Most rocks of this type in one cluster (0 = unknown: up to 8).
    #[serde(default)]
    pub max_cluster: u32,
    /// Places it spawns (empty for salvage).
    #[serde(default)]
    pub places: Vec<String>,
}

fn ship() -> String {
    "ship".to_owned()
}

#[derive(Deserialize)]
struct MiningEnvelope {
    data: MiningData,
}

#[derive(Deserialize)]
struct MiningData {
    #[serde(default)]
    signatures: Vec<RockSignature>,
}

/// Longest rock list kept (ASOP's has a few hundred).
pub const MAX_SIGNATURES: usize = 5000;

/// Read ASOP's answer (`{ success, data: { signatures, ... } }`): only the
/// signatures are kept; zero signatures and over-long names dropped.
pub fn parse_mining(bytes: &[u8]) -> Result<Vec<RockSignature>, MiningError> {
    let env: MiningEnvelope = serde_json::from_slice(bytes).map_err(|_| MiningError::BadData)?;
    let sigs: Vec<RockSignature> = env
        .data
        .signatures
        .into_iter()
        .filter(|s| s.signature > 0 && !s.rock.is_empty() && s.rock.len() <= 80 && s.places.len() <= 200)
        .take(MAX_SIGNATURES)
        .collect();
    if sigs.is_empty() {
        return Err(MiningError::BadData);
    }
    Ok(sigs)
}

/// One explanation of a reading: `count` rocks of `each`, of any of `rocks`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hit {
    /// Number of rocks.
    pub count: u32,
    /// One rock's signature.
    pub each: u32,
    /// `ship`, `roc`, `hand` or `salvage`.
    pub method: String,
    /// Rock types sharing this signature, A-Z.
    pub rocks: Vec<String>,
    /// Places any of them spawn, A-Z, at most [`VIEW_PLACES`].
    pub places: Vec<String>,
}

/// ASOP's `matchSignature` without a place: every signature that divides
/// `value` with `1..=maxCluster` rocks (8 when unknown), grouped by method,
/// signature and count; fewest rocks first.
pub fn match_signature(value: u32, sigs: &[RockSignature]) -> Vec<Hit> {
    if value == 0 {
        return Vec::new();
    }
    let mut hits: Vec<Hit> = Vec::new();
    for s in sigs {
        if s.signature == 0 || value % s.signature != 0 {
            continue;
        }
        let count = value / s.signature;
        let max = if s.max_cluster > 0 { s.max_cluster } else { 8 };
        if count < 1 || count > max {
            continue;
        }
        let h = match hits.iter_mut().position(|h| h.method == s.method && h.each == s.signature && h.count == count) {
            Some(i) => &mut hits[i],
            None => {
                hits.push(Hit { count, each: s.signature, method: s.method.clone(), rocks: Vec::new(), places: Vec::new() });
                hits.last_mut().expect("just pushed")
            }
        };
        if !h.rocks.contains(&s.rock) {
            h.rocks.push(s.rock.clone());
        }
        for p in &s.places {
            if !h.places.contains(p) {
                h.places.push(p.clone());
            }
        }
    }
    for h in &mut hits {
        h.rocks.sort();
        h.places.sort();
        h.places.truncate(VIEW_PLACES);
    }
    // Stable: equal counts keep the list's order (as the website's sort).
    hits.sort_by_key(|h| h.count);
    hits.truncate(MAX_HITS);
    hits
}

/// `Quantanium (Raw)` -> `Quantanium`.
pub fn short_name(rock: &str) -> String {
    let mut out = String::with_capacity(rock.len());
    let mut depth = 0u32;
    for ch in rock.chars() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            c if depth == 0 => out.push(c),
            _ => {}
        }
    }
    let t = out.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.is_empty() {
        rock.to_owned()
    } else {
        t
    }
}

/// Words for one hit: `2 × Quantanium`, `4 × ROC gem (Hadanite, Aphorite)`,
/// `3 × salvage`.
pub fn hit_label(h: &Hit) -> String {
    let names: Vec<String> = h.rocks.iter().map(|r| short_name(r)).collect();
    let mut uniq: Vec<String> = Vec::new();
    for n in names {
        if !uniq.contains(&n) {
            uniq.push(n);
        }
    }
    match (h.method.as_str(), uniq.as_slice()) {
        ("salvage", _) => format!("{} × salvage", h.count),
        (_, [one]) => format!("{} × {one}", h.count),
        (m, many) => {
            let kind = match m {
                "roc" => "ROC gem",
                "hand" => "hand gem",
                _ => "rock",
            };
            format!("{} × {kind} ({})", h.count, many.join(", "))
        }
    }
}

/// A reading as the window, the drawer and the banner show it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reading {
    /// The number read.
    pub value: u32,
    /// `3,170`.
    pub text: String,
    /// What it can be, fewest rocks first.
    pub hits: Vec<Hit>,
    /// One line: `2 × Quantanium (Lyria, Wala…)`, or what is missing.
    pub summary: String,
    /// The rock list was not loaded, so nothing could be matched.
    pub no_data: bool,
}

/// The banner's title for a reading.
pub fn banner_title(r: &Reading) -> String {
    format!("Signature {}", r.text)
}

/// Build a reading (and its one-line summary).
pub fn reading(value: u32, sigs: Option<&[RockSignature]>) -> Reading {
    let hits = sigs.map(|s| match_signature(value, s)).unwrap_or_default();
    let summary = match (sigs, hits.first()) {
        (None, _) => "Rock list not loaded: no match.".to_owned(),
        (Some(_), None) => "No known rock adds up to this.".to_owned(),
        (Some(_), Some(first)) => {
            let mut s = hit_label(first);
            if first.method != "salvage" && !first.places.is_empty() {
                let shown: Vec<&str> = first.places.iter().take(BANNER_PLACES).map(String::as_str).collect();
                let more = if first.places.len() > BANNER_PLACES { "\u{2026}" } else { "" };
                s.push_str(&format!(" ({}{more})", shown.join(", ")));
            }
            if hits.len() > 1 {
                s.push_str(&format!(" +{} more", hits.len() - 1));
            }
            s
        }
    };
    Reading { value, text: group_thousands(value), hits, summary, no_data: sigs.is_none() }
}

// ── The picture ─────────────────────────────────────────────────────────────

/// FNV-1a over the pixels (B, G, R; alpha skipped): cheap, and a change of
/// any digit changes it.
pub fn frame_hash(bgra: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for px in bgra.chunks_exact(4) {
        for &b in &px[..3] {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

/// Holds a reading back until it is seen twice in a row, so a number caught
/// mid-animation (the HUD counts up, glows, flickers) is never reported. An
/// unchanged frame after a reading counts as the second sight: the same
/// pixels give the same number.
#[derive(Debug, Default, Clone)]
pub struct Stabilizer {
    candidate: Option<u32>,
}

impl Stabilizer {
    /// A number read from a changed frame. Returns it once confirmed.
    pub fn read(&mut self, v: u32) -> Option<u32> {
        if self.candidate == Some(v) {
            return Some(v);
        }
        self.candidate = Some(v);
        None
    }
    /// The frame did not change since the last read.
    pub fn held(&self) -> Option<u32> {
        self.candidate
    }
    /// A frame with no number in it: forget the candidate.
    pub fn clear(&mut self) {
        self.candidate = None;
    }
}

/// Says whether a frame differs from the last one seen.
#[derive(Debug, Default, Clone)]
pub struct ChangeGate {
    last: Option<u64>,
}

impl ChangeGate {
    /// True (and remembered) if `hash` differs from the last one.
    pub fn changed(&mut self, hash: u64) -> bool {
        if self.last == Some(hash) {
            return false;
        }
        self.last = Some(hash);
        true
    }
    /// Forget the last frame (the next one is read).
    pub fn reset(&mut self) {
        self.last = None;
    }
}

/// Otsu's threshold of a 256-bin histogram.
pub fn otsu(hist: &[u32; 256]) -> u8 {
    let total: f64 = hist.iter().map(|&v| f64::from(v)).sum();
    let sum_all: f64 = hist.iter().enumerate().map(|(i, &v)| i as f64 * f64::from(v)).sum();
    let (mut wb, mut sb, mut best, mut t) = (0.0f64, 0.0f64, -1.0f64, 127u8);
    for (i, &v) in hist.iter().enumerate() {
        wb += f64::from(v);
        if wb == 0.0 {
            continue;
        }
        let wf = total - wb;
        if wf == 0.0 {
            break;
        }
        sb += i as f64 * f64::from(v);
        let (mb, mf) = (sb / wb, (sum_all - sb) / wf);
        let var = wb * wf * (mb - mf) * (mb - mf);
        if var > best {
            best = var;
            t = i as u8;
        }
    }
    t
}

/// How much to scale an area `h` pixels tall up (1-3): a HUD number fills
/// about half the area, and OCR wants [`TARGET_TEXT_PX`].
pub fn scale_for(h: u32) -> u32 {
    let text = (h / 2).max(1);
    TARGET_TEXT_PX.div_ceil(text).clamp(1, 3)
}

/// The picture OCR gets: each pixel's brightest channel (any HUD colour
/// stands out), cut at Otsu's threshold into dark text on white, scaled up
/// by [`scale_for`] (nearest pixel), as BGRA. `None` for a flat picture
/// (nothing to read) or a size mismatch. Returns (pixels, width, height).
pub fn prepare(bgra: &[u8], w: u32, h: u32) -> Option<(Vec<u8>, u32, u32)> {
    let n = (w as usize).checked_mul(h as usize)?;
    if w == 0 || h == 0 || bgra.len() != n * 4 {
        return None;
    }
    let gray: Vec<u8> = bgra.chunks_exact(4).map(|p| p[0].max(p[1]).max(p[2])).collect();
    let (lo, hi) = gray.iter().fold((255u8, 0u8), |(lo, hi), &g| (lo.min(g), hi.max(g)));
    if hi.saturating_sub(lo) < 48 {
        return None;
    }
    let mut hist = [0u32; 256];
    for &g in &gray {
        hist[usize::from(g)] += 1;
    }
    let t = otsu(&hist);
    let s = scale_for(h);
    let (ow, oh) = (w * s, h * s);
    let mut out = vec![0u8; (ow as usize) * (oh as usize) * 4];
    for oy in 0..oh {
        let row = ((oy / s) * w) as usize;
        for ox in 0..ow {
            let g = gray[row + (ox / s) as usize];
            let v = if g > t { 0 } else { 255 };
            let i = ((oy * ow + ox) as usize) * 4;
            out[i..i + 4].copy_from_slice(&[v, v, v, 255]);
        }
    }
    Some((out, ow, oh))
}

// ── The reader thread ───────────────────────────────────────────────────────

/// Why the reader or its data failed. Never holds pixels or a reading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MiningError {
    /// Windows has no OCR language installed.
    NoOcrLanguage,
    /// The screen could not be copied.
    Capture(String),
    /// OCR failed.
    Ocr(String),
    /// ASOP's rock list could not be read.
    BadData,
    /// ASOP could not be reached.
    Network(String),
    /// Not on this platform.
    Unsupported,
}

impl fmt::Display for MiningError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoOcrLanguage => f.write_str("Windows has no text-reading (OCR) language installed. Add English in Windows Settings > Time & language > Language, then switch the reader on again."),
            Self::Capture(e) => write!(f, "The area could not be copied from the screen ({e}). Switch the reader on again."),
            Self::Ocr(e) => write!(f, "Windows' text reader failed ({e}). Switch the reader on again."),
            Self::BadData => f.write_str("ASOP's rock list could not be read."),
            Self::Network(e) => write!(f, "ASOP's rock list could not be loaded ({e})."),
            Self::Unsupported => f.write_str("The mining reader works on Windows only."),
        }
    }
}

impl std::error::Error for MiningError {}

/// The screen copy and the text reader: Windows in `mining_win`, fakes in
/// tests. Lives on the reader thread only.
pub trait Eyes {
    /// Copy the area. Returns BGRA, top row first, `w * h * 4` bytes.
    fn grab(&mut self) -> Result<&[u8], MiningError>;
    /// Read the text in a prepared picture.
    fn read(&mut self, bgra: &[u8], w: u32, h: u32) -> Result<String, MiningError>;
    /// The area's size.
    fn size(&self) -> (u32, u32);
}

/// Opens [`Eyes`] for an area, on the reader thread.
pub trait EyesMaker: Send + Sync {
    /// Set up (OCR engine, screen copy) on the calling thread.
    fn open(&self, rect: ScreenRect) -> Result<Box<dyn Eyes>, MiningError>;
}

/// What the reader reports (on its own thread: hand off at once).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MiningEvent {
    /// A new reading (only when the number changes).
    Reading(Reading),
    /// The thread stopped itself on this error (said once).
    Failed(String),
    /// The rock list could not be loaded; readings show without matches.
    NoData(String),
}

/// Loads ASOP's rock list (blocking; called on the reader thread).
pub type Fetcher = Arc<dyn Fn() -> Result<Vec<RockSignature>, MiningError> + Send + Sync>;
type OnEvent = Arc<dyn Fn(MiningEvent) + Send + Sync>;

/// The rock list, kept for the session.
#[derive(Default)]
struct Cache {
    sigs: Option<(Instant, Arc<Vec<RockSignature>>)>,
}

struct Running {
    rect: ScreenRect,
    stop: mpsc::Sender<()>,
    join: Option<JoinHandle<()>>,
    alive: Arc<std::sync::atomic::AtomicBool>,
}

impl Running {
    fn end(mut self) {
        let _ = self.stop.send(());
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

/// The ONE mining reader (see the module notes).
pub struct MiningService {
    eyes: Arc<dyn EyesMaker>,
    fetch: Fetcher,
    on_event: OnEvent,
    every: Duration,
    cache: Arc<Mutex<Cache>>,
    running: Mutex<Option<Running>>,
}

impl fmt::Debug for MiningService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MiningService").field("running", &self.is_running()).finish_non_exhaustive()
    }
}

impl MiningService {
    /// A stopped reader. `every` is [`READ_EVERY`] outside tests.
    pub fn new(eyes: Arc<dyn EyesMaker>, fetch: Fetcher, on_event: impl Fn(MiningEvent) + Send + Sync + 'static, every: Duration) -> Self {
        Self { eyes, fetch, on_event: Arc::new(on_event), every, cache: Arc::default(), running: Mutex::new(None) }
    }

    fn slot(&self) -> MutexGuard<'_, Option<Running>> {
        self.running.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Run the reader on `rect` (restarted if it ran on another area; left
    /// alone if it already runs there).
    /// Callers start and stop from one place at a time (the app holds a
    /// lock around it); the old thread is joined without holding the slot,
    /// so its last report may still ask [`Self::is_running`].
    pub fn start(&self, rect: ScreenRect) -> std::io::Result<()> {
        let old = {
            let mut slot = self.slot();
            if slot.as_ref().is_some_and(|r| r.rect == rect && r.alive.load(std::sync::atomic::Ordering::SeqCst)) {
                return Ok(());
            }
            slot.take()
        };
        if let Some(r) = old {
            r.end();
        }
        let mut slot = self.slot();
        let (tx, rx) = mpsc::channel();
        let alive = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let ctx = Ctx { eyes: self.eyes.clone(), fetch: self.fetch.clone(), on_event: self.on_event.clone(), every: self.every, cache: self.cache.clone(), alive: alive.clone() };
        let join = std::thread::Builder::new().name(THREAD_NAME.into()).spawn(move || ctx.run(rect, &rx))?;
        *slot = Some(Running { rect, stop: tx, join: Some(join), alive });
        Ok(())
    }

    /// Stop the reader and wait for its thread to end.
    pub fn stop(&self) {
        let r = self.slot().take();
        if let Some(r) = r {
            r.end();
        }
    }

    /// The thread is running (it may have stopped itself on an error).
    pub fn is_running(&self) -> bool {
        self.slot().as_ref().is_some_and(|r| r.alive.load(std::sync::atomic::Ordering::SeqCst))
    }

    /// Whether this area is the one being read by a live thread.
    pub fn reads(&self, rect: ScreenRect) -> bool {
        self.slot().as_ref().is_some_and(|r| r.rect == rect && r.alive.load(std::sync::atomic::Ordering::SeqCst))
    }
}

impl Drop for MiningService {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Ctx {
    eyes: Arc<dyn EyesMaker>,
    fetch: Fetcher,
    on_event: OnEvent,
    every: Duration,
    cache: Arc<Mutex<Cache>>,
    alive: Arc<std::sync::atomic::AtomicBool>,
}

impl Ctx {
    /// The rock list: the session's copy if under a day old, else ASOP's.
    fn data(&self) -> Option<Arc<Vec<RockSignature>>> {
        let mut c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, s)) = &c.sigs {
            if at.elapsed() < DATA_MAX_AGE {
                return Some(s.clone());
            }
        }
        match (self.fetch)() {
            Ok(s) => {
                let s = Arc::new(s);
                c.sigs = Some((Instant::now(), s.clone()));
                Some(s)
            }
            Err(e) => {
                (self.on_event)(MiningEvent::NoData(e.to_string()));
                // A day-old copy is better than none.
                c.sigs.as_ref().map(|(_, s)| s.clone())
            }
        }
    }

    fn run(self, rect: ScreenRect, stop: &mpsc::Receiver<()>) {
        let result = self.read_loop(rect, stop);
        self.alive.store(false, std::sync::atomic::Ordering::SeqCst);
        if let Err(e) = result {
            (self.on_event)(MiningEvent::Failed(e.to_string()));
        }
    }

    fn read_loop(&self, rect: ScreenRect, stop: &mpsc::Receiver<()>) -> Result<(), MiningError> {
        let mut eyes = self.eyes.open(rect)?;
        let sigs = self.data();
        let mut gate = ChangeGate::default();
        let mut last: Option<u32> = None;
        let mut steady = Stabilizer::default();
        loop {
            match stop.recv_timeout(self.every) {
                Err(RecvTimeoutError::Timeout) => {}
                _ => return Ok(()), // stop, or the service is gone
            }
            let (w, h) = eyes.size();
            let frame = eyes.grab()?;
            let confirmed = if gate.changed(frame_hash(frame)) {
                let Some((pic, pw, ph)) = prepare(frame, w, h) else {
                    steady.clear();
                    continue;
                };
                let text = eyes.read(&pic, pw, ph)?;
                match parse_number(&text) {
                    Some(v) => steady.read(v),
                    None => {
                        steady.clear();
                        None
                    }
                }
            } else {
                steady.held()
            };
            let Some(v) = confirmed else { continue };
            if last == Some(v) {
                continue;
            }
            last = Some(v);
            (self.on_event)(MiningEvent::Reading(reading(v, sigs.as_deref().map(Vec::as_slice))));
        }
    }
}

/// The Windows eyes (GDI copy + `Windows.Media.Ocr`), or none elsewhere.
pub fn system() -> Arc<dyn EyesMaker> {
    #[cfg(windows)]
    {
        Arc::new(crate::mining_win::WinEyesMaker)
    }
    #[cfg(not(windows))]
    {
        struct NoEyes;
        impl EyesMaker for NoEyes {
            fn open(&self, _: ScreenRect) -> Result<Box<dyn Eyes>, MiningError> {
                Err(MiningError::Unsupported)
            }
        }
        Arc::new(NoEyes)
    }
}

// ── What Settings and the drawer show ───────────────────────────────────────

/// The Mining reader block (Settings and the drawer).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MiningView {
    /// The switch.
    pub enabled: bool,
    /// The area, if picked.
    pub region: Option<Region>,
    /// The toggle hotkey.
    pub hotkey: String,
    /// The thread is reading now.
    pub running: bool,
    /// The last reading this session.
    pub last: Option<Reading>,
    /// Why it is not reading (no area, error), if it should be.
    pub problem: Option<String>,
}

/// The rock list from ASOP's bytes, for tests and the demo build.
#[cfg(any(test, feature = "demo"))]
pub fn fixture() -> Vec<RockSignature> {
    parse_mining(include_bytes!("testdata/mining.json")).expect("fixture parses")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn a_reading_counts_only_once_seen_twice() {
        let mut s = Stabilizer::default();
        assert_eq!(s.read(3170), None, "first sight is held back");
        assert_eq!(s.read(3170), Some(3170), "second sight in a row confirms");
        // Mid-animation: 3, 31, 317 then the real number.
        let mut s = Stabilizer::default();
        for v in [3, 31, 317] {
            assert_eq!(s.read(v), None);
        }
        assert_eq!(s.read(3170), None);
        assert_eq!(s.held(), Some(3170), "an unchanged frame is the second sight");
        // A frame with no number forgets the candidate.
        s.clear();
        assert_eq!(s.held(), None);
        assert_eq!(s.read(16300), None);
    }

    #[test]
    fn the_area_follows_its_monitor_when_the_order_changes() {
        let r = Region { monitor: 1, x: 10, y: 10, w: 100, h: 40, origin: Some([1920, 0]) };
        // Same order: index 1.
        assert_eq!(region_monitor(&r, &[(0, 0), (1920, 0)]), Some(1));
        // Windows listed them the other way round: still the right one.
        assert_eq!(region_monitor(&r, &[(1920, 0), (0, 0)]), Some(0));
        // That monitor is gone: fall back to the index, if it exists.
        assert_eq!(region_monitor(&r, &[(0, 0), (-1920, 0)]), Some(1));
        assert_eq!(region_monitor(&r, &[(0, 0)]), None);
        // Saved before corners were kept: index only.
        let old = Region { origin: None, ..r };
        assert_eq!(region_monitor(&old, &[(1920, 0), (0, 0)]), Some(1));
        // Old settings without the field still load.
        let v: Region = serde_json::from_str(r#"{"monitor":0,"x":1,"y":2,"w":100,"h":40}"#).unwrap();
        assert_eq!(v.origin, None);
    }

    #[test]
    fn numbers_from_noisy_ocr() {
        let cases: &[(&str, Option<u32>)] = &[
            ("3,170", Some(3170)),
            ("16,300", Some(16300)),
            ("16.300", Some(16300)),
            ("16 300", Some(16300)),
            ("RS 3,170", Some(3170)),
            ("3,17O", Some(3170)),
            ("16,3OO", Some(16300)),
            ("I6,3OO", None), // under half digits: left alone (as RockCrawler)
            ("  4 250 \n", Some(4250)),
            ("3170", Some(3170)),
            ("RS 4,25O m", Some(4250)),
            ("1'234", Some(1234)),
            ("999", Some(999)),
            ("99", None),               // too short
            ("1,234,567", None),        // too long
            ("0170", None),             // leading zero
            ("", None),
            ("SCAN", None),             // a label stays a label
            ("RADAR", None),
            ("12,34", None), // not a thousands group: two 2-digit runs
        ];
        for (text, want) in cases {
            let want = want.filter(|v| *v >= VALUE_RANGE.0);
            assert_eq!(parse_number(text), want, "{text:?}");
        }
        assert_eq!(parse_number(&"1".repeat(600)), None);
    }

    #[test]
    fn thousands() {
        assert_eq!(group_thousands(3170), "3,170");
        assert_eq!(group_thousands(16300), "16,300");
        assert_eq!(group_thousands(999), "999");
        assert_eq!(group_thousands(123456), "123,456");
    }

    #[test]
    fn matching_follows_asops_rules() {
        let sigs = fixture();
        // 3,170 = 2 × Quantanium.
        let hits = match_signature(3170, &sigs);
        assert_eq!(hits.iter().map(|h| (h.count, h.rocks.clone(), h.places.clone())).collect::<Vec<_>>(), vec![
            (2, vec!["Quantanium (Raw)".to_owned()], vec!["Lyria".to_owned(), "Wala".to_owned()]),
        ]);
        // 4,700 = 2 × Gold; 2 × 2,350 only (Iron, Hadanite do not divide).
        assert_eq!(match_signature(4700, &sigs).len(), 1);
        // 4,200 = 2 × salvage (3.5 ROC gems is no match).
        assert_eq!(match_signature(4200, &sigs).iter().map(hit_label).collect::<Vec<_>>(), vec!["2 × salvage"]);
        // 16,300 = 4 × Laranite; Agricium (1,630) would need 10 rocks but
        // never clusters in more than 2, so it is not a match.
        let hits = match_signature(16300, &sigs);
        assert_eq!(hits.len(), 1);
        assert_eq!((hits[0].count, hits[0].rocks[0].as_str()), (4, "Laranite (Raw)"));
        // Rock types sharing a signature are one hit (ROC gems).
        let hits = match_signature(3600, &sigs);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].rocks, vec!["Aphorite".to_owned(), "Hadanite".to_owned()]);
        assert_eq!(hit_label(&hits[0]), "3 × ROC gem (Aphorite, Hadanite)");
        // Salvage has no places and says "salvage".
        let hits = match_signature(6300, &sigs);
        assert_eq!(hit_label(&hits[0]), "3 × salvage");
        // No maxCluster: up to 8.
        assert_eq!(match_signature(8 * 777, &sigs).len(), 1);
        assert!(match_signature(9 * 777, &sigs).is_empty());
        assert!(match_signature(0, &sigs).is_empty());
        assert!(match_signature(101, &sigs).is_empty());
    }

    #[test]
    fn readings_and_banner_words() {
        let sigs = fixture();
        let r = reading(3170, Some(&sigs));
        assert_eq!(banner_title(&r), "Signature 3,170");
        assert_eq!(r.summary, "2 × Quantanium (Lyria, Wala)");
        // Two explanations: the fewest rocks first, "+1 more".
        let r = reading(8400, Some(&sigs)); // 4 salvage or 7 ROC gems
        assert_eq!(r.summary, "4 × salvage +1 more");
        assert_eq!(r.hits[1].count, 7);
        let r = reading(16300, Some(&sigs));
        assert_eq!(r.summary, "4 × Laranite (Aberdeen, Daymar\u{2026})");
        let r = reading(6300, Some(&sigs));
        assert_eq!(r.summary, "3 × salvage");
        let r = reading(101, Some(&sigs));
        assert_eq!(r.summary, "No known rock adds up to this.");
        let r = reading(3170, None);
        assert!(r.no_data && r.hits.is_empty());
        assert_eq!(short_name("Quantanium (Raw)"), "Quantanium");
        assert_eq!(short_name("(x)"), "(x)");
    }

    #[test]
    fn rock_list_parsing() {
        assert_eq!(fixture().len(), 9);
        assert_eq!(parse_mining(br#"{"success":true,"data":{"signatures":[]}}"#), Err(MiningError::BadData));
        assert_eq!(parse_mining(b"nonsense"), Err(MiningError::BadData));
        let one = parse_mining(br#"{"success":true,"data":{"build":"x","signatures":[{"rock":"A","signature":10,"extra":1},{"rock":"B","signature":0}],"lasers":[]}}"#).unwrap();
        assert_eq!(one.len(), 1);
        assert_eq!((one[0].method.as_str(), one[0].max_cluster), ("ship", 0));
    }

    #[test]
    fn region_rules_and_clamping() {
        let r = Region { monitor: 0, x: 100, y: 50, w: 200, h: 60, origin: None };
        assert!(r.is_valid());
        assert_eq!(clamp_region(&r, -1920, 0, 1920, 1080), Some(ScreenRect { x: -1820, y: 50, w: 200, h: 60 }));
        // Cut to the monitor's edge.
        assert_eq!(clamp_region(&Region { x: 1800, ..r }, 0, 0, 1920, 1080), Some(ScreenRect { x: 1800, y: 50, w: 120, h: 60 }));
        // Off the monitor (it shrank): nothing.
        assert_eq!(clamp_region(&Region { x: 1915, ..r }, 0, 0, 1920, 1080), None);
        assert_eq!(clamp_region(&Region { y: 2000, ..r }, 0, 0, 1920, 1080), None);
        for bad in [Region { w: 4, ..r }, Region { h: 2, ..r }, Region { w: 5000, ..r }, Region { x: -1, ..r }, Region { monitor: 99, ..r }] {
            assert!(!bad.is_valid(), "{bad:?}");
            assert_eq!(clamp_region(&bad, 0, 0, 1920, 1080), None);
        }
        // A drag at 150 % on a 2560 x 1440 monitor.
        assert_eq!(region_from_drag(1, Drag { x: 10.0, y: 20.0, w: 100.0, h: 30.0 }, 1.5, (2560, 1440)), Some(Region { monitor: 1, x: 15, y: 30, w: 150, h: 45, origin: None }));
        // Past the edge: cut.
        assert_eq!(region_from_drag(0, Drag { x: 1900.0, y: 10.0, w: 100.0, h: 40.0 }, 1.0, (1920, 1080)), Some(Region { monitor: 0, x: 1900, y: 10, w: 20, h: 40, origin: None }));
        assert_eq!(region_from_drag(0, Drag { x: 10.0, y: 10.0, w: 3.0, h: 3.0 }, 1.0, (1920, 1080)), None);
        assert_eq!(region_from_drag(0, Drag { x: f64::NAN, y: 10.0, w: 100.0, h: 40.0 }, 1.0, (1920, 1080)), None);
        assert_eq!(region_from_drag(0, Drag { x: 0.0, y: 0.0, w: 4000.0, h: 900.0 }, 1.0, (3840, 2160)).map(|r| (r.w, r.h)), Some(REGION_MAX));
    }

    #[test]
    fn change_detection() {
        let a = vec![10u8, 20, 30, 255, 40, 50, 60, 255];
        let mut b = a.clone();
        b[3] = 0; // alpha only: same picture
        let mut c = a.clone();
        c[4] = 41;
        assert_eq!(frame_hash(&a), frame_hash(&b));
        assert_ne!(frame_hash(&a), frame_hash(&c));
        let mut g = ChangeGate::default();
        assert!(g.changed(frame_hash(&a)));
        assert!(!g.changed(frame_hash(&b)));
        assert!(g.changed(frame_hash(&c)));
        assert!(g.changed(frame_hash(&a)));
        g.reset();
        assert!(g.changed(frame_hash(&a)));
    }

    /// A white "digit" block on dark, `w` x `h`.
    fn picture(w: u32, h: u32) -> Vec<u8> {
        let mut v = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let on = x > w / 4 && x < w / 2 && y > h / 4 && y < 3 * h / 4;
                let c = if on { [250, 250, 250, 255] } else { [20, 30, 25, 255] };
                v.extend_from_slice(&c);
            }
        }
        v
    }

    #[test]
    fn preparing_for_ocr() {
        assert_eq!(scale_for(20), 3);
        assert_eq!(scale_for(40), 2);
        assert_eq!(scale_for(80), 1);
        assert_eq!(scale_for(300), 1);
        let (pic, w, h) = prepare(&picture(40, 20), 40, 20).unwrap();
        assert_eq!((w, h), (120, 60));
        assert_eq!(pic.len(), 120 * 60 * 4);
        // Bright text becomes black, the dark background white.
        let at = |x: u32, y: u32| pic[((y * w + x) * 4) as usize];
        assert_eq!(at(1, 1), 255);
        assert_eq!(at(3 * 15, 3 * 10), 0);
        // A flat picture (nothing on screen) is not read.
        assert_eq!(prepare(&[30, 30, 30, 255].repeat(400), 20, 20), None);
        assert_eq!(prepare(&[0; 12], 2, 2), None);
        let mut hist = [0u32; 256];
        hist[20] = 100;
        hist[240] = 50;
        let t = otsu(&hist);
        assert!((20..240).contains(&t), "{t}");
    }

    type Frames = Arc<Mutex<VecDeque<(Vec<u8>, String)>>>;

    struct FakeEyes {
        frames: Frames,
        current: (Vec<u8>, String),
        reads: Arc<AtomicUsize>,
    }

    impl Eyes for FakeEyes {
        fn grab(&mut self) -> Result<&[u8], MiningError> {
            if let Some(f) = self.frames.lock().unwrap().pop_front() {
                self.current = f;
            }
            if self.current.1 == "FAIL" {
                return Err(MiningError::Capture("gone".into()));
            }
            Ok(&self.current.0)
        }
        fn read(&mut self, _: &[u8], _: u32, _: u32) -> Result<String, MiningError> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            Ok(self.current.1.clone())
        }
        fn size(&self) -> (u32, u32) {
            (40, 20)
        }
    }

    struct FakeMaker {
        frames: Frames,
        reads: Arc<AtomicUsize>,
        fail_open: bool,
    }

    impl EyesMaker for FakeMaker {
        fn open(&self, _: ScreenRect) -> Result<Box<dyn Eyes>, MiningError> {
            if self.fail_open {
                return Err(MiningError::NoOcrLanguage);
            }
            Ok(Box::new(FakeEyes { frames: self.frames.clone(), current: (picture(40, 20), String::new()), reads: self.reads.clone() }))
        }
    }

    fn wait(mut f: impl FnMut() -> bool) -> bool {
        let end = Instant::now() + Duration::from_secs(5);
        while Instant::now() < end {
            if f() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        f()
    }

    const RECT: ScreenRect = ScreenRect { x: 0, y: 0, w: 40, h: 20 };

    #[test]
    fn reader_reports_changes_only_and_skips_unchanged_frames() {
        let frames: Frames = Arc::default();
        let reads = Arc::new(AtomicUsize::new(0));
        let fetches = Arc::new(AtomicUsize::new(0));
        let events: Arc<Mutex<Vec<MiningEvent>>> = Arc::default();
        let f = fetches.clone();
        let ev = events.clone();
        let svc = MiningService::new(
            Arc::new(FakeMaker { frames: frames.clone(), reads: reads.clone(), fail_open: false }),
            Arc::new(move || {
                f.fetch_add(1, Ordering::SeqCst);
                Ok(fixture())
            }),
            move |e| ev.lock().unwrap().push(e),
            Duration::from_millis(2),
        );
        let p1 = picture(40, 20);
        let mut p2 = p1.clone();
        p2[0] = 99;
        let mut p3 = p1.clone();
        p3[0] = 98;
        frames.lock().unwrap().extend([(p1.clone(), "3,170".to_owned()), (p1.clone(), "3,170".into()), (p2, "3,17O".into()), (p3, "16,300".into())]);
        svc.start(RECT).unwrap();
        assert!(svc.is_running() && svc.reads(RECT));
        assert!(wait(|| events.lock().unwrap().len() >= 2));
        // The same picture is not read twice; a new picture with the same
        // number is read but not reported again.
        assert!(wait(|| frames.lock().unwrap().is_empty()));
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(reads.load(Ordering::SeqCst), 3);
        let ev = events.lock().unwrap().clone();
        let values: Vec<u32> = ev.iter().filter_map(|e| if let MiningEvent::Reading(r) = e { Some(r.value) } else { None }).collect();
        assert_eq!(values, vec![3170, 16300]);
        // Start again on the same area: left alone; another area restarts.
        svc.start(RECT).unwrap();
        svc.start(ScreenRect { x: 5, ..RECT }).unwrap();
        svc.stop();
        assert!(!svc.is_running());
        // The rock list was fetched once for the session.
        svc.start(RECT).unwrap();
        svc.stop();
        assert_eq!(fetches.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn errors_are_said_once_and_end_the_thread() {
        let frames: Frames = Arc::default();
        let events: Arc<Mutex<Vec<MiningEvent>>> = Arc::default();
        let ev = events.clone();
        let svc = MiningService::new(
            Arc::new(FakeMaker { frames: frames.clone(), reads: Arc::default(), fail_open: true }),
            Arc::new(|| Err(MiningError::Network("offline".into()))),
            move |e| ev.lock().unwrap().push(e),
            Duration::from_millis(2),
        );
        svc.start(RECT).unwrap();
        assert!(wait(|| !svc.is_running()));
        assert_eq!(events.lock().unwrap().as_slice(), &[MiningEvent::Failed(MiningError::NoOcrLanguage.to_string())]);
        svc.stop();

        // No rock list: readings still come, without matches; a capture
        // failure stops the thread.
        let events: Arc<Mutex<Vec<MiningEvent>>> = Arc::default();
        let ev = events.clone();
        let svc = MiningService::new(
            Arc::new(FakeMaker { frames: frames.clone(), reads: Arc::default(), fail_open: false }),
            Arc::new(|| Err(MiningError::Network("offline".into()))),
            move |e| ev.lock().unwrap().push(e),
            Duration::from_millis(2),
        );
        frames.lock().unwrap().push_back((picture(40, 20), "3,170".into()));
        svc.start(RECT).unwrap();
        assert!(wait(|| events.lock().unwrap().len() >= 2));
        frames.lock().unwrap().push_back((picture(40, 20), "FAIL".into()));
        assert!(wait(|| !svc.is_running()));
        let ev = events.lock().unwrap().clone();
        assert!(matches!(&ev[0], MiningEvent::NoData(_)));
        assert!(matches!(&ev[1], MiningEvent::Reading(r) if r.no_data && r.value == 3170));
        assert!(matches!(&ev[2], MiningEvent::Failed(_)));
        assert_eq!(ev.len(), 3);
    }
}
