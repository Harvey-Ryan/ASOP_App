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
use asop_core::settings::{Settings, SettingsStore};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, RunEvent, State, WebviewUrl, WebviewWindowBuilder};

const MAIN_WINDOW: &str = "main";
const OPEN_FLAG: &str = "--open-window";

struct AppSettings {
    store: SettingsStore,
    current: Mutex<Settings>,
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
    let built = WebviewWindowBuilder::new(app, MAIN_WINDOW, WebviewUrl::App("index.html".into()))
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
            set_show_as_offline
        ])
        .setup(move |app| {
            let dir = app.path().app_config_dir()?;
            let store = SettingsStore::new(dir);
            let (current, recovery) = store.load();
            if let Some(r) = recovery {
                eprintln!("settings: {r:?}");
            }
            let (game_path, show_as_offline) = (current.game_path.clone(), current.show_as_offline);
            app.manage(AppSettings { store, current: Mutex::new(current) });

            // Notices ("refetch events/loot/...") have no subscriber yet: the
            // modules that show that data come in a later phase.
            let session = Session::new(Client::production(), auth::default_store(), |_notice| {});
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
