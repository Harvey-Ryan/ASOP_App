// No console window in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! ASOP Player tray app shell.
//!
//! Starts with no window, only a tray icon (left click or "Open" opens the main
//! window; "Quit" exits). Closing the main window DESTROYS it, web view
//! included, so nothing of the UI stays in memory while the app sits in the
//! tray; "Open" builds it again. One instance only: starting the exe again
//! forwards to the running instance, which opens its main window.
//!
//! ASOP sign-in (core `session`): at start the stored token, if any, is read
//! from Credential Manager and the alert stream opens; signed out, nothing
//! network-related runs. The UI may call `auth_status`, `sign_in_start`
//! (answers the user code and sign-in page, never the token, and opens that
//! page, ASOP's own, in the default browser, where ASOP signs the person in
//! with Discord) and `sign_out`.
//!
//! Game (core `game`, `gamelog`, `presence`): at start the Star Citizen
//! install folder is found once (manual path from settings, else the RSI
//! Launcher's log, else common paths), on Tauri's blocking pool. If found,
//! ONE watcher thread waits on ONE directory watch; nothing else runs while
//! the game is closed. While it runs, the Game.log reader and presence run.
//! The UI may call `get_presence_settings` and `set_show_as_offline`. On Quit,
//! a running game is reported stopped so ASOP drops the "in game" at once.
//!
//! ASOP views (core `views`): the UI may list the person's ASOP servers and
//! select one, read events, jobs, trades, loot, roles, org notices and the
//! players in game (`players_list`, names only) of the selected server, sign up / withdraw / join or leave a waitlist, take or
//! leave a job, pick loot, and read or set the per-area alert switches. Every
//! id from the UI is checked in Rust; answers carry no token, no Discord
//! user id and no link. Calls run on Tauri's blocking pool. Nothing polls:
//! the window fetches when a view opens, and the app pushes "fetch again"
//! (alert-stream notices) and "sign-in changed" over ONE channel the window
//! opens with `subscribe_updates`. The channel and the server-tag map are
//! dropped when the window is destroyed.
//!
//! SOS and party (core `sos`, `party`): the UI may read the SOS view, ask
//! for a confirm token (`sos_prepare`) and send an SOS only with it
//! (`sos_send`; refused in Rust without it), update or cancel its own call,
//! say "on my way", and read and run the Party panel. While the player is in
//! a party, ONE heartbeat thread runs (the app's only timer); it stops on
//! leave, end, taken out, sign-out and Quit.
//!
//! Notifications (core `notify`, `toast`): ONE hub turns alert-stream
//! notices into at most one fetch per kind (on Tauri's blocking pool) and
//! shows Windows toasts by the per-area switches; SOS is on by default and
//! independent of the rest. A click opens the window on that view; "On my
//! way" on an SOS toast answers the call.
//!
//! In-game overlay (core `overlay`): a second, click-through web view window
//! (`overlay`, page `overlay.html`) that exists only while the game runs and
//! the overlay switch is on. It is created on the game watcher's own start
//! event and destroyed on its stop event (no polling), or at once when the
//! switch goes off. It never takes focus: built unfocusable and hidden, made
//! click-through, then shown with `SW_SHOWNOACTIVATE`. Every toast the hub
//! shows also goes to its banner (area, title and body only) over ONE
//! channel the overlay page opens; nothing is sent to the main window. Its
//! capability (`capabilities/overlay.json`) allows `overlay_layout`,
//! `overlay_subscribe` and the drawer's commands (below); the main window reads and sets the overlay settings
//! (`get_overlay`, `set_overlay`).
//!
//! In-game hotkeys and drawer (core `hotkeys`, `actionmaps`): ONE thread
//! (`asop-hotkeys`) registers the drawer and SOS keys with Windows while the
//! game runs with the overlay on, and is stopped with the overlay and on
//! Quit. The drawer key makes the overlay take the mouse (and the focus,
//! handed back to the game on close); its page may then read events, loot,
//! trades, jobs, SOS calls and the party, sign up or withdraw, say "on my
//! way" and answer a party invite (`capabilities/overlay.json`). The SOS key
//! arms on the first press and sends on a second within 3 s, in Rust only.
//! The main window reads and sets the bindings (`get_hotkeys`, `set_hotkey`;
//! refused when the game's own actionmaps.xml uses the same keys).
//!
//! Reset and removal (core `cleanup`, `settings`): Settings -> "Reset to
//! defaults" (`reset_settings`) puts every setting back as it was on first
//! start and keeps the sign-in. Settings -> "Remove from this PC"
//! (`remove_app_data`, only with `confirm: "remove"`) signs out on ASOP,
//! deletes the stored credential, the notification registry keys, the
//! settings folder and the WebView2 folder, then quits. The folders go after
//! the window is destroyed, at Exit (WebView2 lets go of its folder a moment
//! later, so that removal retries for up to 10 s). Nothing is left but the exe.
//!
//! Command line:
//! - `--open-window`: open the main window right away. If an instance is
//!   already running, that instance opens its window and this one exits.
//!   Used by CI (`.github/scripts/measure_footprint.ps1`) to open the window
//!   without clicking the tray; it does nothing the tray "Open" item cannot.
//! - `--remove-data`: the same removal as "Remove from this PC", without a
//!   window, for an uninstaller or a portable copy. If an instance is running,
//!   that instance does it and quits; otherwise this one does it before
//!   anything else starts (no tray, no network but the sign-out) and exits
//!   with 0 when everything is gone, 1 if anything is left.

use asop_core::asop::Client;
use asop_core::notify::{Fanout, Fetch, Hub, Sink};
#[cfg(windows)]
use asop_core::notify::{parse_activation, Activation};
use asop_core::actionmaps;
use asop_core::hotkeys::{self, Binding, HotkeyAction, HotkeyService, HotkeysView, KeyState, SosArm, SosPress};
use asop_core::mining::{self, Drag, MiningEvent, MiningService, MiningView, Reading};
use asop_core::overlay::{self, Banner, BannerSink, Layout, MonitorArea, MonitorView, OverlayPush, OverlayView};
use asop_core::party::{Party, PartyConfig, PartyPanel};
use asop_core::sos::{HelpPanel, LiveSource, Sos, SosConfig, SosDraft};
use asop_core::auth::{self, SignInPrompt};
use asop_core::cleanup;
use asop_core::eventclock::EventClock;
use asop_core::stream::NoticeKind;
use asop_core::game::{self, Places, Timing};
use asop_core::presence::{GameServices, PresenceConfig, PresenceStatus};
use asop_core::session::{AuthStatus, Session};
use asop_core::settings::{Alerts, Area, OverlaySettings, Settings, SettingsStore};
use asop_core::views::{self, Done, Filter, Push, Source, UiError, UiResult};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;
use tauri::ipc::Channel;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, PhysicalPosition, PhysicalSize, RunEvent, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};

const MAIN_WINDOW: &str = "main";
const OPEN_FLAG: &str = "--open-window";
const REMOVE_FLAG: &str = "--remove-data";
/// "Remove from this PC" must be sent with this word (no stray call removes).
const REMOVE_CONFIRM: &str = "remove";
/// Tries, `REMOVE_WAIT` apart, to delete a folder still held by WebView2.
const REMOVE_TRIES: u32 = 40;
const REMOVE_WAIT: std::time::Duration = std::time::Duration::from_millis(250);

/// The app's two folders, set once a removal has started: deleted at Exit.
static REMOVING: OnceLock<AppDirs> = OnceLock::new();

/// Where the app keeps its files: settings (`%APPDATA%\com.asop.player`) and
/// WebView2 data (`%LOCALAPPDATA%\com.asop.player`).
#[derive(Clone)]
struct AppDirs {
    config: std::path::PathBuf,
    local: std::path::PathBuf,
}

impl AppDirs {
    fn of(app: &AppHandle) -> tauri::Result<Self> {
        Ok(Self { config: app.path().app_config_dir()?, local: app.path().app_local_data_dir()? })
    }

    /// Delete both folders (retrying while files are held). True if both are gone.
    fn remove(&self) -> bool {
        let mut clean = true;
        for d in [&self.config, &self.local] {
            match cleanup::remove_app_dir(d, REMOVE_TRIES, REMOVE_WAIT) {
                Ok(r) => eprintln!("remove: app folder {r:?}"),
                Err(e) => {
                    // No path: it holds the user's name.
                    eprintln!("remove: app folder left: {e}");
                    clean = false;
                }
            }
        }
        clean
    }
}

/// Sign out and forget the credential, then the notification registry keys.
/// True if nothing was left.
fn forget_sign_in_and_registry(session: &Session) -> bool {
    let mut clean = true;
    if let Err(e) = session.forget_sign_in() {
        eprintln!("remove: stored sign-in left: {e}");
        clean = false;
    }
    #[cfg(windows)]
    {
        let left = asop_core::toast::forget();
        if left > 0 {
            eprintln!("remove: {left} notification registry key(s) left");
            clean = false;
        }
    }
    clean
}

/// `--remove-data` with no instance running: remove everything and exit,
/// before anything else of the app starts.
fn remove_data_and_exit(app: &AppHandle) -> ! {
    let session = Session::new(Client::production(), auth::default_store(), |_| {});
    let mut clean = forget_sign_in_and_registry(&session);
    drop(session);
    match AppDirs::of(app) {
        Ok(dirs) => clean &= dirs.remove(),
        Err(e) => {
            eprintln!("remove: app folders unknown: {e}");
            clean = false;
        }
    }
    eprintln!("remove: {}", if clean { "done, nothing left" } else { "something was left" });
    std::process::exit(if clean { 0 } else { 1 });
}

/// "Remove from this PC" in the running app (the button, or `--remove-data`
/// sent to it): stop everything, sign out, forget the credential and the
/// registry keys, destroy the window, quit; the folders go at Exit.
fn start_removal(app: &AppHandle) {
    let dirs = match AppDirs::of(app) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("remove: app folders unknown: {e}");
            return;
        }
    };
    if REMOVING.set(dirs).is_err() {
        return; // already under way
    }
    let h = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        if let Some(s) = h.try_state::<Arc<Sos>>() {
            s.party().stop();
        }
        if let Some(k) = h.try_state::<Arc<Keys>>() {
            k.svc.stop();
        }
        if let Some(m) = h.try_state::<Arc<Mining>>() {
            m.svc.stop();
        }
        if let Some(g) = h.try_state::<Arc<GameServices>>() {
            g.shutdown();
        }
        if let Some(session) = h.try_state::<Session>() {
            forget_sign_in_and_registry(&session);
        }
        let h2 = h.clone();
        let _ = h.run_on_main_thread(move || {
            // The overlay is not built again: `sync_overlay` checks REMOVING.
            for label in [MAIN_WINDOW, overlay::LABEL] {
                if let Some(w) = h2.get_webview_window(label) {
                    let _ = w.destroy();
                }
            }
            h2.exit(0);
        });
    });
}

struct AppSettings {
    store: SettingsStore,
    current: Arc<Mutex<Settings>>,
}

/// SOS, party and the notification hub, made once in `setup`.
struct Live {
    sos: Arc<Sos>,
    hub: Arc<Hub>,
    /// "Event starting" timer (none in the CI demo build).
    clock: Option<EventClock>,
}

/// Late-bound [`Live`] for callbacks made before it exists (stream notices,
/// toast clicks).
type LiveCell = Arc<OnceLock<Live>>;

/// Run the hub's fetches for a notice on Tauri's blocking pool.
fn run_fetches(cell: &LiveCell, fetches: Vec<Fetch>) {
    let Some(l) = cell.get() else { return };
    for f in fetches {
        let (hub, sos) = (l.hub.clone(), l.sos.clone());
        tauri::async_runtime::spawn_blocking(move || hub.run(f, &sos));
    }
}

/// Re-read the player's events and re-arm the "event starting" timer, on
/// Tauri's blocking pool (one HTTP call).
fn refresh_clock(cell: &LiveCell) {
    if let Some(clock) = cell.get().and_then(|l| l.clock.clone()) {
        tauri::async_runtime::spawn_blocking(move || clock.refresh());
    }
}

/// No toasts (non-Windows builds; the app ships for Windows only).
#[cfg(not(windows))]
struct NoToasts;
#[cfg(not(windows))]
impl Sink for NoToasts {
    fn show(&self, _: &asop_core::notify::Toast) {}
}

/// The open main window's update channel, if any. Emptied when the window
/// is destroyed, so nothing of the web view is held while in the tray.
#[derive(Clone, Default)]
struct PushSlot(Arc<Mutex<Option<Channel<Push>>>>);

impl PushSlot {
    fn send(&self, p: Push) {
        let ch = self.0.lock().ok().and_then(|g| g.clone());
        if let Some(ch) = ch {
            let _ = ch.send(p);
        }
    }
    fn is_open(&self) -> bool {
        self.0.lock().map(|g| g.is_some()).unwrap_or(false)
    }
    fn set(&self, ch: Option<Channel<Push>>) {
        if let Ok(mut g) = self.0.lock() {
            *g = ch;
        }
    }
}

/// What the ASOP views read from: the signed-in session (or, in the CI-only
/// `ui-demo` build, the contract examples), plus server tags learned from
/// the last server list (kept only while the window exists).
struct Views {
    src: Arc<dyn Source>,
    tags: Mutex<HashMap<String, String>>,
}

/// Run a blocking view call on Tauri's blocking pool.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> UiResult<T> + Send + 'static) -> UiResult<T> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|_| UiError::failed("The app could not finish that."))?
}

fn settings_now(settings: &AppSettings) -> UiResult<Settings> {
    settings.current.lock().map(|s| s.clone()).map_err(|_| UiError::failed("Settings are unavailable."))
}

fn save_settings(settings: &AppSettings, change: impl FnOnce(&mut Settings) -> UiResult<()>) -> UiResult<Settings> {
    let mut current = settings.current.lock().map_err(|_| UiError::failed("Settings are unavailable."))?;
    let mut next = current.clone();
    change(&mut next)?;
    settings.store.save(&next).map_err(|_| UiError::failed("Could not save settings."))?;
    *current = next.clone();
    Ok(next)
}

/// The filter for the selected server.
fn filter(settings: &AppSettings, v: &Views) -> UiResult<Filter> {
    let g = settings_now(settings)?.selected_guild;
    let tag = g.as_deref().and_then(|g| v.tags.lock().ok().and_then(|t| t.get(g).cloned()));
    Ok(Filter { guild: g, tag })
}

/// The window's update channel: "fetch again" and "sign-in changed".
#[tauri::command]
fn subscribe_updates(on_update: Channel<Push>, slot: State<'_, PushSlot>) {
    slot.set(Some(on_update));
}

/// The person's ASOP servers, which one is selected, and their name there
/// (server nickname, else Discord username).
#[tauri::command]
async fn list_guilds(settings: State<'_, AppSettings>, v: State<'_, Arc<Views>>) -> UiResult<views::GuildList> {
    let stored = settings_now(&settings)?.selected_guild;
    let src = v.src.clone();
    let list = blocking(move || views::guild_list(src.as_ref(), stored.as_deref())).await?;
    if let Ok(mut t) = v.tags.lock() {
        *t = list.guilds.iter().filter_map(|g| g.tag.clone().map(|tag| (g.id.clone(), tag))).collect();
    }
    if list.selected != settings_now(&settings)?.selected_guild {
        let sel = list.selected.clone();
        save_settings(&settings, |s| s.set_selected_guild(sel.as_deref()).map_err(|_| UiError::invalid()))?;
    }
    Ok(list)
}

/// Select the ASOP server the window shows (a plain id; persisted).
#[tauri::command]
fn select_guild(guild_id: String, settings: State<'_, AppSettings>) -> UiResult<()> {
    save_settings(&settings, |s| s.set_selected_guild(Some(&guild_id)).map_err(|_| UiError::invalid())).map(|_| ())
}

macro_rules! list_command {
    ($(#[$doc:meta])* $name:ident, $view:path, $out:ty) => {
        $(#[$doc])*
        #[tauri::command]
        async fn $name(settings: State<'_, AppSettings>, v: State<'_, Arc<Views>>) -> UiResult<$out> {
            let f = filter(&settings, &v)?;
            let src = v.src.clone();
            blocking(move || $view(src.as_ref(), &f)).await
        }
    };
}

list_command!(/// Events of the selected server.
    events_list, views::events, views::EventsView);
list_command!(/// Crew Board jobs of the selected server.
    jobs_list, views::jobs, views::JobsView);
list_command!(/// Market trades in the selected server.
    trades_list, views::trades, views::TradesView);
list_command!(/// Loot sessions, wins and the last session of the selected server.
    loot_list, views::loot, views::LootView);
list_command!(/// The person's roles in the selected server.
    roles_list, views::roles, views::RolesView);
list_command!(/// Org notices of the selected server.
    notices_list, views::notices, views::NoticesView);
list_command!(/// Players in game now in the selected server (names only, no ids).
    players_list, views::players, views::PlayersView);

/// Sign up for an event (`tentative`: maybe), optionally for a role.
#[tauri::command]
async fn event_rsvp(guild_id: String, event_id: String, role: Option<String>, tentative: bool, v: State<'_, Arc<Views>>) -> UiResult<Done> {
    let src = v.src.clone();
    blocking(move || views::rsvp(src.as_ref(), &guild_id, &event_id, role.as_deref(), tentative)).await
}

/// Withdraw an event sign-up.
#[tauri::command]
async fn event_unrsvp(guild_id: String, event_id: String, v: State<'_, Arc<Views>>) -> UiResult<Done> {
    let src = v.src.clone();
    blocking(move || views::unrsvp(src.as_ref(), &guild_id, &event_id)).await
}

/// Join a role's waitlist.
#[tauri::command]
async fn event_waitlist_join(guild_id: String, event_id: String, role: String, v: State<'_, Arc<Views>>) -> UiResult<Done> {
    let src = v.src.clone();
    blocking(move || views::waitlist_join(src.as_ref(), &guild_id, &event_id, &role)).await
}

/// Leave an event's waitlist.
#[tauri::command]
async fn event_waitlist_leave(guild_id: String, event_id: String, v: State<'_, Arc<Views>>) -> UiResult<Done> {
    let src = v.src.clone();
    blocking(move || views::waitlist_leave(src.as_ref(), &guild_id, &event_id)).await
}

/// Take a Crew Board job.
#[tauri::command]
async fn job_take(guild_id: String, job_id: String, v: State<'_, Arc<Views>>) -> UiResult<Done> {
    let src = v.src.clone();
    blocking(move || views::job_take(src.as_ref(), &guild_id, &job_id)).await
}

/// Leave a Crew Board job's crew.
#[tauri::command]
async fn job_leave(guild_id: String, job_id: String, v: State<'_, Arc<Views>>) -> UiResult<Done> {
    let src = v.src.clone();
    blocking(move || views::job_leave(src.as_ref(), &guild_id, &job_id)).await
}

/// Pick an item in a loot session.
#[tauri::command]
async fn loot_pick(guild_id: String, session_id: String, item_id: String, v: State<'_, Arc<Views>>) -> UiResult<Done> {
    let src = v.src.clone();
    blocking(move || views::loot_pick(src.as_ref(), &guild_id, &session_id, &item_id)).await
}

/// The per-area alert switches.
#[tauri::command]
fn get_alerts(settings: State<'_, AppSettings>) -> UiResult<Alerts> {
    Ok(settings_now(&settings)?.alerts)
}

/// Switch one area's alerts on or off (`area`: events, jobs, market, loot,
/// notices, sos, party, allies). Returns every switch.
#[tauri::command]
fn set_alert(area: String, on: bool, settings: State<'_, AppSettings>, live: State<'_, LiveCell>) -> UiResult<Alerts> {
    let a = Area::parse(&area).ok_or_else(UiError::invalid)?;
    let saved = save_settings(&settings, |s| {
        s.alerts.set(a, on);
        Ok(())
    })
    .map(|s| s.alerts)?;
    if a == Area::Events {
        refresh_clock(&live);
    }
    Ok(saved)
}

// ── In-game overlay ─────────────────────────────────────────────────────────

/// The overlay's state: whether the game runs (from the game watcher's own
/// start/stop events), whether its window is being built, and the hub's
/// banner sink (open only while an overlay page listens).
struct OverlayState {
    game_running: AtomicBool,
    building: AtomicBool,
    banner: Arc<BannerSink>,
    /// The drawer is open: `Some(window that had the foreground when it
    /// opened)`, handed back when it closes.
    drawer: Mutex<Option<isize>>,
    /// The SOS key's arm/confirm state.
    sos_arm: Mutex<SosArm>,
    /// Picking the mining area: the window covers its monitor (drawer open).
    picking: AtomicBool,
}

impl OverlayState {
    fn new(banner: Arc<BannerSink>) -> Self {
        Self { game_running: AtomicBool::new(false), building: AtomicBool::new(false), banner, drawer: Mutex::new(None), sos_arm: Mutex::new(SosArm::default()), picking: AtomicBool::new(false) }
    }
    fn drawer_open(&self) -> bool {
        self.drawer.lock().map(|d| d.is_some()).unwrap_or(false)
    }
}

/// Run [`sync_overlay`] on the main thread (windows are made there), and
/// [`sync_hotkeys`] on the blocking pool: the hotkeys follow the overlay.
fn request_overlay_sync(app: &AppHandle) {
    let h = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        // Posted from the blocking pool, so it always waits its turn on the
        // event loop. Called on the main thread, `run_on_main_thread` runs
        // at once instead: a sync command (the overlay switch, the theme,
        // Reset) then built or destroyed the overlay's web view inside the
        // main window's own call, which left it half-built and the app
        // frozen (the maintainer's in-game test, Dec 22).
        let o = h.clone();
        let _ = h.run_on_main_thread(move || sync_overlay(&o));
        sync_hotkeys(&h);
        sync_mining(&h);
    });
}

// ── In-game hotkeys (Phase 2b) ──────────────────────────────────────────────

/// The ONE hotkey service, and a lock that runs one [`sync_hotkeys`] at a
/// time (each reads the state anew, so the last one wins).
struct Keys {
    svc: HotkeyService,
    sync: Mutex<()>,
}

/// The channel folders whose key bindings are checked: the running game's
/// channel if known, else every channel folder of the install.
fn game_channels(app: &AppHandle, running_only: bool) -> Option<Vec<(&'static str, std::path::PathBuf)>> {
    let g = app.try_state::<Arc<GameServices>>()?;
    let root = g.root()?;
    let all = game::channel_dirs(&root);
    if running_only {
        if let Some(c) = g.presence().status().game.channel {
            let only: Vec<_> = all.iter().filter(|(n, _)| n.eq_ignore_ascii_case(&c)).cloned().collect();
            if !only.is_empty() {
                return Some(only);
            }
        }
    }
    Some(all)
}

/// Make the hotkey thread match the game and the overlay switch: running
/// (with the settings' bindings, minus any the game itself uses) while the
/// game runs with the overlay on, stopped otherwise. Blocking pool only
/// (reads the game's actionmaps.xml).
fn sync_hotkeys(app: &AppHandle) {
    let (Some(st), Some(settings), Some(keys)) = (app.try_state::<Arc<OverlayState>>(), app.try_state::<AppSettings>(), app.try_state::<Arc<Keys>>()) else { return };
    let _one = keys.sync.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(s) = settings_now(&settings) else { return };
    let want = overlay::wanted(&s.overlay, st.game_running.load(Ordering::SeqCst)) && REMOVING.get().is_none();
    if !want {
        keys.svc.stop();
        if let Ok(mut a) = st.sos_arm.lock() {
            a.reset();
        }
        return;
    }
    let channels = game_channels(app, true).unwrap_or_default();
    let list: Vec<(HotkeyAction, Binding, Option<String>)> = HotkeyAction::BINDABLE
        .into_iter()
        .filter_map(|a| {
            let b = s.hotkeys.binding(a)?;
            Some((a, b, actionmaps::clash_in(&channels, &b).map(|(_, action)| action)))
        })
        .collect();
    if let Err(e) = keys.svc.start(&list) {
        eprintln!("hotkeys: could not start: {e}");
    }
}

/// A hotkey was pressed (on the hotkey thread: hand off at once).
fn on_hotkey(app: &AppHandle, a: HotkeyAction) {
    match a {
        HotkeyAction::Drawer | HotkeyAction::Close => {
            let h = app.clone();
            let _ = app.run_on_main_thread(move || set_drawer(&h, if a == HotkeyAction::Close { Some(false) } else { None }));
        }
        HotkeyAction::Sos => sos_hotkey(app),
        HotkeyAction::Mining => {
            let h = app.clone();
            tauri::async_runtime::spawn_blocking(move || {
                let _ = toggle_mining(&h);
            });
        }
    }
}

/// CI only (`ui-demo`): a line on stderr the workflow waits for.
#[cfg(feature = "ui-demo")]
fn demo_signal(line: &str) {
    eprintln!("demo-hotkey: {line}");
}
#[cfg(not(feature = "ui-demo"))]
fn demo_signal(_: &str) {}

/// Open (`Some(true)`), close (`Some(false)`) or toggle (`None`) the
/// overlay drawer. Main thread only.
///
/// Open: the window grows to the drawer, takes the mouse
/// (`set_ignore_cursor_events(false)`) and the keyboard (focusable, brought
/// to the foreground), the page is told, and Escape is registered. The
/// window that had the foreground (the game) is recorded. Close: the
/// reverse, and the foreground goes back to that window if the overlay
/// still has it (never taken from a window the player switched to).
fn set_drawer(app: &AppHandle, want: Option<bool>) {
    let (Some(st), Some(settings), Some(keys)) = (app.try_state::<Arc<OverlayState>>(), app.try_state::<AppSettings>(), app.try_state::<Arc<Keys>>()) else { return };
    let Some(w) = app.get_webview_window(overlay::LABEL) else {
        if let Ok(mut d) = st.drawer.lock() {
            *d = None;
        }
        return;
    };
    let Ok(s) = settings_now(&settings) else { return };
    let Ok(mut d) = st.drawer.lock() else { return };
    let open = want.unwrap_or(d.is_none());
    if open == d.is_some() {
        return;
    }
    #[cfg(windows)]
    let hwnd = w.hwnd().map(|h| h.0 as isize).unwrap_or(0);
    if open {
        #[cfg(windows)]
        let prev = overlay::foreground_window();
        #[cfg(not(windows))]
        let prev = 0;
        *d = Some(prev);
        drop(d);
        place_overlay(app, &w, &s.overlay, true);
        if let Err(e) = w.set_ignore_cursor_events(false).and_then(|_| w.set_focusable(true)) {
            eprintln!("overlay: drawer could not take the mouse: {e}");
        }
        // Tao re-applies the window's styles from its own flags, which never
        // saw the overlay shown (it is shown by winsys, without activation):
        // show it again so the style change cannot leave it hidden.
        #[cfg(windows)]
        {
            overlay::show_without_focus(hwnd);
            if !overlay::set_foreground(hwnd) {
                eprintln!("overlay: drawer opened without the foreground");
            }
        }
        st.banner.push(&OverlayPush::Drawer { open: true });
        keys.svc.set_escape(true);
        demo_signal("drawer open");
    } else {
        let prev = d.take().unwrap_or(0);
        drop(d);
        if st.picking.swap(false, Ordering::SeqCst) {
            st.banner.push(&OverlayPush::Pick { open: false });
        }
        st.banner.push(&OverlayPush::Drawer { open: false });
        // Never leave a window that catches clicks: if this fails, the
        // overlay goes (it is rebuilt at the next game start).
        if let Err(e) = w.set_focusable(false).and_then(|_| w.set_ignore_cursor_events(true)) {
            eprintln!("overlay: drawer could not be made click-through again: {e}");
            let _ = w.destroy();
            return;
        }
        #[cfg(windows)]
        {
            // Layered again (attributes needed to be drawn) and shown again
            // without activation (see opening).
            if !overlay::show_without_focus(hwnd) {
                eprintln!("overlay: drawer closed, but not every window call succeeded");
            }
            let fg = overlay::foreground_window();
            if prev != 0 && prev != hwnd && (fg == hwnd || fg == 0) && !overlay::set_foreground(prev) {
                eprintln!("overlay: the foreground could not be handed back");
            }
        }
        #[cfg(not(windows))]
        let _ = prev;
        place_overlay(app, &w, &s.overlay, false);
        keys.svc.set_escape(false);
        demo_signal("drawer closed");
    }
}

/// The SOS key: first press arms (the banner says so, with the real
/// binding), a second press within 3 s sends through the same two steps as
/// the window's button (`prepare`, then `send` with its token): kind plain,
/// place, system and game server from the Game.log, never the in-game name
/// (the window's "share my in-game name" box starts unticked and is not
/// saved). With a call already open, ASOP takes it as an update ("again").
fn sos_hotkey(app: &AppHandle) {
    let (Some(st), Some(settings), Some(sos)) = (app.try_state::<Arc<OverlayState>>(), app.try_state::<AppSettings>(), app.try_state::<Arc<Sos>>()) else { return };
    let key = settings_now(&settings).map(|s| s.hotkeys.sos).unwrap_or_default();
    let press = st.sos_arm.lock().map(|mut a| a.press(Instant::now())).unwrap_or(SosPress::Busy);
    match press {
        SosPress::Busy => {}
        SosPress::Armed => {
            st.banner.push(&OverlayPush::Sos { state: "armed", text: hotkeys::sos_armed_text(&key), seconds: overlay::SOS_ARMED_SECONDS });
            demo_signal("sos armed");
        }
        SosPress::Send => {
            st.banner.push(&OverlayPush::Sos { state: "sending", text: "Sending your SOS...".into(), seconds: overlay::BANNER_SECONDS });
            let (st, sos, h) = (st.inner().clone(), sos.inner().clone(), app.clone());
            tauri::async_runtime::spawn_blocking(move || {
                let r = sos.prepare(false).and_then(|d| sos.send(&d.token, "", &d.place, "", false));
                if let Ok(mut a) = st.sos_arm.lock() {
                    a.done();
                }
                let (state, text) = match r {
                    Ok(done) => ("sent", done.message),
                    Err(e) => ("failed", format!("SOS not sent: {}", e.message)),
                };
                demo_signal(&format!("sos {state}"));
                st.banner.push(&OverlayPush::Sos { state, text, seconds: overlay::BANNER_SECONDS });
                if let Some(slot) = h.try_state::<PushSlot>() {
                    slot.send(Push::Refetch { areas: vec!["sos"] });
                }
            });
        }
    }
}

/// Settings' Hotkeys block.
fn hotkeys_view(app: &AppHandle, s: &Settings) -> HotkeysView {
    let keys = app.try_state::<Arc<Keys>>();
    let items = HotkeyAction::BINDABLE
        .into_iter()
        .map(|a| {
            let state = keys.as_ref().map_or(KeyState::Off, |k| k.svc.state(a));
            hotkeys::item(a, s.hotkeys.get(a).unwrap_or_default(), &state)
        })
        .collect();
    let note = if game_channels(app, false).is_some() { hotkeys::CLASH_NOTE } else { hotkeys::NO_GAME_NOTE };
    HotkeysView { items, note: note.to_owned() }
}

/// Main window: the hotkeys and whether each works.
#[tauri::command]
fn get_hotkeys(app: AppHandle, settings: State<'_, AppSettings>) -> UiResult<HotkeysView> {
    let s = settings_now(&settings)?;
    Ok(hotkeys_view(&app, &s))
}

/// Main window: set one hotkey (`which`: `drawer`, `sos` or `mining`). Refused if it
/// does not parse, is the other key, or the game binds the same keys (in
/// any channel's actionmaps.xml, read-only). Re-registers at once while the
/// game runs.
#[tauri::command]
async fn set_hotkey(which: String, binding: String, app: AppHandle) -> UiResult<HotkeysView> {
    let a = HotkeyAction::parse_bindable(&which).ok_or_else(UiError::invalid)?;
    let b = Binding::parse(&binding).map_err(|e| UiError { code: "invalid", message: e.to_string() })?;
    let h = app.clone();
    let clash = blocking(move || Ok(actionmaps::clash_in(&game_channels(&h, false).unwrap_or_default(), &b))).await?;
    if let Some((channel, action)) = clash {
        return Err(UiError { code: "clash", message: format!("{} ({channel})", hotkeys::clash_text(&b.to_string(), &action)) });
    }
    let settings = app.state::<AppSettings>();
    let s = save_settings(&settings, |s| {
        s.set_hotkey(a, &b.to_string()).map(|_| ()).map_err(|e| match e {
            asop_core::settings::SettingsError::SameHotkey => UiError { code: "same", message: "Each hotkey must be different.".into() },
            other => UiError { code: "invalid", message: other.to_string() },
        })
    })?;
    request_overlay_sync(&app);
    Ok(hotkeys_view(&app, &s))
}

/// Overlay window: close the drawer (its Close button; Escape and the
/// drawer key go through the hotkey thread).
#[tauri::command]
fn overlay_drawer_close(window: tauri::Window, app: AppHandle) -> UiResult<()> {
    from_overlay(&window)?;
    // Queued from the blocking pool, never run inside the overlay's own call
    // (see `request_overlay_sync`): closing the drawer may destroy the overlay.
    let h = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let o = h.clone();
        let _ = h.run_on_main_thread(move || set_drawer(&o, Some(false)));
    });
    Ok(())
}

/// Make the overlay window match the game and the switch: build it, move it
/// and tell its page the new look, or destroy it. Main thread only; safe to
/// call any number of times.
fn sync_overlay(app: &AppHandle) {
    let (Some(st), Some(settings)) = (app.try_state::<Arc<OverlayState>>(), app.try_state::<AppSettings>()) else { return };
    let Ok(s) = settings_now(&settings) else { return };
    let want = overlay::wanted(&s.overlay, st.game_running.load(Ordering::SeqCst)) && REMOVING.get().is_none();
    match (want, app.get_webview_window(overlay::LABEL)) {
        (false, Some(w)) => {
            if let Err(e) = w.destroy() {
                eprintln!("overlay: could not be closed: {e}");
            }
        }
        (true, Some(w)) => {
            let drawer = st.drawer_open();
            place_overlay(app, &w, &s.overlay, drawer);
            st.banner.push(&OverlayPush::Layout { layout: Layout::of(&s.theme, &s.overlay, &s.hotkeys) });
        }
        (true, None) => build_overlay(app, &st, &s.overlay),
        (false, None) => {}
    }
}

/// Build the overlay window: no frame, see-through, always on top, not in
/// the taskbar, never focusable, click-through. Built HIDDEN (as the main
/// window, see `open_main_window`) and shown only once it ignores the mouse
/// and sits where it belongs, without activating it. If anything fails it
/// is logged and the app carries on without an overlay.
fn build_overlay(app: &AppHandle, st: &OverlayState, o: &OverlaySettings) {
    if st.building.swap(true, Ordering::SeqCst) {
        return; // building pumps messages; the build in progress re-syncs when done
    }
    let built = WebviewWindowBuilder::new(app, overlay::LABEL, WebviewUrl::App(overlay::PAGE.into()))
        .title(overlay::TITLE)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .focused(false)
        .focusable(false)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .visible(false)
        .build();
    st.building.store(false, Ordering::SeqCst);
    let w = match built {
        Ok(w) => w,
        Err(e) => {
            eprintln!("overlay: could not be created: {e}");
            return;
        }
    };
    // Never show a window that could catch the player's clicks.
    if let Err(e) = w.set_ignore_cursor_events(true) {
        eprintln!("overlay: could not be made click-through: {e}");
        let _ = w.destroy();
        return;
    }
    place_overlay(app, &w, o, false);
    #[cfg(windows)]
    match w.hwnd() {
        Ok(h) => {
            if !overlay::show_without_focus(h.0 as isize) {
                eprintln!("overlay: shown, but not every window call succeeded");
            }
            // Built while the mining reader already runs: out of its copies too.
            if app.try_state::<Arc<Mining>>().is_some_and(|m| m.svc.is_running()) {
                let _ = overlay::exclude_from_capture(h.0 as isize, true);
            }
        }
        Err(e) => {
            eprintln!("overlay: no window handle: {e}");
            let _ = w.destroy();
            return;
        }
    }
    #[cfg(not(windows))]
    let _ = w.show();
    // The game may have stopped, or the switch gone off, while it was built.
    sync_overlay(app);
}

/// Move and size the overlay onto its monitor (physical pixels, clamped);
/// bigger while the drawer is open.
fn place_overlay(app: &AppHandle, w: &WebviewWindow, o: &OverlaySettings, drawer: bool) {
    let monitors = app.available_monitors().unwrap_or_default();
    let primary = app.primary_monitor().ok().flatten();
    let pi = primary.and_then(|p| monitors.iter().position(|m| m.position() == p.position() && m.size() == p.size()));
    let Some(i) = overlay::pick_monitor(o.monitor, monitors.len(), pi) else { return };
    let m = &monitors[i];
    let area = MonitorArea { x: m.position().x, y: m.position().y, width: m.size().width, height: m.size().height, scale: m.scale_factor() };
    let picking = app.try_state::<Arc<OverlayState>>().is_some_and(|st| st.picking.load(Ordering::SeqCst));
    let r = if picking {
        overlay::Rect { x: area.x, y: area.y, width: area.width, height: area.height }
    } else if drawer {
        overlay::place_drawer(o, &area)
    } else {
        overlay::place(o, &area)
    };
    // Position first: crossing to a monitor of another DPI resizes the window.
    if let Err(e) = w.set_position(PhysicalPosition::new(r.x, r.y)).and_then(|_| w.set_size(PhysicalSize::new(r.width, r.height))) {
        eprintln!("overlay: could not be placed: {e}");
    }
}

fn overlay_view(app: &AppHandle, o: OverlaySettings) -> OverlayView {
    let primary = app.primary_monitor().ok().flatten();
    let monitors = app
        .available_monitors()
        .unwrap_or_default()
        .iter()
        .enumerate()
        .map(|(i, m)| MonitorView {
            index: i as u32,
            width: m.size().width,
            height: m.size().height,
            primary: primary.as_ref().is_some_and(|p| p.position() == m.position() && p.size() == m.size()),
        })
        .collect();
    OverlayView { overlay: o, monitors }
}

/// Main window: the overlay's switch and layout, and the monitors.
#[tauri::command]
fn get_overlay(app: AppHandle, settings: State<'_, AppSettings>) -> UiResult<OverlayView> {
    Ok(overlay_view(&app, settings_now(&settings)?.overlay))
}

/// Main window: set the overlay's switch and layout (refused if out of
/// range). Off destroys the overlay at once; on while the game runs builds it.
#[tauri::command]
fn set_overlay(overlay: OverlaySettings, app: AppHandle, settings: State<'_, AppSettings>) -> UiResult<OverlayView> {
    let s = save_settings(&settings, |s| s.set_overlay(overlay).map_err(|_| UiError::invalid()))?;
    request_overlay_sync(&app);
    Ok(overlay_view(&app, s.overlay))
}

/// Refuse a call that does not come from the overlay window (its capability
/// already allows these commands to it alone; this is a second lock).
fn from_overlay(window: &tauri::Window) -> UiResult<()> {
    if window.label() == overlay::LABEL {
        Ok(())
    } else {
        Err(UiError::invalid())
    }
}

/// Overlay window: its look (theme, banner opacity, seconds an item stays).
#[tauri::command]
fn overlay_layout(window: tauri::Window, settings: State<'_, AppSettings>) -> UiResult<Layout> {
    from_overlay(&window)?;
    let s = settings_now(&settings)?;
    Ok(Layout::of(&s.theme, &s.overlay, &s.hotkeys))
}

/// Overlay window: the channel for banner items and look changes. Dropped
/// when the overlay window is destroyed.
#[tauri::command]
fn overlay_subscribe(on_push: Channel<OverlayPush>, window: tauri::Window, st: State<'_, Arc<OverlayState>>) -> UiResult<()> {
    from_overlay(&window)?;
    st.banner.open(move |p| {
        let _ = on_push.send(p.clone());
    });
    // CI only: `--demo-overlay` sends the demo SOS calls through the hub, so
    // the screenshot shows real banner items.
    #[cfg(feature = "ui-demo")]
    if std::env::args().any(|a| a == "--demo-overlay") {
        if let Some(cell) = window.try_state::<LiveCell>() {
            run_fetches(&cell, vec![Fetch::Help]);
        }
    }
    Ok(())
}

// ── Mining signature reader (Phase 2c) ──────────────────────────────────────

/// The ONE mining reader and what the window and drawer show of it.
struct Mining {
    svc: MiningService,
    /// The last reading this session (memory only).
    last: Mutex<Option<Reading>>,
    /// Why it is not reading, or the rock list is missing.
    problem: Mutex<Option<String>>,
    /// It stopped itself on an error: not started again until the player
    /// switches it on again, picks an area, or the game starts again.
    failed: AtomicBool,
    /// One [`sync_mining`] at a time.
    sync: Mutex<()>,
}

/// CI only (`ui-demo`): a line on stderr the workflow waits for.
#[cfg(feature = "ui-demo")]
fn demo_mining(line: &str) {
    eprintln!("demo-mining: {line}");
}
#[cfg(not(feature = "ui-demo"))]
fn demo_mining(_: &str) {}

/// Leave the overlay window out of screen copies (or put it back).
fn exclude_overlay_from_capture(app: &AppHandle, exclude: bool) {
    #[cfg(windows)]
    if let Some(Ok(h)) = app.get_webview_window(overlay::LABEL).map(|w| w.hwnd()) {
        if !overlay::exclude_from_capture(h.0 as isize, exclude) {
            eprintln!("overlay: could not change capture exclusion");
        }
    }
    #[cfg(not(windows))]
    let _ = (app, exclude);
}

/// Where the area is on the screen now (its monitor may be gone).
fn mining_rect(app: &AppHandle, r: &mining::Region) -> Option<mining::ScreenRect> {
    let monitors = app.available_monitors().ok()?;
    let corners: Vec<(i32, i32)> = monitors.iter().map(|m| (m.position().x, m.position().y)).collect();
    let m = monitors.get(mining::region_monitor(r, &corners)?)?;
    mining::clamp_region(r, m.position().x, m.position().y, m.size().width, m.size().height)
}

fn mining_view(app: &AppHandle) -> MiningView {
    let s = app.try_state::<AppSettings>().and_then(|st| settings_now(&st).ok()).unwrap_or_default();
    let (running, last, problem) = match app.try_state::<Arc<Mining>>() {
        Some(m) => (m.svc.is_running(), m.last.lock().ok().and_then(|l| l.clone()), m.problem.lock().ok().and_then(|p| p.clone())),
        None => (false, None, None),
    };
    MiningView { enabled: s.mining.enabled, region: s.mining.region, hotkey: s.hotkeys.mining, running, last, problem }
}

/// Tell the drawer and the main window that the reader changed.
fn push_mining(app: &AppHandle) {
    if let Some(st) = app.try_state::<Arc<OverlayState>>() {
        st.banner.push(&OverlayPush::Mining { mining: mining_view(app) });
    }
    if let Some(slot) = app.try_state::<PushSlot>() {
        slot.send(Push::Refetch { areas: vec!["settings"] });
    }
}

fn mining_banner(app: &AppHandle, title: String, body: String) {
    if let Some(st) = app.try_state::<Arc<OverlayState>>() {
        st.banner.push(&OverlayPush::Banner { banner: Banner { area: "mining", title, body, urgent: false } });
    }
}

/// The reader thread's reports (on that thread: short work only).
fn on_mining(app: &AppHandle, e: MiningEvent) {
    let Some(m) = app.try_state::<Arc<Mining>>() else { return };
    match e {
        MiningEvent::Reading(r) => {
            demo_mining(&format!("read={} match={}", r.value, r.summary));
            mining_banner(app, mining::banner_title(&r), r.summary.clone());
            if let Ok(mut l) = m.last.lock() {
                *l = Some(r);
            }
        }
        MiningEvent::NoData(msg) => {
            demo_mining(&format!("no data: {msg}"));
            mining_banner(app, "Mining reader".into(), msg.clone());
            if let Ok(mut p) = m.problem.lock() {
                *p = Some(msg);
            }
        }
        MiningEvent::Failed(msg) => {
            demo_mining(&format!("failed: {msg}"));
            eprintln!("mining: stopped on an error");
            m.failed.store(true, Ordering::SeqCst);
            mining_banner(app, "Mining reader stopped".into(), msg.clone());
            if let Ok(mut p) = m.problem.lock() {
                *p = Some(msg);
            }
        }
    }
    push_mining(app);
}

/// Make the reader match the game, the switch and the area: running while
/// the game runs with the switch on and an area on a monitor that exists,
/// stopped otherwise. Blocking pool only (waits for the thread to end).
fn sync_mining(app: &AppHandle) {
    let (Some(st), Some(settings), Some(m)) = (app.try_state::<Arc<OverlayState>>(), app.try_state::<AppSettings>(), app.try_state::<Arc<Mining>>()) else { return };
    let _one = m.sync.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(s) = settings_now(&settings) else { return };
    let want = st.game_running.load(Ordering::SeqCst) && s.mining.enabled && REMOVING.get().is_none();
    let rect = s.mining.region.and_then(|r| mining_rect(app, &r));
    let was = m.svc.is_running();
    match (want, rect) {
        (true, Some(rect)) if !m.failed.load(Ordering::SeqCst) => {
            if !m.svc.reads(rect) {
                if let Ok(mut p) = m.problem.lock() {
                    *p = None;
                }
                if let Err(e) = m.svc.start(rect) {
                    eprintln!("mining: could not start: {e}");
                }
            }
        }
        (true, None) => {
            m.svc.stop();
            if let Ok(mut p) = m.problem.lock() {
                *p = Some(if s.mining.region.is_none() { "Pick the area where the scan number shows." } else { "The picked area is not on any screen now. Pick it again." }.to_owned());
            }
        }
        _ => m.svc.stop(),
    }
    // While the reader runs, the overlay is left out of screen copies, so
    // its own banner can never be read as the scan number.
    exclude_overlay_from_capture(app, m.svc.is_running());
    if was != m.svc.is_running() {
        demo_mining(if was { "stopped" } else { "started" });
        push_mining(app);
    }
}

/// Switch the reader on or off (main window, drawer, hotkey). Blocking pool.
fn set_mining_on(app: &AppHandle, on: bool) -> UiResult<MiningView> {
    let settings = app.state::<AppSettings>();
    save_settings(&settings, |s| {
        s.set_mining_enabled(on);
        Ok(())
    })?;
    if let Some(m) = app.try_state::<Arc<Mining>>() {
        if on {
            m.failed.store(false, Ordering::SeqCst);
        }
    }
    sync_mining(app);
    push_mining(app);
    Ok(mining_view(app))
}

/// The mining key: toggle, and say so on the banner.
fn toggle_mining(app: &AppHandle) -> UiResult<MiningView> {
    let on = !settings_now(&app.state::<AppSettings>())?.mining.enabled;
    let v = set_mining_on(app, on)?;
    let body = match (on, v.region.is_some()) {
        (true, true) => "Reading the scan number.",
        (true, false) => "Pick the area first (drawer > Mining).",
        (false, _) => "Switched off.",
    };
    mining_banner(app, format!("Mining reader {}", if on { "on" } else { "off" }), body.into());
    demo_mining(if on { "toggled on" } else { "toggled off" });
    Ok(v)
}

/// Start picking the area: the drawer opens and the overlay grows over its
/// whole monitor; the page shows a see-through layer to drag a box on.
/// Main thread only. Fails if the overlay is not up (the game is not running).
fn start_pick(app: &AppHandle) -> UiResult<()> {
    let (Some(st), Some(settings)) = (app.try_state::<Arc<OverlayState>>(), app.try_state::<AppSettings>()) else { return Err(UiError::invalid()) };
    let Some(w) = app.get_webview_window(overlay::LABEL) else {
        return Err(UiError::failed("Start the game first: the area is picked over the game, on the overlay."));
    };
    st.picking.store(true, Ordering::SeqCst);
    set_drawer(app, Some(true));
    let s = settings_now(&settings)?;
    place_overlay(app, &w, &s.overlay, true);
    st.banner.push(&OverlayPush::Pick { open: true });
    Ok(())
}

/// The overlay's monitor (index, origin, size, scale), as `place_overlay` picks it.
fn overlay_monitor(app: &AppHandle, o: &OverlaySettings) -> Option<(u32, MonitorArea)> {
    let monitors = app.available_monitors().ok()?;
    let primary = app.primary_monitor().ok().flatten();
    let pi = primary.and_then(|p| monitors.iter().position(|m| m.position() == p.position() && m.size() == p.size()));
    let i = overlay::pick_monitor(o.monitor, monitors.len(), pi)?;
    let m = &monitors[i];
    Some((i as u32, MonitorArea { x: m.position().x, y: m.position().y, width: m.size().width, height: m.size().height, scale: m.scale_factor() }))
}

/// End picking: save the dragged box (if any) as the area, shrink back to
/// the drawer. Main thread only.
fn end_pick(app: &AppHandle, area: Option<Drag>) -> UiResult<MiningView> {
    let (Some(st), Some(settings)) = (app.try_state::<Arc<OverlayState>>(), app.try_state::<AppSettings>()) else { return Err(UiError::invalid()) };
    if !st.picking.swap(false, Ordering::SeqCst) {
        return Err(UiError::invalid());
    }
    st.banner.push(&OverlayPush::Pick { open: false });
    let s = settings_now(&settings)?;
    if let Some(w) = app.get_webview_window(overlay::LABEL) {
        place_overlay(app, &w, &s.overlay, st.drawer_open());
    }
    if let Some(d) = area {
        let (i, m) = overlay_monitor(app, &s.overlay).ok_or_else(|| UiError::failed("The overlay's monitor is gone."))?;
        let mut r = mining::region_from_drag(i, d, m.scale, (m.width, m.height)).ok_or_else(|| UiError::failed("That box is too small. Drag around the scan number."))?;
        r.origin = Some([m.x, m.y]);
        save_settings(&settings, |s| s.set_mining_region(Some(r)).map_err(|_| UiError::invalid()))?;
        if let Some(mm) = app.try_state::<Arc<Mining>>() {
            mm.failed.store(false, Ordering::SeqCst);
        }
        let h = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            sync_mining(&h);
            push_mining(&h);
        });
    }
    Ok(mining_view(app))
}

/// Main window: the mining reader's switch, area, key and last reading.
#[tauri::command]
fn get_mining(app: AppHandle) -> UiResult<MiningView> {
    Ok(mining_view(&app))
}

/// Main window: switch the reader on or off; `forget_area` clears the area.
#[tauri::command]
async fn set_mining(enabled: bool, forget_area: bool, app: AppHandle) -> UiResult<MiningView> {
    if forget_area {
        let settings = app.state::<AppSettings>();
        save_settings(&settings, |s| s.set_mining_region(None).map_err(|_| UiError::invalid()))?;
    }
    blocking(move || set_mining_on(&app, enabled)).await
}

/// Main window: "Pick the area" (on the overlay, over the game).
#[tauri::command]
async fn mining_pick(app: AppHandle) -> UiResult<Done> {
    let (tx, rx) = std::sync::mpsc::channel();
    let h = app.clone();
    app.run_on_main_thread(move || {
        let _ = tx.send(start_pick(&h));
    })
    .map_err(|_| UiError::failed("The overlay is not available."))?;
    blocking(move || rx.recv().unwrap_or_else(|_| Err(UiError::failed("The overlay is not available.")))).await?;
    Ok(Done { message: "Drag a box around the scan number on the overlay. Escape cancels.".to_owned() })
}

/// Overlay window, one command for the drawer's Mining panel and the
/// picker: `status`, `toggle`, `pick`, `pickDone` (with `area`, CSS pixels
/// of the full-monitor page) and `pickCancel`. Refused from any other window.
#[tauri::command]
async fn overlay_mining(action: String, area: Option<Drag>, window: tauri::Window, app: AppHandle) -> UiResult<MiningView> {
    from_overlay(&window)?;
    match action.as_str() {
        "status" => Ok(mining_view(&app)),
        "toggle" => blocking(move || toggle_mining(&app)).await,
        "pick" | "pickDone" | "pickCancel" => {
            let (tx, rx) = std::sync::mpsc::channel();
            let h = app.clone();
            let a = action.clone();
            app.run_on_main_thread(move || {
                let r = match a.as_str() {
                    "pick" => start_pick(&h).map(|_| mining_view(&h)),
                    "pickDone" => end_pick(&h, area),
                    _ => end_pick(&h, None),
                };
                let _ = tx.send(r);
            })
            .map_err(|_| UiError::invalid())?;
            blocking(move || rx.recv().unwrap_or_else(|_| Err(UiError::invalid()))).await
        }
        _ => Err(UiError::invalid()),
    }
}

// ── SOS and party ───────────────────────────────────────────────────────────

/// The SOS view: the player's call and the calls they can see. `force`
/// asks ASOP even if it said "not enabled" a moment ago.
#[tauri::command]
async fn sos_status(force: bool, live: State<'_, Arc<Sos>>) -> UiResult<HelpPanel> {
    let sos = live.inner().clone();
    blocking(move || sos.help_view(force)).await
}

/// Step 1 of an SOS: a one-time confirm token and what the call will carry.
#[tauri::command]
fn sos_prepare(open_call: bool, live: State<'_, Arc<Sos>>) -> UiResult<SosDraft> {
    live.prepare(open_call)
}

/// Step 2: send the SOS. Refused unless `token` is the one `sos_prepare`
/// just gave (once only).
#[tauri::command]
async fn sos_send(token: String, kind: String, place: String, ship: String, share_handle: bool, live: State<'_, Arc<Sos>>) -> UiResult<Done> {
    let sos = live.inner().clone();
    blocking(move || sos.send(&token, &kind, &place, &ship, share_handle)).await
}

/// Change the player's open SOS.
#[tauri::command]
async fn sos_update(kind: String, place: String, ship: String, live: State<'_, Arc<Sos>>) -> UiResult<Done> {
    let sos = live.inner().clone();
    blocking(move || sos.update(&kind, &place, &ship)).await
}

/// Cancel the player's SOS.
#[tauri::command]
async fn sos_cancel(live: State<'_, Arc<Sos>>) -> UiResult<Done> {
    let sos = live.inner().clone();
    blocking(move || sos.cancel()).await
}

/// "On my way" to a call.
#[tauri::command]
async fn sos_on_my_way(call_id: String, live: State<'_, Arc<Sos>>) -> UiResult<Done> {
    let sos = live.inner().clone();
    blocking(move || sos.on_my_way(&call_id)).await
}

/// The Party panel (also starts or stops the heartbeat to match ASOP).
#[tauri::command]
async fn party_status(force: bool, live: State<'_, Arc<Sos>>) -> UiResult<PartyPanel> {
    let sos = live.inner().clone();
    blocking(move || sos.party_view(force)).await
}

macro_rules! party_command {
    ($(#[$doc:meta])* $name:ident ( $($arg:ident : $ty:ty),* ) => |$sos:ident| $body:expr) => {
        $(#[$doc])*
        #[tauri::command]
        async fn $name($($arg: $ty,)* live: State<'_, Arc<Sos>>) -> UiResult<Done> {
            let $sos = live.inner().clone();
            blocking(move || $body).await
        }
    };
}

party_command!(/// Make a party (private: joining asks the leader).
    party_create(private: bool) => |s| s.party_create(private));
party_command!(/// Join a party by its code (ABC-DEF).
    party_join(code: String) => |s| s.party_join(&code));
party_command!(/// Leave the party.
    party_leave() => |s| s.party_leave());
party_command!(/// End the party for everyone (leader).
    party_end() => |s| s.party_end());
party_command!(/// Make the party private or open (leader).
    party_set_private(private: bool) => |s| s.party_set_private(private));
party_command!(/// A leader action on a member (by the panel's member reference):
    /// `lead`, `squad` (with `squad`), `squadLead`, `notSquadLead`.
    party_member(member: String, action: String, squad: Option<String>) => |s| s.party_member(&member, &action, squad.as_deref()));
party_command!(/// Take a member out (leader).
    party_take_out(member: String) => |s| s.party_take_out(&member));
party_command!(/// Accept or decline an invite or a join request.
    party_answer(ask_id: String, yes: bool) => |s| s.party_answer(&ask_id, yes));

// ── Reset and removal ───────────────────────────────────────────────────────

/// Settings -> "Reset to defaults": every setting back to its first-start
/// value (theme, alert switches, selected server, game folder, show as
/// offline) and the settings folder's leftover copies removed. The sign-in
/// is kept. A manual game folder that is cleared applies at the next start.
#[tauri::command]
fn reset_settings(app: AppHandle, settings: State<'_, AppSettings>, game: State<'_, Arc<GameServices>>) -> UiResult<Done> {
    let mut current = settings.current.lock().map_err(|_| UiError::failed("Settings are unavailable."))?;
    let fresh = settings.store.reset().map_err(|_| UiError::failed("Could not reset settings."))?;
    let offline = fresh.show_as_offline;
    *current = fresh;
    drop(current);
    game.presence().set_show_as_offline(offline);
    request_overlay_sync(&app);
    Ok(Done { message: "Settings are back to their defaults.".to_owned() })
}

/// Settings -> "Remove from this PC": refused unless `confirm` is "remove".
/// Signs out, deletes everything the app stored and quits (see the module
/// notes). Returns before the app quits.
#[tauri::command]
fn remove_app_data(confirm: String, app: AppHandle) -> UiResult<Done> {
    if confirm != REMOVE_CONFIRM {
        return Err(UiError::invalid());
    }
    start_removal(&app);
    Ok(Done { message: "Removing ASOP Player's data. The app closes when it is done.".to_owned() })
}

/// Current theme id.
#[tauri::command]
fn get_theme(settings: State<'_, AppSettings>) -> String {
    settings.current.lock().map(|s| s.theme.clone()).unwrap_or_else(|_| Settings::default().theme)
}

/// Validate, apply and persist a theme id.
#[tauri::command]
fn set_theme(theme: String, app: AppHandle, settings: State<'_, AppSettings>) -> Result<(), String> {
    let mut current = settings.current.lock().map_err(|_| "settings unavailable".to_string())?;
    let mut next = current.clone();
    next.set_theme(&theme).map_err(|e| e.to_string())?;
    settings.store.save(&next).map_err(|_| "could not save settings".to_string())?;
    *current = next;
    drop(current);
    // An open overlay takes the new theme too.
    request_overlay_sync(&app);
    Ok(())
}

/// Sign-in state for the UI: `signedOut` / `signingIn` (code, page) /
/// `signedIn` (display name). Never the token.
#[tauri::command]
fn auth_status(session: State<'_, Session>) -> AuthStatus {
    #[cfg(feature = "ui-demo")]
    {
        let _ = session;
        AuthStatus::SignedIn { username: Some(asop_core::demo::Demo.username().to_owned()) }
    }
    #[cfg(not(feature = "ui-demo"))]
    session.status()
}

/// Start a device-code sign-in (or, while one runs, return it again) and open
/// its ASOP page in the default browser: ASOP signs the person in with
/// Discord there if needed, then they confirm the code. Returns the code and
/// the page (shown too, in case no browser opens); polling continues in the
/// background. Only a page `auth::is_sign_in_page` accepts is opened.
#[tauri::command]
async fn sign_in_start(session: State<'_, Session>) -> Result<SignInPrompt, String> {
    let s = session.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let prompt = s.sign_in_start().map_err(|e| e.to_string())?;
        #[cfg(windows)]
        if let Err(e) = auth::open_sign_in_page(&prompt.verify_url) {
            // The window still shows the address to copy.
            eprintln!("could not open the browser: {e}");
        }
        Ok(prompt)
    })
    .await
    .map_err(|_| "sign-in failed".to_string())?
}

/// Sign out on ASOP and delete the stored credential.
#[tauri::command]
async fn sign_out(session: State<'_, Session>) -> Result<(), String> {
    let s = session.inner().clone();
    tauri::async_runtime::spawn_blocking(move || s.sign_out())
        .await
        .map_err(|_| "sign-out failed".to_string())?
        .map_err(|e| e.to_string())
}

/// "Show me as offline" and what presence is doing (never the RSI handle).
#[tauri::command]
fn get_presence_settings(game: State<'_, Arc<GameServices>>) -> PresenceStatus {
    game.presence().status()
}

/// Switch "show me as offline" on or off, persist it, apply it.
#[tauri::command]
fn set_show_as_offline(
    on: bool,
    settings: State<'_, AppSettings>,
    game: State<'_, Arc<GameServices>>,
) -> Result<PresenceStatus, String> {
    let mut current = settings.current.lock().map_err(|_| "settings unavailable".to_string())?;
    let mut next = current.clone();
    next.show_as_offline = on;
    settings.store.save(&next).map_err(|_| "could not save settings".to_string())?;
    *current = next;
    drop(current);
    game.presence().set_show_as_offline(on);
    Ok(game.presence().status())
}

/// True while the main window is being built. Building pumps window messages
/// (WebView2 start-up), so a tray click or a second-instance forward can call
/// `open_main_window` again before the first call returns; that call must not
/// build a second "main" window.
static OPENING: AtomicBool = AtomicBool::new(false);

/// Show the main window, creating it (and its web view) if it does not exist.
///
/// The window is created HIDDEN and shown only once `build()` has returned.
/// Reason: Tauri builds the native window first, then starts WebView2 while
/// pumping window messages, and registers the window only after that. A close
/// request (the X button, WM_CLOSE) handled in that gap is for a window Tauri
/// does not know yet and is dropped: the window would stay open with its web
/// view running. Hidden during that gap, there is no X for anyone to press.
fn open_main_window(app: &AppHandle) {
    open_main_window_at(app, None);
}

/// Open the main window on `view` (a toast click). An open window is told to
/// show it over the update channel; a new one starts on it.
fn open_main_window_at(app: &AppHandle, view: Option<&'static str>) {
    if let Some(w) = app.get_webview_window(MAIN_WINDOW) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        if let (Some(view), Some(slot)) = (view, app.try_state::<PushSlot>()) {
            if slot.is_open() {
                slot.send(Push::Open { view });
            }
        }
        return;
    }
    if OPENING.swap(true, Ordering::SeqCst) {
        return; // the window under construction is shown when its build returns
    }
    let built = WebviewWindowBuilder::new(app, MAIN_WINDOW, WebviewUrl::App(main_page(view).into()))
        .title("ASOP Player")
        .inner_size(960.0, 640.0)
        .min_inner_size(640.0, 420.0)
        .center()
        .visible(false)
        .build();
    OPENING.store(false, Ordering::SeqCst);
    match built {
        Ok(w) => {
            let _ = w.show();
            let _ = w.set_focus();
        }
        Err(e) => eprintln!("could not open main window: {e}"),
    }
}

/// The main window's page. The CI-only `ui-demo` build can open one view
/// (`--demo-view=<name>`, a fixed list) for screenshots.
fn main_page(view: Option<&'static str>) -> String {
    #[cfg(feature = "ui-demo")]
    {
        let want = std::env::args().find_map(|a| a.strip_prefix("--demo-view=").map(str::to_owned));
        if let Some(v) = want.filter(|v| asop_core::notify::VIEWS.contains(&v.as_str())) {
            return format!("index.html#{v}");
        }
    }
    match view {
        Some(v) => format!("index.html#{v}"),
        None => "index.html".to_owned(),
    }
}

/// What a toast click asked for (checked by `parse_activation`).
#[cfg(windows)]
fn on_toast_click(app: &AppHandle, cell: &LiveCell, arg: &str) {
    let Some(a) = parse_activation(arg) else { return };
    let view = match a {
        Activation::Open(v) => v,
        Activation::OnMyWay(id) => {
            if let Some(l) = cell.get() {
                let sos = l.sos.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    if let Err(e) = sos.on_my_way(&id) {
                        eprintln!("on my way from a toast: {}", e.code);
                    }
                });
            }
            "sos"
        }
    };
    let h = app.clone();
    let _ = app.run_on_main_thread(move || open_main_window_at(&h, Some(view)));
}

/// CI only (`ui-demo`, Windows): `--demo-toast=<file>` shows the demo SOS
/// calls as real toasts through the hub, then writes what Windows reports
/// (notification setting, toasts of this app in the Action Center) to
/// `<file>`, for the workflow to check.
#[cfg(all(windows, feature = "ui-demo"))]
fn demo_toast_check(toasts: &Arc<asop_core::toast::WinToasts>, cell: &LiveCell) {
    let Some(out) = std::env::args().find_map(|a| a.strip_prefix("--demo-toast=").map(std::path::PathBuf::from)) else { return };
    let (toasts, cell) = (toasts.clone(), cell.clone());
    tauri::async_runtime::spawn_blocking(move || {
        std::thread::sleep(std::time::Duration::from_secs(2));
        let before = toasts.check();
        if let Some(l) = cell.get() {
            l.hub.run(Fetch::Help, &l.sos);
        }
        std::thread::sleep(std::time::Duration::from_secs(3));
        let after = toasts.check();
        let line = format!(
            "setting={} before={:?} after={:?}\n",
            after.setting, before.in_action_center, after.in_action_center
        );
        let _ = std::fs::write(out, line);
    });
}

fn main() {
    let open_at_start = std::env::args().any(|a| a == OPEN_FLAG);
    let remove_at_start = std::env::args().any(|a| a == REMOVE_FLAG);

    let app = tauri::Builder::default()
        // Must be the first plugin: a second instance exits before anything else starts.
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            if argv.iter().any(|a| a == REMOVE_FLAG) {
                start_removal(app);
            } else {
                open_main_window(app);
            }
        }))
        .invoke_handler(tauri::generate_handler![
            get_theme,
            set_theme,
            auth_status,
            sign_in_start,
            sign_out,
            get_presence_settings,
            set_show_as_offline,
            subscribe_updates,
            list_guilds,
            select_guild,
            events_list,
            event_rsvp,
            event_unrsvp,
            event_waitlist_join,
            event_waitlist_leave,
            jobs_list,
            job_take,
            job_leave,
            trades_list,
            loot_list,
            loot_pick,
            roles_list,
            notices_list,
            players_list,
            get_alerts,
            set_alert,
            sos_status,
            sos_prepare,
            sos_send,
            sos_update,
            sos_cancel,
            sos_on_my_way,
            party_status,
            party_create,
            party_join,
            party_leave,
            party_end,
            party_set_private,
            party_member,
            party_take_out,
            party_answer,
            reset_settings,
            remove_app_data,
            get_overlay,
            set_overlay,
            overlay_layout,
            overlay_subscribe,
            get_hotkeys,
            set_hotkey,
            overlay_drawer_close,
            get_mining,
            set_mining,
            mining_pick,
            overlay_mining
        ])
        // The window and its web view are destroyed on close: drop what was
        // held for it (the update channel, the server tags).
        .on_window_event(|window, event| {
            // The overlay is gone: its page no longer gets banner items.
            if window.label() == overlay::LABEL && matches!(event, WindowEvent::Destroyed) {
                if let Some(st) = window.try_state::<Arc<OverlayState>>() {
                    st.banner.close();
                    if let Ok(mut d) = st.drawer.lock() {
                        *d = None;
                    }
                }
                if let Some(k) = window.try_state::<Arc<Keys>>() {
                    k.svc.set_escape(false);
                }
            }
            if window.label() == MAIN_WINDOW && matches!(event, WindowEvent::Destroyed) {
                if let Some(slot) = window.try_state::<PushSlot>() {
                    slot.set(None);
                }
                if let Some(v) = window.try_state::<Arc<Views>>() {
                    if let Ok(mut t) = v.tags.lock() {
                        t.clear();
                    }
                }
            }
        })
        .setup(move |app| {
            if remove_at_start {
                remove_data_and_exit(app.handle());
            }
            let dir = app.path().app_config_dir()?;
            let store = SettingsStore::new(dir);
            let (current, recovery) = store.load();
            if let Some(r) = recovery {
                eprintln!("settings: {r:?}");
            }
            let (game_path, show_as_offline) = (current.game_path.clone(), current.show_as_offline);
            let shared = Arc::new(Mutex::new(current));
            app.manage(AppSettings { store, current: shared.clone() });

            // Notices ("refetch events/loot/...") go to the open main window,
            // if any, as "fetch these views again", and to the notification
            // hub (once it exists, below).
            let slot = PushSlot::default();
            let to_window = slot.clone();
            let cell: LiveCell = Arc::default();
            let to_hub = cell.clone();
            let session = Session::new(Client::production(), auth::default_store(), move |notice| {
                if let Some(p) = views::push_for(notice) {
                    to_window.send(p);
                }
                if let Some(l) = to_hub.get() {
                    run_fetches(&to_hub, l.hub.wanted(notice));
                }
                if notice.kinds.is_empty() || notice.kinds.contains(&NoticeKind::Events) {
                    refresh_clock(&to_hub);
                }
            });
            if let Err(e) = session.restore() {
                eprintln!("stored sign-in unavailable: {e}");
            }
            // Game watcher, Game.log reader and presence. Finding the install
            // folder probes drives, so it runs once on Tauri's blocking pool.
            let services = Arc::new(GameServices::new(
                session.clone(),
                show_as_offline,
                game::system(),
                Timing::default(),
                PresenceConfig::default(),
            ));
            app.manage(services.clone());
            let to_window = slot.clone();
            session.add_status_listener(move |_| to_window.send(Push::Auth));

            // Notifications: ONE hub; its toasts go to Windows and to the
            // overlay banner (only while an overlay page listens).
            let handle = app.handle().clone();
            let clicks = cell.clone();
            #[cfg(windows)]
            let toasts = Arc::new(asop_core::toast::WinToasts::new(move |arg| on_toast_click(&handle, &clicks, arg)));
            #[cfg(windows)]
            let toast_sink: Arc<dyn Sink> = toasts.clone();
            #[cfg(not(windows))]
            let toast_sink: Arc<dyn Sink> = {
                let _ = (handle, clicks);
                Arc::new(NoToasts)
            };
            let banner = Arc::new(BannerSink::new());
            let sink: Arc<dyn Sink> = Arc::new(Fanout(vec![toast_sink, banner.clone()]));
            let switches = shared.clone();
            let hub = Arc::new(Hub::new(sink, move || switches.lock().map(|s| s.alerts).unwrap_or_default()));

            // In-game overlay: built and destroyed on the game watcher's own
            // start/stop events (handed to the main thread).
            let ov = Arc::new(OverlayState::new(banner));
            app.manage(ov.clone());
            // Hotkeys: ONE thread while the game runs with the overlay on
            // (started and stopped with the overlay, see sync_hotkeys).
            let pressed = app.handle().clone();
            let to_settings = slot.clone();
            app.manage(Arc::new(Keys {
                svc: HotkeyService::new(hotkeys::system(), move |a| on_hotkey(&pressed, a), move || to_settings.send(Push::Refetch { areas: vec!["settings"] })),
                sync: Mutex::new(()),
            }));
            // Mining reader: ONE thread while the game runs with its switch
            // on and an area picked (see sync_mining). The rock list comes
            // from ASOP's public route (the demo build: a synthetic list).
            #[cfg(not(feature = "ui-demo"))]
            let fetch: mining::Fetcher = {
                let client = Client::production();
                Arc::new(move || client.mining().map_err(|e| mining::MiningError::Network(e.to_string())))
            };
            #[cfg(feature = "ui-demo")]
            let fetch: mining::Fetcher = Arc::new(|| Ok(mining::fixture()));
            let seen = app.handle().clone();
            app.manage(Arc::new(Mining {
                svc: MiningService::new(mining::system(), fetch, move |e| on_mining(&seen, e), mining::READ_EVERY),
                last: Mutex::new(None),
                problem: Mutex::new(None),
                failed: AtomicBool::new(false),
                sync: Mutex::new(()),
            }));
            let on_game = app.handle().clone();
            let flag = ov.clone();
            services.add_game_listener(move |running| {
                flag.game_running.store(running, Ordering::SeqCst);
                if running {
                    // A new game: an earlier error may be gone.
                    if let Some(m) = on_game.try_state::<Arc<Mining>>() {
                        m.failed.store(false, Ordering::SeqCst);
                    }
                }
                request_overlay_sync(&on_game);
            });
            // CI only: `--demo-overlay` shows the overlay as if the game ran.
            #[cfg(feature = "ui-demo")]
            if std::env::args().any(|a| a == "--demo-overlay") {
                ov.game_running.store(true, Ordering::SeqCst);
                request_overlay_sync(app.handle());
            }

            // Party: the heartbeat's answers go to the hub (invites) and the
            // window (refetch the Party view). "Away" = the game is closed.
            let game = services.clone();
            let beat_hub = hub.clone();
            let beat_window = slot.clone();
            #[cfg(not(feature = "ui-demo"))]
            let party_session = Some(session.clone());
            #[cfg(feature = "ui-demo")]
            let party_session: Option<Session> = None;
            let party = Party::new(
                party_session,
                move || !game.presence().status().game.running,
                move |ps| {
                    beat_hub.show_all(&beat_hub.party_toasts(ps));
                    beat_window.send(Push::Refetch { areas: vec!["party"] });
                },
                PartyConfig::default(),
            );
            #[cfg(not(feature = "ui-demo"))]
            let live_src: Arc<dyn LiveSource> = Arc::new(session.clone());
            #[cfg(feature = "ui-demo")]
            let live_src: Arc<dyn LiveSource> = Arc::new(asop_core::demo::Demo);
            let game = services.clone();
            let sos = Arc::new(Sos::new(live_src, move || game.presence().status().game, party, Some(&session), SosConfig::default()));
            app.manage(sos.clone());
            // "Event starting": one timer, only while a yes sign-up is ahead
            // and Events alerts are on (see eventclock.rs).
            #[cfg(not(feature = "ui-demo"))]
            let clock = {
                let (switches, due) = (shared.clone(), cell.clone());
                Some(EventClock::for_session(
                    &session,
                    move || switches.lock().map(|s| s.alerts.events).unwrap_or(false),
                    move || run_fetches(&due, vec![Fetch::Alerts]),
                ))
            };
            #[cfg(feature = "ui-demo")]
            let clock: Option<EventClock> = None;
            let _ = cell.set(Live { sos: sos.clone(), hub: hub.clone(), clock });
            app.manage(cell.clone());
            // Signed in (now or later): one party fetch, so a party joined
            // before an app restart gets its heartbeat back. Signed out:
            // forget which toasts were shown.
            let on_auth = cell.clone();
            let watched = session.clone();
            session.add_status_listener(move |_| {
                if watched.is_signed_in() {
                    run_fetches(&on_auth, vec![Fetch::Party]);
                } else if let Some(l) = on_auth.get() {
                    l.hub.clear();
                }
                refresh_clock(&on_auth); // signed out: stops it
            });
            if session.is_signed_in() {
                run_fetches(&cell, vec![Fetch::Party]);
                refresh_clock(&cell);
            }
            #[cfg(all(windows, feature = "ui-demo"))]
            demo_toast_check(&toasts, &cell);
            #[cfg(not(feature = "ui-demo"))]
            let src: Arc<dyn Source> = Arc::new(session.clone());
            #[cfg(feature = "ui-demo")]
            let src: Arc<dyn Source> = Arc::new(asop_core::demo::Demo);
            app.manage(Arc::new(Views { src, tags: Mutex::new(HashMap::new()) }));
            app.manage(slot);
            app.manage(session);
            tauri::async_runtime::spawn_blocking(move || {
                let root = game::find_install(game_path.as_deref().map(Path::new), &Places::from_env());
                // stderr only (no path: it holds the user's name).
                let found = root.is_some();
                match services.watch(root) {
                    Ok(()) if found => eprintln!("game folder found and watched (manual: {})", game_path.is_some()),
                    Ok(()) => eprintln!("no game folder found (manual: {})", game_path.is_some()),
                    Err(e) => eprintln!("game folder cannot be watched: {e}"),
                }
            });

            let open = MenuItem::with_id(app, "open", "Open", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open, &quit])?;
            let mut tray = TrayIconBuilder::with_id("tray")
                .tooltip("ASOP Player")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "open" => open_main_window(app),
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        open_main_window(tray.app_handle());
                    }
                });
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.build(app)?;

            if open_at_start {
                open_main_window(app.handle());
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("failed to build app");

    app.run(|app, event| match event {
        // Closing the last window must not end the app: it lives in the tray.
        // `Quit` calls `exit(0)`, which carries a code and is let through.
        RunEvent::ExitRequested { code: None, api, .. } => api.prevent_exit(),
        // Leaving: stop the watcher; a running game is reported stopped, so
        // presence takes back its "in game" before the process ends.
        RunEvent::Exit => {
            // The hotkeys go first: nothing registered outlives the app.
            if let Some(k) = app.try_state::<Arc<Keys>>() {
                k.svc.stop();
            }
            if let Some(m) = app.try_state::<Arc<Mining>>() {
                m.svc.stop();
            }
            if let Some(g) = app.try_state::<Arc<GameServices>>() {
                g.shutdown();
            }
            // The party heartbeat stops (ASOP keeps the player in the party
            // for 15 minutes, room for a restart).
            if let Some(s) = app.try_state::<Arc<Sos>>() {
                s.party().stop();
            }
            // "Remove from this PC": the window is gone, so its folders can go.
            if let Some(dirs) = REMOVING.get() {
                let clean = dirs.remove();
                eprintln!("remove: {}", if clean { "done, nothing left" } else { "something was left" });
            }
        }
        _ => {}
    });
}
