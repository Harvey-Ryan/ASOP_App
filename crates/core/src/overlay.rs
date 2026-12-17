//! The in-game overlay's pure parts. The window itself (Tauri) lives in the
//! app; this module says where it goes, what its banner may show, and hands
//! the hub's toasts to it.
//!
//! - The window exists only while the game runs and the switch
//!   ([`OverlaySettings::enabled`]) is on: [`wanted`]. Nothing here starts a
//!   thread or a timer; the app creates and destroys the window on the game
//!   watcher's own start/stop events.
//! - Where: [`place`] puts the settings' logical layout on a monitor in
//!   physical pixels and always clamps it onto that monitor; [`pick_monitor`]
//!   falls back to the primary monitor when the stored one is gone.
//! - What: every toast the notification hub shows (already filtered by the
//!   per-area switches) also goes to the banner through [`BannerSink`], but
//!   only as a [`Banner`]: the area, the title and the body, which carry what
//!   the window shows anyway. Never the toast's dedupe tag or an SOS call id
//!   (the "On my way" button stays on the toast), so no id, token, game
//!   server id, in-game name or vitals reaches the overlay page. The page
//!   drops each item after [`BANNER_SECONDS`].

use crate::notify::{short, Sink, Toast};
use crate::settings::{Area, HotkeySettings, OverlaySettings};
use serde::Serialize;
use std::sync::{Arc, Mutex};

/// The overlay window's Tauri label (its capability file names it).
pub const LABEL: &str = "overlay";
/// The overlay window's title (CI finds the window by it).
pub const TITLE: &str = "ASOP Overlay";
/// The overlay page, bundled with the app.
pub const PAGE: &str = "overlay.html";
/// How long the page shows a banner item.
pub const BANNER_SECONDS: u32 = 10;

/// Show the overlay window (`hwnd`, the app's own window, already made
/// click-through) topmost WITHOUT activating it, so the game keeps focus.
/// Tauri's `show()` uses `SW_SHOW`, which may activate a window. True if
/// every call succeeded (Windows only).
#[cfg(windows)]
pub fn show_without_focus(hwnd: isize) -> bool {
    crate::winsys::show_overlay(hwnd)
}

/// Leave the overlay window out of screen copies while the mining reader
/// runs (`exclude`), or put it back (Windows only).
#[cfg(windows)]
pub fn exclude_from_capture(hwnd: isize, exclude: bool) -> bool {
    crate::winsys::exclude_from_capture(hwnd, exclude)
}

/// The window that has the foreground now (0 if none). Recorded when the
/// drawer opens, to hand the foreground back when it closes (Windows only).
#[cfg(windows)]
pub fn foreground_window() -> isize {
    crate::winsys::foreground()
}

/// Give the foreground to `hwnd` (the overlay when the drawer opens, the
/// game's window when it closes). True if Windows did (Windows only).
#[cfg(windows)]
pub fn set_foreground(hwnd: isize) -> bool {
    crate::winsys::set_foreground(hwnd)
}

/// Whether the overlay window should exist: the game runs and the switch is on.
pub fn wanted(o: &OverlaySettings, game_running: bool) -> bool {
    o.enabled && game_running
}

/// A monitor, in physical pixels, and its scale (DPI / 96).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MonitorArea {
    /// Left edge.
    pub x: i32,
    /// Top edge.
    pub y: i32,
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
    /// Scale factor (1.0 at 96 DPI).
    pub scale: f64,
}

/// A window rectangle in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    /// Left edge.
    pub x: i32,
    /// Top edge.
    pub y: i32,
    /// Width (at least 1).
    pub width: u32,
    /// Height (at least 1).
    pub height: u32,
}

/// Where the overlay goes on `m`: the logical size and offsets of `o`
/// scaled by the monitor's DPI, `x: None` centred, and the whole window
/// clamped onto the monitor (never bigger than it, never off its edges).
pub fn place(o: &OverlaySettings, m: &MonitorArea) -> Rect {
    let scale = if m.scale.is_finite() && m.scale > 0.0 { m.scale.clamp(0.5, 8.0) } else { 1.0 };
    let px = |v: f64| (v * scale).round();
    let (mw, mh) = (i64::from(m.width.max(1)), i64::from(m.height.max(1)));
    let w = (px(f64::from(o.width)) as i64).clamp(1, mw);
    let h = (px(f64::from(o.height)) as i64).clamp(1, mh);
    let dx = match o.x {
        Some(x) => px(f64::from(x)) as i64,
        None => (mw - w) / 2,
    };
    let dy = px(f64::from(o.y)) as i64;
    let x = i64::from(m.x) + dx.clamp(0, mw - w);
    let y = i64::from(m.y) + dy.clamp(0, mh - h);
    let fit = |v: i64| v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
    Rect { x: fit(x), y: fit(y), width: w as u32, height: h as u32 }
}

/// Smallest drawer, in logical pixels: the banner grows to at least this
/// while the drawer is open.
pub const DRAWER_SIZE: (u32, u32) = (720, 540);

/// Where the overlay goes while the drawer is open: the banner's place, at
/// least [`DRAWER_SIZE`], clamped onto the monitor like [`place`].
pub fn place_drawer(o: &OverlaySettings, m: &MonitorArea) -> Rect {
    let grown = OverlaySettings { width: o.width.max(DRAWER_SIZE.0), height: o.height.max(DRAWER_SIZE.1), ..*o };
    place(&grown, m)
}

/// Which of `count` monitors to use: the stored index if it still exists,
/// else the primary one, else the first. `None` with no monitor at all.
pub fn pick_monitor(want: Option<u32>, count: usize, primary: Option<usize>) -> Option<usize> {
    if count == 0 {
        return None;
    }
    want.map(|w| w as usize).filter(|w| *w < count).or(primary.filter(|p| *p < count)).or(Some(0))
}

/// One banner item: what a toast says, nothing more.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Banner {
    /// The area whose switch allowed it (`"sos"`, `"events"`, ...).
    pub area: &'static str,
    /// First line.
    pub title: String,
    /// Second line.
    pub body: String,
    /// An SOS item (the page draws it as urgent).
    pub urgent: bool,
}

/// The banner item for a toast: area, title and body only (cut like the
/// toast's own text). The tag and any call id stay behind.
pub fn banner(t: &Toast) -> Banner {
    Banner { area: t.area.as_str(), title: short(&t.title, 120), body: short(&t.body, 200), urgent: t.area == Area::Sos }
}

/// One monitor, for the overlay settings' picker in the main window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorView {
    /// Index in Windows' list ([`OverlaySettings::monitor`]).
    pub index: u32,
    /// Width in physical pixels.
    pub width: u32,
    /// Height in physical pixels.
    pub height: u32,
    /// The primary monitor.
    pub primary: bool,
}

/// What the main window's overlay settings show: the settings and the
/// monitors they can name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayView {
    /// The switch and layout.
    pub overlay: OverlaySettings,
    /// Monitors, in Windows' order.
    pub monitors: Vec<MonitorView>,
}

/// The overlay page's look: its theme (the page swaps a light theme for a
/// dark one: light themes are never drawn over the game), banner opacity
/// and how long an item stays.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Layout {
    /// Theme id (one of `settings::THEMES`).
    pub theme: String,
    /// Banner opacity, per cent.
    pub opacity: u8,
    /// Seconds an item stays.
    pub seconds: u32,
    /// The drawer key, for the page's hints (`Ctrl+Shift+O`).
    pub drawer_key: String,
    /// The SOS key, for the page's hints.
    pub sos_key: String,
    /// The mining reader's key, for the page's hints.
    pub mining_key: String,
}

impl Layout {
    /// The layout for these settings.
    pub fn of(theme: &str, o: &OverlaySettings, keys: &HotkeySettings) -> Self {
        Self { theme: theme.to_owned(), opacity: o.opacity, seconds: BANNER_SECONDS, drawer_key: keys.drawer.clone(), sos_key: keys.sos.clone(), mining_key: keys.mining.clone() }
    }
}

/// How long the page shows the "SOS armed" line (the confirm window).
pub const SOS_ARMED_SECONDS: u32 = crate::hotkeys::SOS_CONFIRM.as_secs() as u32;

/// What the app pushes to the overlay page (over a Tauri channel the page
/// opens; nothing goes to the main window).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum OverlayPush {
    /// Show this item.
    Banner {
        /// The item.
        banner: Banner,
    },
    /// The look changed (settings or theme).
    Layout {
        /// The new look.
        layout: Layout,
    },
    /// The drawer opened (the window now takes the mouse) or closed.
    Drawer {
        /// Open.
        open: bool,
    },
    /// What the SOS key did: `armed`, `sending`, `sent` or `failed`, with
    /// a line to show for `seconds`. Never an id, game server or name.
    Sos {
        /// The state.
        state: &'static str,
        /// The line to show.
        text: String,
        /// How long to show it.
        seconds: u32,
    },
    /// The mining reader's state changed (new reading, switched, error):
    /// the drawer's Mining panel shows it. The number and its matches
    /// only; never pixels.
    Mining {
        /// What the panel shows.
        mining: crate::mining::MiningView,
    },
    /// Picking the mining area: `open` = the page shows the translucent
    /// layer and takes a drag over the whole window (now the monitor);
    /// closed = back to banner or drawer.
    Pick {
        /// Picking now.
        open: bool,
    },
}

type Deliver = Arc<dyn Fn(&OverlayPush) + Send + Sync>;

/// The hub's second sink: hands each toast, as a [`Banner`], to the overlay
/// page while one is open, and drops it otherwise. The app opens it when the
/// overlay page subscribes and closes it when the window is destroyed, so
/// nothing of the web view is held while the overlay is gone.
#[derive(Default)]
pub struct BannerSink {
    to: Mutex<Option<Deliver>>,
}

impl std::fmt::Debug for BannerSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BannerSink").field("open", &self.is_open()).finish()
    }
}

impl BannerSink {
    /// A closed sink.
    pub fn new() -> Self {
        Self::default()
    }

    fn slot(&self) -> std::sync::MutexGuard<'_, Option<Deliver>> {
        self.to.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Deliver pushes to `f` from now on (replaces an earlier page's).
    pub fn open(&self, f: impl Fn(&OverlayPush) + Send + Sync + 'static) {
        *self.slot() = Some(Arc::new(f));
    }

    /// Stop delivering (the overlay window is gone).
    pub fn close(&self) {
        *self.slot() = None;
    }

    /// Whether a page is listening.
    pub fn is_open(&self) -> bool {
        self.slot().is_some()
    }

    /// Send one push to the page, if one is listening.
    pub fn push(&self, p: &OverlayPush) {
        let to = self.slot().clone();
        if let Some(f) = to {
            f(p);
        }
    }
}

impl Sink for BannerSink {
    fn show(&self, t: &Toast) {
        if self.is_open() {
            self.push(&OverlayPush::Banner { banner: banner(t) });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::tests::FAKE;
    use crate::contract::{Help, PartyState};
    use crate::notify::{Fanout, Hub};
    use crate::party::tests::{state, M1, M2};
    use crate::settings::Alerts;
    use crate::sos::tests::{call, help};

    const FHD: MonitorArea = MonitorArea { x: 0, y: 0, width: 1920, height: 1080, scale: 1.0 };

    #[test]
    fn wanted_only_with_the_game_running_and_the_switch_on() {
        let on = OverlaySettings::default();
        let off = OverlaySettings { enabled: false, ..on };
        assert!(wanted(&on, true));
        assert!(!wanted(&on, false));
        assert!(!wanted(&off, true));
        assert!(!wanted(&off, false));
    }

    #[test]
    fn default_is_a_top_centre_strip() {
        let r = place(&OverlaySettings::default(), &FHD);
        assert_eq!(r, Rect { x: (1920 - 560) / 2, y: 24, width: 560, height: 180 });
        // Same on a second monitor to the left, at 150 %: scaled, still centred on it.
        let left = MonitorArea { x: -2560, y: -200, width: 2560, height: 1440, scale: 1.5 };
        assert_eq!(place(&OverlaySettings::default(), &left), Rect { x: -2560 + (2560 - 840) / 2, y: -200 + 36, width: 840, height: 270 });
    }

    #[test]
    fn layout_is_clamped_onto_its_monitor() {
        let d = OverlaySettings::default();
        // Off the right and bottom edges: pulled back in.
        let r = place(&OverlaySettings { x: Some(1800), y: 1000, ..d }, &FHD);
        assert_eq!(r, Rect { x: 1920 - 560, y: 1080 - 180, width: 560, height: 180 });
        // Negative offsets: pinned to the top-left corner.
        assert_eq!(place(&OverlaySettings { x: Some(-500), y: -500, ..d }, &FHD), Rect { x: 0, y: 0, width: 560, height: 180 });
        // Bigger than the monitor: shrunk to it.
        let big = OverlaySettings { width: 3840, height: 2160, x: Some(10), y: 10, ..d };
        assert_eq!(place(&big, &FHD), Rect { x: 0, y: 0, width: 1920, height: 1080 });
        // A small, odd monitor at 200 % and the extremes of every value.
        let small = MonitorArea { x: 100, y: 50, width: 800, height: 600, scale: 2.0 };
        for o in [
            OverlaySettings { x: Some(i32::MAX), y: i32::MAX, width: u32::MAX, height: u32::MAX, ..d },
            OverlaySettings { x: Some(i32::MIN), y: i32::MIN, width: 0, height: 0, ..d },
            OverlaySettings { x: None, y: 0, width: 400, height: 60, ..d },
        ] {
            let r = place(&o, &small);
            assert!(r.width >= 1 && r.height >= 1, "{o:?} {r:?}");
            assert!(r.x >= 100 && r.y >= 50, "{o:?} {r:?}");
            assert!(i64::from(r.x) + i64::from(r.width) <= 900 && i64::from(r.y) + i64::from(r.height) <= 650, "{o:?} {r:?}");
        }
        assert_eq!(place(&OverlaySettings { x: None, y: 0, width: 400, height: 60, ..d }, &small).width, 800, "400 logical = 800 physical");
        // A nonsense scale is treated as 100 %.
        for scale in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(place(&d, &MonitorArea { scale, ..FHD }), place(&d, &FHD), "{scale}");
        }
    }

    #[test]
    fn the_drawer_grows_the_banner_and_stays_on_its_monitor() {
        let d = OverlaySettings::default();
        // Default banner: grown to the drawer size, still centred, same top.
        assert_eq!(place_drawer(&d, &FHD), Rect { x: (1920 - 720) / 2, y: 24, width: 720, height: 540 });
        // A banner already bigger keeps its size.
        let big = OverlaySettings { width: 1000, height: 700, ..d };
        assert_eq!(place_drawer(&big, &FHD), place(&big, &FHD));
        // Near the bottom-right corner of a small monitor at 150 %: pulled back on.
        let small = MonitorArea { x: 0, y: 0, width: 1280, height: 720, scale: 1.5 };
        let r = place_drawer(&OverlaySettings { x: Some(5000), y: 5000, ..d }, &small);
        assert_eq!(r, Rect { x: 1280 - 1080, y: 0, width: 1080, height: 720 });
    }

    #[test]
    fn monitor_falls_back_to_the_primary_one() {
        assert_eq!(pick_monitor(Some(1), 2, Some(0)), Some(1));
        assert_eq!(pick_monitor(Some(2), 2, Some(1)), Some(1), "unplugged: primary");
        assert_eq!(pick_monitor(None, 3, Some(2)), Some(2));
        assert_eq!(pick_monitor(None, 2, None), Some(0));
        assert_eq!(pick_monitor(None, 2, Some(5)), Some(0));
        assert_eq!(pick_monitor(Some(0), 0, None), None);
    }

    fn off() -> Alerts {
        Alerts { events: false, jobs: false, market: false, loot: false, roles: false, notices: false, sos: false, party: false, allies: false }
    }

    #[derive(Default)]
    struct Shown(Mutex<Vec<Toast>>);
    impl Sink for Shown {
        fn show(&self, t: &Toast) {
            self.0.lock().unwrap().push(t.clone());
        }
    }

    type Got = Arc<Mutex<Vec<OverlayPush>>>;

    /// A hub whose sink is toasts + banner, as in the app.
    fn rig(a: Alerts) -> (Hub, Arc<Shown>, Arc<BannerSink>, Got) {
        let toasts = Arc::new(Shown::default());
        let bs = Arc::new(BannerSink::new());
        let hub = Hub::new(Arc::new(Fanout(vec![toasts.clone(), bs.clone()])), move || a);
        (hub, toasts, bs, Arc::default())
    }

    fn open(bs: &BannerSink, got: &Got) {
        let g = got.clone();
        bs.open(move |p| g.lock().unwrap().push(p.clone()));
    }

    fn titles(got: &Mutex<Vec<OverlayPush>>) -> Vec<String> {
        got.lock()
            .unwrap()
            .iter()
            .filter_map(|p| match p {
                OverlayPush::Banner { banner } => Some(banner.title.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn every_toast_the_hub_shows_reaches_an_open_banner_and_nothing_else() {
        let help: Help = serde_json::from_str(&help(Some(&call("c1", true, true)), &[call("c2", false, true), call("c3", false, false)])).unwrap();
        let ps: PartyState = serde_json::from_str(&state(true, 5000)).unwrap();
        let (hub, toasts, bs, got) = rig(Alerts::default());
        // Overlay closed (game not running): toasts only.
        hub.show_all(&hub.help_toasts(&help));
        assert_eq!(toasts.0.lock().unwrap().len(), 2);
        assert!(got.lock().unwrap().is_empty());
        // Open: the same toasts, in order, on both.
        open(&bs, &got);
        hub.show_all(&hub.party_toasts(&ps));
        let shown: Vec<String> = toasts.0.lock().unwrap().iter().skip(2).map(|t| t.title.clone()).collect();
        assert_eq!(titles(&got), shown);
        assert_eq!(shown.len(), 2);
        // Closed again (window destroyed): nothing more reaches it.
        bs.close();
        hub.clear();
        hub.show_all(&hub.help_toasts(&help));
        assert_eq!(titles(&got).len(), 2);
    }

    #[test]
    fn the_banner_follows_the_area_switches() {
        let help: Help = serde_json::from_str(&help(None, &[call("c2", false, true)])).unwrap();
        let ps: PartyState = serde_json::from_str(&state(true, 5000)).unwrap();
        // SOS on, party off: the SOS reaches the banner, party invites do not.
        let (hub, _, bs, got) = rig(Alerts { sos: true, ..off() });
        open(&bs, &got);
        hub.show_all(&hub.help_toasts(&help));
        hub.show_all(&hub.party_toasts(&ps));
        assert_eq!(titles(&got), ["SOS: Wing needs medic"]);
        // Everything off: nothing.
        let (hub, _, bs, got) = rig(off());
        open(&bs, &got);
        hub.show_all(&hub.help_toasts(&help));
        hub.show_all(&hub.party_toasts(&ps));
        assert!(got.lock().unwrap().is_empty());
    }

    #[test]
    fn banner_items_carry_no_ids_tokens_shards_handles_or_vitals() {
        let help: Help = serde_json::from_str(&help(Some(&call("c1", true, true)), &[call("c2", false, true)])).unwrap();
        let ps: PartyState = serde_json::from_str(&state(true, 5000)).unwrap();
        let (hub, _, bs, got) = rig(Alerts::default());
        open(&bs, &got);
        hub.show_all(&hub.help_toasts(&help));
        hub.show_all(&hub.party_toasts(&ps));
        let all = got.lock().unwrap().clone();
        assert!(all.len() >= 3);
        let sos = all.iter().find_map(|p| match p {
            OverlayPush::Banner { banner } if banner.urgent => Some(banner.clone()),
            _ => None,
        });
        assert_eq!(sos.map(|b| (b.area, b.body)), Some(("sos", "Stanton · Daymar · Cutlass Red · closes in 25 min".to_owned())));
        for p in &all {
            let json = serde_json::to_string(p).unwrap();
            for leak in [M1, M2, FAKE, "asopd_", "pub_euw1b", "Wing_Pilot", "health", "oxygen", "vitals", "\"c1\"", "\"c2\"", "help:", "ask:", "onit", "tag"] {
                assert!(!json.contains(leak), "{leak} in {json}");
            }
            let v: serde_json::Value = serde_json::from_str(&json).unwrap();
            assert_eq!(v["type"], "banner");
            let mut keys: Vec<&str> = v["banner"].as_object().unwrap().keys().map(String::as_str).collect();
            keys.sort_unstable();
            assert_eq!(keys, ["area", "body", "title", "urgent"]);
        }
    }

    #[test]
    fn long_text_is_cut_and_layout_serialises() {
        let t = Toast { tag: "x".into(), area: Area::Events, title: "t".repeat(300), body: "b".repeat(300), open: "events", on_my_way: None };
        let b = banner(&t);
        assert_eq!((b.title.chars().count(), b.body.chars().count(), b.urgent), (121, 201, false));
        let l = Layout::of("toad", &OverlaySettings { opacity: 55, ..OverlaySettings::default() }, &HotkeySettings::default());
        assert_eq!(
            serde_json::to_value(OverlayPush::Layout { layout: l }).unwrap(),
            serde_json::json!({"type":"layout","layout":{"theme":"toad","opacity":55,"seconds":BANNER_SECONDS,"drawerKey":"Ctrl+Shift+O","sosKey":"Ctrl+Shift+S","miningKey":"Ctrl+Shift+M"}})
        );
        assert_eq!(serde_json::to_value(OverlayPush::Pick { open: true }).unwrap(), serde_json::json!({"type":"pick","open":true}));
        let m = crate::mining::MiningView { enabled: true, region: None, hotkey: "Ctrl+Shift+M".into(), running: false, last: None, problem: None };
        assert_eq!(serde_json::to_value(OverlayPush::Mining { mining: m }).unwrap()["type"], "mining");
        assert_eq!(serde_json::to_value(OverlayPush::Drawer { open: true }).unwrap(), serde_json::json!({"type":"drawer","open":true}));
        let sos = OverlayPush::Sos { state: "armed", text: crate::hotkeys::sos_armed_text("Ctrl+Shift+S"), seconds: SOS_ARMED_SECONDS };
        assert_eq!(serde_json::to_value(sos).unwrap(), serde_json::json!({"type":"sos","state":"armed","text":"Press Ctrl+Shift+S again within 3 s to send.","seconds":3}));
    }
}
