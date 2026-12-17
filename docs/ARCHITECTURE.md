# ASOP Player: architecture

One Windows tray app for Star Citizen players on ASOP servers. Product decisions:
the product spec (Claude Doc "ASOP player app: product spec"). This file says how
the code is laid out and what every module may and may not do.

## Priorities (outrank features)

1. **Security.** Device-code sign-in only; token in Windows Credential Manager;
   least-privilege IPC; named hosts only; read only files CIG hands out.
2. **Small footprint.** Tray under 30 MB and 0.1% of one core with the game
   closed; under 150 MB with the overlay up in game. Measured in CI every build.

## Shape

```
asop-player (one process, Rust, Tauri 2)
├─ core/                    maintainer-owned
│  ├─ auth        device-code sign-in, token in Credential Manager (DPAPI)
│  ├─ asop        ONE HTTPS client + ONE live alert stream, per selected server
│  ├─ game        ONE game watcher (process start/stop, event-driven)
│  ├─ gamelog     ONE Game.log reader (file events; 2 s safety read only while game runs)
│  ├─ notify      notification hub -> Windows toasts / overlay banner
│  ├─ modules     registry: each module = start()/stop(); off = nothing alive
│  ├─ jobs        short-lived child jobs for heavy work (p4k extraction, text build)
│  ├─ settings    one JSON file in %APPDATA%, schema-versioned
│  ├─ net         host allowlist enforced in one place
│  └─ update      signed manifest (ed25519 key built in)
├─ modules/
│  ├─ asop_ui     events, sign-ups, jobs, market, loot, roles, notices, presence
│  ├─ sos         help calls + party (part of ASOP core per spec, own scope)
│  ├─ overlay     one click-through window, exists only while the game runs
│  ├─ launcher    launcher tab, one-shot elevated helper, hash-checked, backup
│  ├─ textpack    job: build global.ini from Data.p4k
│  ├─ blueprints  Game.log subscriber + loc-key store + ASOP sync
│  └─ telematics  gRPC TelemetryStream reader, opened only on demand
└─ ui/ (TypeScript, no framework runtime heavier than needed)
   ├─ main window  web view destroyed when closed to tray
   └─ overlay      separate minimal bundle
```

Modules never open their own sockets, timers, threads or file watchers. They
subscribe to core services. A module that is switched off holds nothing.

## Footprint rules

- Main window web view is **destroyed** on close-to-tray, recreated on open.
- Overlay window exists only between game start and game exit; so does the
  hotkey thread.
- No polling while the game is closed. Everything waits on OS events.
- Heavy work runs in a child process (`jobs`) and exits when done.
- Telemetry stream opens only while a screen, an SOS call or a party needs it.
- Budget file `budget.json` is checked by CI on a Windows runner: idle tray
  private working set and CPU over 60 s.

## Security rules

- **IPC:** each window gets a Tauri capability file listing exactly the
  commands it may call. The overlay cannot call sign-in, settings writes or
  the launcher helper.
- **Content policy:** `default-src 'self'`; no remote scripts, no `eval`, no
  inline scripts. All UI assets bundled.
- **Network:** `core/net` refuses any host not in the allowlist: the ASOP
  host(s), GitHub releases (updates, pictures), ASOP-signed model links.
  TLS via rustls; no invalid-cert overrides.
- **Token:** Credential Manager only; never in settings, logs, crash files or
  IPC responses to the UI. Scopes requested per module when switched on.
- **Game:** read Game.log, Data.p4k, the telemetry stream, the game's text
  files. Never game memory, DLL injection or hooks.
- **Privileges:** runs as the user. Only the launcher helper elevates, once,
  and checks the launcher file's hash, keeps a backup, restores on switch-off.
- **Privacy:** health, oxygen and fuel leave the PC only during a live SOS
  call or party. Logs strip tokens, Discord ids, RSI handles and user paths.
  Error reports are opt-in.
- **Supply chain:** every dependency pinned (`Cargo.lock`, `package-lock.json`),
  `cargo audit`/`cargo deny` and `npm audit` in CI; a new dependency needs the
  maintainer's OK.
- **Installer code signing:** deferred. Update manifests are still signed.

## Main window and its IPC (Phase 1c)

- The UI (`ui/src/app`) calls only the commands in
  `src-tauri/capabilities/main.json`. ASOP data goes through
  `crates/core/src/views.rs`: every id from the UI is checked there (plain id,
  1-64 of `[A-Za-z0-9_-]`; role keys 1-64 printable characters) before a
  request is built, and answers are re-shaped to what the window shows: no
  token, no Discord user ids, no links. Lists are filtered to the selected
  server (`selected_guild` in settings).
- No polling: a view fetches when it opens. The app pushes "fetch again"
  (alert-stream notices) and "sign-in changed" over one Tauri channel that
  the window opens; it is dropped when the window is destroyed. Fetched data
  lives only in the web view's memory.
- Sign-in (Discord through ASOP): `sign_in_start` starts the device-code
  sign-in and opens ASOP's own page for that code in the default browser
  (`auth::open_sign_in_page`, `ShellExecuteW`); there ASOP logs the person
  in with Discord if needed, and they press "Sign it in". The app opens only
  `https://<ASOP_HOST>/dashboard/link?code=<user code>` (`is_sign_in_page`),
  never an address from the server or the UI, and never sees Discord. The
  confirm click on ASOP stays: it is what stops a code sent by someone else
  from signing their app in as you. The address is still shown to copy.
- Home's "Online now" (`players_list`, `GET /desktop/presence`): players in
  game in the selected server (by its tag), names and ASOP-verified RSI
  handles only, at most 50 (`views::PLAYERS_MAX`). Fetched when Home opens;
  no polling (presence has no live notice).
- Alert switches (`alerts` in settings, one per area) only say whether an
  area alerts; areas are always on while signed in.
- `ui-demo` (cargo feature) answers the views from the pinned contract
  examples. It exists for CI screenshots only; the Windows workflow checks
  that the release exe does not contain the demo marker.
- `scripts/guardrails/check_ui.py`: colours only from `themes.css`, text at
  least 13 px, and the built bundle holds no other colour.

## SOS, party and notifications (Phase 1d)

- `crates/core/src/sos.rs`: SOS help calls and the party actions; both are
  behind ASOP server flags (`DESKTOP_HELP=on`, `DESKTOP_PARTIES=on`). ASOP's
  404 `not_enabled` is remembered for 10 minutes (the views say "not
  switched on for this ASOP yet" without asking again); `missing_scope`
  until the next sign-in.
- Sending an SOS takes two steps: `sos_prepare` gives a one-time confirm
  token (60 s); `sos_send` is refused in Rust without it. A call carries the
  kind, star system and game server id (shard) from the Game.log, a place and
  ship the player can edit, and the in-game name only if ticked. Never vitals
  before Phase 4 (`HelpBody.vitals` exists, always `None`), never an address.
- Who sees a call is ASOP's rule (org mates in servers the caller is in).
  Allied servers are a server change only; the `allies` switch is stored and
  takes effect then.
- `crates/core/src/party.rs`: while the player is in a party, ONE heartbeat
  thread (`PUT /desktop/party/beat`, every `beatMs`, 5-30 s) carries `away`
  only. It is the app's only periodic timer and exists only in a party; it
  stops on leave, end, taken out, sign-out (which also leaves the party,
  token still valid), a refused beat and Quit.
- `crates/core/src/eventclock.rs`: "event starting" toasts. ASOP's
  `event.starting` alert opens 15 minutes before a yes sign-up's start and
  no stream notice says so, so ONE one-shot timer thread sleeps until the
  next such moment (on ASOP's `serverNow`, capped at 6 h) and then asks for
  alerts. It exists only while signed in, with Events alerts on and a yes
  sign-up ahead; the list (`GET /desktop/events`) is re-read on sign-in, on
  an Events notice and when the Events switch changes. No polling. Members
  reach the window by a per-process reference, never their Discord id.
- `crates/core/src/notify.rs`: ONE hub. Alert-stream notices become at most
  one fetch per kind (a burst collapses into one more), run on Tauri's
  blocking pool; toasts go by the per-area switches. `sos` (default on) works
  with every other switch off; switching it off silences SOS. Toasts say only
  what the window shows; never ids, tokens, shards, in-game names or vitals.
  Jobs, market and org notices have no live signal from ASOP, so they do
  not alert (no polling). The Roles alert switch was removed (Ryan, Dec 17);
  a settings file that still has `alerts.roles` loads and drops it on save.
- `crates/core/src/toast.rs` (Windows): WinRT toasts through the `windows`
  crate; one HKCU value names the app (`ASOP.Player`). A click opens the
  window on the area's view; "On my way" answers the call.

## In-game overlay (Phase 2a)

- ONE second web view window, label `overlay`, title "ASOP Overlay", page
  `ui/overlay.html` (its own minimal bundle, no framework). It exists only
  while the game runs AND Settings -> overlay is on (`overlay::wanted`):
  built on the game watcher's own start event (`GameServices::add_game_listener`,
  told after the Game.log reader and presence) and destroyed on its stop
  event, or at once when the switch goes off. No polling, no timer in Rust;
  the only timer is the page's banner expiry (10 s, `BANNER_SECONDS`).
  If it cannot be built, that is logged to stderr and the app carries on.
- It never takes focus or clicks: no frame, see-through, always on top, not
  in the taskbar, unfocusable (`WS_EX_NOACTIVATE`), click-through
  (`set_ignore_cursor_events`: `WS_EX_TRANSPARENT` + `WS_EX_LAYERED`).
  Built hidden (as the main window), then shown by
  `overlay::show_without_focus` (`winsys`: `SetLayeredWindowAttributes`
  at full alpha, without which Windows does not draw a layered window,
  `ShowWindow(SW_SHOWNOACTIVATE)`, `SetWindowPos(HWND_TOPMOST,
  SWP_NOACTIVATE)`); Tauri's own `show()` may activate a window.
- Layout (`settings.overlay`, schema 1 with defaults: on, primary monitor,
  centred, 24 px from the top, 560 x 180, 90 % opacity): logical pixels on a
  monitor by index; `overlay::place` scales by the monitor's DPI and clamps
  the window onto it; a monitor that is gone falls back to the primary one.
  Out-of-range values are refused on save and reset on load.
- Banner: every toast the notification hub shows (already filtered by the
  per-area switches) also goes to the overlay through `notify::Fanout` and
  `overlay::BannerSink`, as area, title and body only (`overlay::Banner`):
  never the dedupe tag or an SOS call id, so the toast rules hold (no ids,
  tokens, shards, in-game names or vitals). The sink is open only while an
  overlay page listens on its ONE channel (`overlay_subscribe`) and is
  closed when the window is destroyed; nothing goes to the main window.
- IPC (Phase 2a; Phase 2b adds the drawer's commands, see below):
  `capabilities/overlay.json` gave the overlay window only
  `overlay_layout` (theme, opacity, seconds) and `overlay_subscribe`; both
  also refuse any other window in Rust. No sign-in, settings writes, reset,
  removal, views, SOS or party. The main window reads and sets the overlay
  (`get_overlay`, `set_overlay`); `main.json` still names only `main`.
  Light themes are swapped for Toad Uplink by the page.
- Proof (`.github/scripts/measure_footprint.ps1`): with the switch off, the
  fake game brings no overlay window and no WebView2; with it on, the
  window appears, is topmost, click-through, drawn, never activated, never
  in the foreground, the tree stays under `overlay_in_game` (150 MB), and
  after the game exits the window and WebView2 are gone and the tray is
  back under its budget. `screenshots.ps1` pictures the overlay
  (`--demo-overlay`, ui-demo only) and checks it is drawn and see-through.

## In-game hotkeys and the drawer (Phase 2b)

- `crates/core/src/hotkeys.rs` (portable) and `hotkey_win.rs` (Windows,
  `unsafe` with `SAFETY:` notes). Two bindings in settings (`hotkeys`,
  schema 1 with defaults): **Ctrl+Shift+O** opens/closes the drawer,
  **Ctrl+Shift+S** is the SOS key. A binding is one key (A-Z, 0-9, F1-F24)
  with at least one of Ctrl/Alt/Shift/Win; Shift alone with a letter or digit
  is refused (it would eat capital letters in the game's chat); the two must
  differ. Bad values are reset on load, refused on save.
- **The hotkey thread** (`asop-hotkeys`, ONE): exists only while the game
  runs AND the overlay is on (the same rule as the overlay window,
  `overlay::wanted`). Started from the game watcher's start event, stopped
  on its stop event, when the overlay switch goes off, on reset/removal and
  on Quit (`UnregisterHotKey` for every id, `WM_QUIT`, join). It calls
  `RegisterHotKey(NULL, ..., MOD_NOREPEAT)`, so `WM_HOTKEY` arrives on its
  own message queue (no window or window class needed), and blocks in
  `GetMessageW`: no polling, no timer. A binding change, or the drawer
  opening/closing (Escape is registered only while the drawer is open), is
  a private thread message that makes it register again. A combination
  another app holds fails to register: Settings says "in use by another
  app"; nothing crashes and the other key still works.
- **Clash check with the game** (`crates/core/src/actionmaps.rs`): the
  player's own `<channel>\user\client\0\Profiles\default\actionmaps.xml`,
  read-only, at most 2 MB, scanned by a bounded attribute scanner (no XML
  crate) for `<rebind input="kb1_...">` under `<action name>`. Saving a
  binding the game uses (any channel folder) is refused with the game's
  action name; at game start a clashing binding (running channel) is not
  registered and Settings shows the clash. The game's DEFAULT bindings live
  in Data.p4k, not in that file, so they are not checked; Settings says so.
- **The drawer**: the drawer key (or the page's Close button,
  `overlay_drawer_close`) toggles the overlay between banner-only
  (click-through, never activated) and drawer-open: the window grows to at
  least 720 x 540 logical px (`overlay::place_drawer`, clamped onto its
  monitor), takes the mouse (`set_ignore_cursor_events(false)`) and may take
  the focus (focusable, `SetForegroundWindow`) so the player can click.
  **Focus rule:** the window that had the foreground when the drawer opened
  (the game) is recorded; on close the window is made click-through and
  unfocusable again, its layered attributes are set again, and the
  foreground goes back to that window only if the overlay still has it
  (never taken from a window the player switched to). Escape (registered
  only while open) or the drawer key closes it.
- **SOS key** (`hotkeys::SosArm`, clock passed in): the first press arms it
  and the banner says "Press <binding> again within 3 s to send"; a second
  press within 3 s sends through the same two steps as the window
  (`Sos::prepare`, then `Sos::send` with its token): kind plain, system,
  place and game server from the Game.log, never the in-game name (the
  window's box starts unticked and is not saved). An open call is updated
  by ASOP ("again"). No second press: it lapses silently (no timer). Presses
  during a send are ignored. Sending by click from the overlay is not
  possible.
- **Overlay IPC** (`capabilities/overlay.json`): `overlay_layout`,
  `overlay_subscribe`, `overlay_drawer_close` (overlay-only commands: they
  also refuse any window not labelled `overlay` in Rust), and, shared with
  the main window through the capability lists only: `events_list`,
  `event_rsvp`, `event_unrsvp`, `loot_list`, `trades_list`, `jobs_list`,
  `sos_status`, `sos_on_my_way`, `party_status`, `party_answer`. Never
  sign-in/out, settings writes, reset or removal, SOS send/update/cancel,
  waitlists, jobs or loot picks, or party leader actions. The main window
  reads and sets the bindings (`get_hotkeys`, `set_hotkey`).
- Proof: `measure_footprint.ps1` (thread exists only in game with the
  overlay on and is gone after the game exits; Ctrl+Shift+O by `SendInput`
  takes the window out of click-through and back; foreground handed back;
  Escape closes; memory with the drawer open within `overlay_in_game`;
  after exit within the tray budget), `hotkey_check.ps1` (ui-demo: SOS
  armed, sent, lapsed; signals on stderr only under `feature = "ui-demo"`),
  `screenshots.ps1` (drawer pictures).

## Mining signature reader (Phase 2c)

- What it does: reads the radar signature number the game shows on a
  mining scan from a small screen area the player picked, with Windows'
  own text reader (OCR), and says what it can be ("Signature 3,170:
  2 x Quantanium (Lyria, Wala)"), only while its switch is on and the game
  runs. **Nothing leaves the PC**: no pixels, no reading. Nothing is
  written to disk but the settings.
- Settings (`settings.mining`, schema 1 with defaults: off, no area):
  `enabled` and `region` (`mining::Region`: monitor index, x, y, w, h in
  physical pixels of that monitor; 16 x 8 to 1600 x 600). A bad area is
  forgotten on load and refused on save. Hotkey `mining` (default
  **Ctrl+Shift+M**) in `settings.hotkeys`, same rules as the others (all
  three must differ, clash check against the game's actionmaps.xml); it is
  registered by the existing hotkey thread, so it works while the overlay
  is on.
- **The thread** (`crates/core/src/mining.rs`, `asop-mining`, ONE): exists
  only while the game runs AND the switch is on AND an area is set on a
  monitor that exists (`sync_mining` in `main.rs`, run with the overlay's
  sync on the game watcher's start/stop events, the switch, the area, reset
  and removal; stopped and joined on Quit). Every 750 ms
  (`mining::READ_EVERY`) it copies the area (GDI `BitBlt` from the screen
  DC into one DIB: works for borderless windowed; exclusive full screen may
  give black) and hashes it (FNV-1a); an unchanged picture is not read.
  A changed one is prepared (brightest channel, Otsu cut, dark on white,
  scaled 1-3x to about 40 px text) and read by `Windows.Media.Ocr`
  (`TryCreateFromUserProfileLanguages`, else en-US). The number is the
  longest 3-6 digit run after separators (`,` `.` space `'`) are joined
  and OCR letter slips fixed (`mining::parse_number`). A number counts
  only once seen twice in a row (`mining::Stabilizer`; an unchanged frame
  after a read is the second sight), so one caught mid-animation is never
  shown. A new number is reported once. While the thread runs the overlay
  window is left out of screen copies (`SetWindowDisplayAffinity`,
  `WDA_EXCLUDEFROMCAPTURE`), so its own banner is never read. The area
  keeps its monitor's desktop corner (`Region.origin`) and finds that
  monitor by it first (`mining::region_monitor`), since Windows can list
  monitors in another order. Windows code (`mining_win.rs`, `unsafe` with `SAFETY:`
  notes) runs on that thread only; Windows' OCR does its async work on the
  OS thread pool.
- Errors (no OCR language, capture failure) go to the banner once and end
  the thread; it is not started again until the player switches it on
  again, picks an area, or the game starts again.
- **Rock list**: ASOP's public `GET /api/game-tools/mining` (no token, same
  host, allowlist and TLS as every call; `asop::Client::mining`), asked on
  the reader thread when it starts, kept in memory for the session, asked
  again at most once a day. Only `signatures` is kept. If it cannot be
  loaded the banner says so once and readings show without matches.
- **Matching** (`mining::match_signature`, ASOP's `matchSignature` as ASOP
  RockCrawler ports it): `count` rocks of one signature, 1 to the rock's
  `maxCluster` (8 when unknown); rock types sharing a signature are one
  hit; fewest rocks first. Tested against a synthetic fixture
  (`crates/core/src/testdata/mining.json`; never game data).
- **Output**: a banner item (area `mining`) only when the reading changes,
  and the drawer's Mining panel (`OverlayPush::Mining`: switch, area, key,
  last reading, problem). The main window gets "fetch `settings` again" (its Mining reader block).
- **Picking the area**: from Settings ("Pick the area", `mining_pick`) or
  the drawer; only while the overlay is up (the game runs). The drawer
  opens and the overlay window grows over its whole monitor
  (`OverlayState::picking`); the page shows a see-through layer
  (`OverlayPush::Pick`), the player drags a box, and the page sends it in
  CSS pixels; Rust scales it by the monitor's DPI into a `Region` of the
  overlay's monitor (`mining::region_from_drag`). Escape (the drawer's
  Escape key) cancels.
- **IPC**: main window `get_mining`, `set_mining` (switch, forget the
  area), `mining_pick`. Overlay: ONE command, `overlay_mining` (`status`,
  `toggle`, `pick`, `pickDone`, `pickCancel`), refused in Rust from any
  window not labelled `overlay`.
- Proof: `.github/scripts/mining_check.ps1` (ui-demo build, fake game,
  stand-in HUD window drawing "3,170" then "16,300" inside the area; the
  thread exists only while the game runs, readings and matches, CPU of the
  tree over 60 s under 2 % of one core (script constant, not yet in
  `budget.json`), memory within `overlay_in_game`, the mining key turns it
  off and on, gone after the game exits); `measure_footprint.ps1`: no
  `asop-mining` thread in game with the switch off. Signals on stderr only
  under `feature = "ui-demo"`.

## Reset and clean removal

- Settings -> **Reset to defaults** (`reset_settings`): every setting back to
  its first-start value, leftover copies (`settings.json.corrupt`, `.tmp`,
  `.v<N>.bak`) removed (`SettingsStore::reset`). The sign-in is kept.
- Settings -> **Remove from this PC** (`remove_app_data`, refused unless sent
  with the confirm word) and the `--remove-data` flag (for an uninstaller or a
  portable copy; handed to a running instance if there is one) remove
  everything the app keeps, then quit:
  - the sign-in: revoked on ASOP, credential deleted
    (`Session::forget_sign_in`; never opens the alert stream to do it);
  - `HKCU\Software\Classes\AppUserModelId\ASOP.Player` and Windows' own
    `...\Notifications\Settings\ASOP.Player`, plus the app's toasts in the
    Action Center (`toast::forget`);
  - `%APPDATA%\com.asop.player` (settings) and `%LOCALAPPDATA%\com.asop.player`
    (WebView2), after the window is destroyed (`cleanup::remove_app_dir`:
    only a full path to a folder with that exact name, links not followed,
    retried up to 10 s while WebView2 lets go).
- That list is everything the app writes. A new file, folder, registry value
  or credential goes into it in the same pull request, and into
  `.github/scripts/removal_check.ps1`, which proves it on every Windows build.
- The exe is the user's to delete until there is an installer; its
  uninstaller runs `asop-player.exe --remove-data` first.

## Themes

`ui/src/theme/themes.css` holds every colour. Themes: Toad Uplink (default),
ASOP, and the ship makers (Drake, Origin, RSI, Aegis, Anvil, MISC). Switching
sets `data-theme` / `data-look` on `<html>`; nothing reloads. Light themes are
never drawn over the game. CI checks WCAG AA contrast for every theme.

## ASOP contract

The app is a client of ASOP's `/api/desktop` OpenAPI contract
(ASOP_Terminal `packages/shared/openapi/`). A pinned copy lives in
`contract/openapi/`; Rust and TypeScript types are generated from it; CI fails
if the pinned copy and generated types drift. New routes go into ASOP's
contract first, through ASOP_Terminal's own rules.

## Proof

Nothing is done without proof attached to its pull request: CI results,
measured footprint numbers, screenshots, or the maintainer's checklist run
for things only his PC can show (in-game checks).
