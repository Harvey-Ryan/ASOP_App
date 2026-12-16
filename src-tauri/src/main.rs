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
//! (answers the user code and sign-in page, never the token) and `sign_out`.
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
//! select one, read events, jobs, trades, loot, roles and org notices of the
//! selected server, sign up / withdraw / join or leave a waitlist, take or
//! leave a job, pick loot, and read or set the per-area alert switches. Every
//! id from the UI is checked in Rust; answers carry no token, no Discord
//! user id and no link. Calls run on Tauri's blocking pool. Nothing polls:
//! the window fetches when a view opens, and the app pushes "fetch again"
//! (alert-stream notices) and "sign-in changed" over ONE channel the window
//! opens with `subscribe_updates`. The channel and the server-tag map are
//! dropped when the window is destroyed.
//!
//! Command line:
//! - `--open-window`: open the main window right away. If an instance is
//!   already running, that instance opens its window and this one exits.
//!   Used by CI (`.github/scripts/measure_footprint.ps1`) to open the window
//!   without clicking the tray; it does nothing the tray "Open" item cannot.

use asop_core::asop::Client;
use asop_core::auth::{self, SignInPrompt};
use asop_core::game::{self, Places, Timing};
use asop_core::presence::{GameServices, PresenceConfig, PresenceStatus};
use asop_core::session::{AuthStatus, Session};
use asop_core::settings::{Alerts, Area, Settings, SettingsStore};
use asop_core::views::{self, Done, Filter, Push, Source, UiError, UiResult};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::ipc::Channel;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, RunEvent, State, WebviewUrl, WebviewWindowBuilder, WindowEvent};

const MAIN_WINDOW: &str = "main";
const OPEN_FLAG: &str = "--open-window";

struct AppSettings {
    store: SettingsStore,
    current: Mutex<Settings>,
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
/// roles, notices). Returns every switch.
#[tauri::command]
fn set_alert(area: String, on: bool, settings: State<'_, AppSettings>) -> UiResult<Alerts> {
    let a = Area::parse(&area).ok_or_else(UiError::invalid)?;
    save_settings(&settings, |s| {
        s.alerts.set(a, on);
        Ok(())
    })
    .map(|s| s.alerts)
}

/// Current theme id.
#[tauri::command]
fn get_theme(settings: State<'_, AppSettings>) -> String {
    settings.current.lock().map(|s| s.theme.clone()).unwrap_or_else(|_| Settings::default().theme)
}

/// Validate, apply and persist a theme id.
#[tauri::command]
fn set_theme(theme: String, settings: State<'_, AppSettings>) -> Result<(), String> {
    let mut current = settings.current.lock().map_err(|_| "settings unavailable".to_string())?;
    let mut next = current.clone();
    next.set_theme(&theme).map_err(|e| e.to_string())?;
    settings.store.save(&next).map_err(|_| "could not save settings".to_string())?;
    *current = next;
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

/// Start a device-code sign-in. Returns the code to confirm and the ASOP page
/// to confirm it on; polling continues in the background.
#[tauri::command]
async fn sign_in_start(session: State<'_, Session>) -> Result<SignInPrompt, String> {
    let s = session.inner().clone();
    tauri::async_runtime::spawn_blocking(move || s.sign_in_start())
        .await
        .map_err(|_| "sign-in failed".to_string())?
        .map_err(|e| e.to_string())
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
    if let Some(w) = app.get_webview_window(MAIN_WINDOW) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }
    if OPENING.swap(true, Ordering::SeqCst) {
        return; // the window under construction is shown when its build returns
    }
    let built = WebviewWindowBuilder::new(app, MAIN_WINDOW, WebviewUrl::App(main_page().into()))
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
fn main_page() -> String {
    #[cfg(feature = "ui-demo")]
    {
        const VIEWS: [&str; 7] = ["home", "events", "jobs", "market", "loot", "notices", "settings"];
        let want = std::env::args().find_map(|a| a.strip_prefix("--demo-view=").map(str::to_owned));
        if let Some(v) = want.filter(|v| VIEWS.contains(&v.as_str())) {
            return format!("index.html#{v}");
        }
    }
    "index.html".to_owned()
}

fn main() {
    let open_at_start = std::env::args().any(|a| a == OPEN_FLAG);

    let app = tauri::Builder::default()
        // Must be the first plugin: a second instance exits before anything else starts.
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            open_main_window(app);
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
            get_alerts,
            set_alert
        ])
        // The window and its web view are destroyed on close: drop what was
        // held for it (the update channel, the server tags).
        .on_window_event(|window, event| {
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
            let dir = app.path().app_config_dir()?;
            let store = SettingsStore::new(dir);
            let (current, recovery) = store.load();
            if let Some(r) = recovery {
                eprintln!("settings: {r:?}");
            }
            let (game_path, show_as_offline) = (current.game_path.clone(), current.show_as_offline);
            app.manage(AppSettings { store, current: Mutex::new(current) });

            // Notices ("refetch events/loot/...") go to the open main window,
            // if any, as "fetch these views again".
            let slot = PushSlot::default();
            let to_window = slot.clone();
            let session = Session::new(Client::production(), auth::default_store(), move |notice| {
                if let Some(p) = views::push_for(notice) {
                    to_window.send(p);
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
            if let Some(g) = app.try_state::<Arc<GameServices>>() {
                g.shutdown();
            }
        }
        _ => {}
    });
}
