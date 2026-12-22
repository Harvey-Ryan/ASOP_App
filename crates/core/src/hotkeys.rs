//! In-game hotkeys (Phase 2b): the drawer key and the SOS key.
//!
//! - **Bindings** ([`Binding`]): one key (A-Z, 0-9, F1-F24) with at least
//!   one of Ctrl, Alt, Shift, Win, written like `Ctrl+Shift+O`. Shift alone
//!   with a letter or digit is refused: it types a character, so it would
//!   eat capital letters in the game's chat. Defaults: [`DEFAULT_DRAWER`]
//!   (open/close the overlay drawer) and [`DEFAULT_SOS`] (send an SOS).
//! - **The service** ([`HotkeyService`]): ONE thread, `asop-hotkeys`, that
//!   registers the bindings with Windows (`RegisterHotKey`, `MOD_NOREPEAT`)
//!   and waits on its message queue for `WM_HOTKEY` (no polling, no timer).
//!   It exists only while the game runs with the overlay on: the app starts
//!   it on the game watcher's start event and stops it on the stop event,
//!   when the overlay switch goes off, and on Quit (`UnregisterHotKey`,
//!   `WM_QUIT`, join). A binding another app already holds cannot be
//!   registered: that is reported ([`KeyState::InUse`]) and the rest carry on.
//!   While the drawer is open, Escape is registered too ([`HotkeyAction::Close`]).
//! - **SOS by hotkey** ([`SosArm`]): the first press arms it for
//!   [`SOS_CONFIRM`] (3 s); a second press within that time sends; no second
//!   press disarms silently. Pure state machine with the clock passed in.
//!
//! - **In game** ([`Shared::check_keys`]): Star Citizen reads the keyboard
//!   through raw input with `RIDEV_NOHOTKEYS`, which switches every other
//!   program's `RegisterHotKey` combinations off while it has focus, so
//!   `WM_HOTKEY` never arrives there (the maintainer's test, Dec 22; Smart
//!   Citizen found the same, its #523). While the game's window is in front,
//!   and only then, the hotkey thread looks at its own combinations' keys
//!   every [`KEY_CHECK_EVERY`] (`GetAsyncKeyState`: no hook, nothing sent,
//!   no other key asked about; the game still gets the keys). It learns
//!   which window is in front from Windows' foreground event, so with the
//!   game in the background it still only waits. One press is one action
//!   however it arrived ([`SAME_PRESS`]).
//!
//! The Windows calls live in `hotkey_win` (Windows only, `unsafe` with
//! `SAFETY:` notes); everything here is portable and tested on Linux with a
//! fake backend.

use serde::Serialize;
use std::fmt;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Default drawer binding.
pub const DEFAULT_DRAWER: &str = "Ctrl+Shift+O";
/// Default SOS binding.
pub const DEFAULT_SOS: &str = "Ctrl+Shift+S";
/// How long an armed SOS waits for the second press.
pub const SOS_CONFIRM: Duration = Duration::from_secs(3);
/// The hotkey thread's name (CI looks for it).
pub const THREAD_NAME: &str = "asop-hotkeys";
/// While the game is in front, its keys are looked at this often.
pub const KEY_CHECK_EVERY: Duration = Duration::from_millis(50);
/// A press seen both ways (`WM_HOTKEY` and a key check) within this is one
/// press. Two presses seen the same way are always two (a quick double tap
/// of the SOS key, or the CI mining check pressing again at once).
pub const SAME_PRESS: Duration = Duration::from_millis(300);
/// The modifier keys' virtual-key codes, by [`mods`] bit (Win has two keys).
pub const MODIFIER_VKS: [(u8, &[u32]); 4] = [(mods::SHIFT, &[0x10]), (mods::CTRL, &[0x11]), (mods::ALT, &[0x12]), (mods::WIN, &[0x5B, 0x5C])];
/// Longest binding text accepted from the UI or the settings file.
pub const MAX_BINDING_LEN: usize = 40;

/// Modifier bits, with Windows' own `MOD_*` values (`RegisterHotKey`).
pub mod mods {
    /// Alt (`MOD_ALT`).
    pub const ALT: u8 = 0x1;
    /// Ctrl (`MOD_CONTROL`).
    pub const CTRL: u8 = 0x2;
    /// Shift (`MOD_SHIFT`).
    pub const SHIFT: u8 = 0x4;
    /// The Windows key (`MOD_WIN`).
    pub const WIN: u8 = 0x8;
    /// All four.
    pub const ALL: u8 = ALT | CTRL | SHIFT | WIN;
}

/// The one key of a binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    /// `A`-`Z` (upper case).
    Letter(u8),
    /// `0`-`9` (the digit, not the ASCII code).
    Digit(u8),
    /// `F1`-`F24` (the number).
    F(u8),
}

impl Key {
    /// Parse `O`, `o`, `5`, `F5`, `f12`.
    pub fn parse(s: &str) -> Option<Self> {
        let b = s.as_bytes();
        match b {
            [c] if c.is_ascii_alphabetic() => Some(Self::Letter(c.to_ascii_uppercase())),
            [c] if c.is_ascii_digit() => Some(Self::Digit(c - b'0')),
            [f, rest @ ..] if (*f == b'F' || *f == b'f') && (1..=2).contains(&rest.len()) && rest.iter().all(u8::is_ascii_digit) => {
                let n: u8 = std::str::from_utf8(rest).ok()?.parse().ok()?;
                (rest[0] != b'0' && (1..=24).contains(&n)).then_some(Self::F(n))
            }
            _ => None,
        }
    }

    /// The Windows virtual-key code.
    pub fn vk(self) -> u32 {
        match self {
            Self::Letter(c) => u32::from(c),
            Self::Digit(d) => 0x30 + u32::from(d),
            Self::F(n) => 0x70 + u32::from(n) - 1,
        }
    }

    /// A letter or digit (types a character).
    pub fn types_text(self) -> bool {
        !matches!(self, Self::F(_))
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Letter(c) => write!(f, "{}", *c as char),
            Self::Digit(d) => write!(f, "{d}"),
            Self::F(n) => write!(f, "F{n}"),
        }
    }
}

/// A key with its modifiers, e.g. `Ctrl+Shift+O`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Binding {
    /// [`mods`] bits.
    pub mods: u8,
    /// The key.
    pub key: Key,
}

/// Why a binding was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindingError {
    /// Empty, too long, or not `Mod+...+Key`.
    Malformed,
    /// A key that is not A-Z, 0-9 or F1-F24.
    BadKey,
    /// No modifier.
    NoModifier,
    /// Shift alone with a letter or digit (it types a character).
    ShiftOnly,
}

impl fmt::Display for BindingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Malformed => "Write it like Ctrl+Shift+O.",
            Self::BadKey => "Use a letter, a digit or F1-F24.",
            Self::NoModifier => "Hold Ctrl, Alt, Shift or Win with the key.",
            Self::ShiftOnly => "Shift alone types a capital letter. Add Ctrl or Alt.",
        })
    }
}

impl Binding {
    /// Parse `Ctrl+Shift+O` (any case, spaces around `+` allowed; `Control`,
    /// `Windows` and `Meta` accepted). Exactly one key, each modifier once.
    pub fn parse(s: &str) -> Result<Self, BindingError> {
        if s.is_empty() || s.len() > MAX_BINDING_LEN || !s.is_ascii() {
            return Err(BindingError::Malformed);
        }
        let mut m = 0u8;
        let mut key = None;
        for part in s.split('+') {
            let p = part.trim();
            let bit = match p.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => mods::CTRL,
                "alt" => mods::ALT,
                "shift" => mods::SHIFT,
                "win" | "windows" | "meta" => mods::WIN,
                "" => return Err(BindingError::Malformed),
                _ => {
                    if key.is_some() {
                        return Err(BindingError::Malformed);
                    }
                    key = Some(Key::parse(p).ok_or(BindingError::BadKey)?);
                    continue;
                }
            };
            if m & bit != 0 || key.is_some() {
                // A modifier twice, or after the key.
                return Err(BindingError::Malformed);
            }
            m |= bit;
        }
        let key = key.ok_or(BindingError::Malformed)?;
        Self::new(m, key)
    }

    /// A binding from parts, with the same rules as [`Binding::parse`].
    pub fn new(m: u8, key: Key) -> Result<Self, BindingError> {
        if m & !mods::ALL != 0 {
            return Err(BindingError::Malformed);
        }
        if m == 0 {
            return Err(BindingError::NoModifier);
        }
        if m == mods::SHIFT && key.types_text() {
            return Err(BindingError::ShiftOnly);
        }
        Ok(Self { mods: m, key })
    }
}

impl fmt::Display for Binding {
    /// Canonical text: `Ctrl+Alt+Shift+Win+Key`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (bit, name) in [(mods::CTRL, "Ctrl"), (mods::ALT, "Alt"), (mods::SHIFT, "Shift"), (mods::WIN, "Win")] {
            if self.mods & bit != 0 {
                write!(f, "{name}+")?;
            }
        }
        write!(f, "{}", self.key)
    }
}

/// The canonical text of a binding, or `None` if it does not parse.
pub fn canonical(s: &str) -> Option<String> {
    Binding::parse(s).ok().map(|b| b.to_string())
}

// ── Actions and their state ──────────────────────────────────────────────────

/// What a hotkey does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HotkeyAction {
    /// Open or close the overlay drawer.
    Drawer,
    /// Arm, then send, an SOS.
    Sos,
    /// Escape while the drawer is open: close it.
    Close,
    /// Switch the mining reader on or off (Phase 2c).
    Mining,
}

impl HotkeyAction {
    /// The player's bindable actions, in the order Settings lists them.
    pub const BINDABLE: [HotkeyAction; 3] = [HotkeyAction::Drawer, HotkeyAction::Sos, HotkeyAction::Mining];
    /// Every action (each has its own hotkey id).
    pub const ALL: [HotkeyAction; 4] = [HotkeyAction::Drawer, HotkeyAction::Sos, HotkeyAction::Close, HotkeyAction::Mining];

    /// Wire name (`drawer`, `sos`, `close`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Drawer => "drawer",
            Self::Sos => "sos",
            Self::Close => "close",
            Self::Mining => "mining",
        }
    }

    /// A bindable action by wire name.
    pub fn parse_bindable(s: &str) -> Option<Self> {
        Self::BINDABLE.into_iter().find(|a| a.as_str() == s)
    }

    /// What Settings calls it.
    pub fn label(self) -> &'static str {
        match self {
            Self::Drawer => "Open or close the overlay drawer",
            Self::Sos => "SOS (press twice within 3 s)",
            Self::Close => "Close the drawer",
            Self::Mining => "Mining reader on/off",
        }
    }

    /// The id given to `RegisterHotKey` (1-3; 0 is never used).
    pub fn id(self) -> i32 {
        match self {
            Self::Drawer => 1,
            Self::Sos => 2,
            Self::Close => 3,
            Self::Mining => 4,
        }
    }

    /// The action for a `RegisterHotKey` id.
    pub fn from_id(id: i32) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.id() == id)
    }
}

/// The Escape key's virtual-key code (registered only while the drawer is open).
pub const VK_ESCAPE: u32 = 0x1B;

/// What became of one binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyState {
    /// Not registered: the hotkeys exist only while the game runs with the
    /// overlay on.
    Off,
    /// Registered: pressing it works.
    On,
    /// Windows refused it: another app holds that combination.
    InUse,
    /// Not registered: the game binds the same keys to one of its actions.
    Clash {
        /// The game's action name.
        action: String,
    },
}

/// One thing to register.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Want {
    /// What it does.
    pub action: HotkeyAction,
    /// [`mods`] bits (`MOD_NOREPEAT` is added by the backend).
    pub mods: u8,
    /// Virtual-key code.
    pub vk: u32,
}

impl Want {
    /// The registration for a binding.
    pub fn of(action: HotkeyAction, b: Binding) -> Self {
        Self { action, mods: b.mods, vk: b.key.vk() }
    }
}

type OnPress = Arc<dyn Fn(HotkeyAction) + Send + Sync>;
type OnChange = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct Plan {
    /// The bindings to register (clashing ones already left out).
    keys: Vec<Want>,
    /// Clashes found before registering (never registered).
    clashes: Vec<(HotkeyAction, String)>,
    /// Escape too (drawer open).
    escape: bool,
    /// Results of the last registration on the thread.
    results: Vec<(HotkeyAction, bool)>,
}

/// What the hotkey thread and the app share. The backend calls
/// [`Shared::register_all`] on the thread (at start and when poked) and
/// [`Shared::pressed`] for each `WM_HOTKEY`.
pub struct Shared {
    plan: Mutex<Plan>,
    checks: Mutex<Checks>,
    on_press: OnPress,
    on_change: OnChange,
}

/// Key checks' memory (hotkey thread).
#[derive(Default)]
struct Checks {
    /// Whether each combination's key was down at the last look.
    down: Vec<(HotkeyAction, bool)>,
    /// When each action last fired, and whether a key check found it.
    fired: Vec<(HotkeyAction, Instant, bool)>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Plan> {
        self.plan.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// What to register now (the bindings, then Escape while the drawer is open).
    pub fn wanted(&self) -> Vec<Want> {
        let p = self.lock();
        let mut v = p.keys.clone();
        if p.escape {
            v.push(Want { action: HotkeyAction::Close, mods: 0, vk: VK_ESCAPE });
        }
        v
    }

    /// Register what is wanted with `register(id, mods, vk) -> ok`, after
    /// `unregister(id)` for every id; record the results and tell the app.
    /// Runs on the hotkey thread.
    pub fn register_all(&self, mut unregister: impl FnMut(i32), mut register: impl FnMut(i32, u8, u32) -> bool) {
        for a in HotkeyAction::ALL {
            unregister(a.id());
        }
        let results: Vec<(HotkeyAction, bool)> = self.wanted().into_iter().map(|w| (w.action, register(w.action.id(), w.mods, w.vk))).collect();
        self.lock().results = results;
        (self.on_change)();
    }

    /// A `WM_HOTKEY` with this id arrived (thread side). Unknown ids are ignored.
    pub fn pressed(&self, id: i32) {
        self.pressed_at(id, Instant::now());
    }

    /// [`Self::pressed`] at `now`.
    pub fn pressed_at(&self, id: i32, now: Instant) {
        if let Some(a) = HotkeyAction::from_id(id) {
            self.fire(a, now, false);
        }
    }

    /// Run the action unless the same press, seen the other way, already
    /// did ([`SAME_PRESS`]). `checked`: a key check found it.
    fn fire(&self, a: HotkeyAction, now: Instant, checked: bool) {
        {
            let mut c = self.checks.lock().unwrap_or_else(|e| e.into_inner());
            if c.fired.iter().any(|(x, t, k)| *x == a && *k != checked && now.saturating_duration_since(*t) < SAME_PRESS) {
                return;
            }
            c.fired.retain(|(x, _, _)| *x != a);
            c.fired.push((a, now, checked));
        }
        (self.on_press)(a);
    }

    /// The game came to the front: what is held now is no press. `down(vk)`
    /// says whether a key is down (`GetAsyncKeyState` on Windows).
    pub fn begin_checks(&self, down: impl Fn(u32) -> bool) {
        let wanted = self.wanted();
        let mut c = self.checks.lock().unwrap_or_else(|e| e.into_inner());
        c.down = wanted.iter().map(|w| (w.action, down(w.vk))).collect();
    }

    /// One look with the game in front: each combination whose key went
    /// down since the last look, with exactly its modifiers held, fires.
    /// The modifiers are asked about only for a key that just went down.
    pub fn check_keys(&self, down: impl Fn(u32) -> bool, now: Instant) {
        let mut hits = Vec::new();
        {
            let wanted = self.wanted();
            let mut c = self.checks.lock().unwrap_or_else(|e| e.into_inner());
            let mut next = Vec::with_capacity(wanted.len());
            for w in wanted {
                let is = down(w.vk);
                let was = c.down.iter().find(|(a, _)| *a == w.action).is_some_and(|(_, d)| *d);
                if is && !was && MODIFIER_VKS.iter().all(|(bit, vks)| vks.iter().any(|vk| down(*vk)) == (w.mods & bit != 0)) {
                    hits.push(w.action);
                }
                next.push((w.action, is));
            }
            c.down = next;
        }
        for a in hits {
            self.fire(a, now, true);
        }
    }
}

/// A running hotkey thread, as the backend hands it over.
pub trait Running: Send {
    /// Ask the thread to register [`Shared::wanted`] again.
    fn poke(&self);
    /// Unregister everything, end the thread and wait for it.
    fn stop(self: Box<Self>);
}

/// Starts the hotkey thread (Windows: `hotkey_win`).
pub trait Backend: Send + Sync {
    /// Start the thread; it calls [`Shared::register_all`] once before this returns.
    fn start(&self, shared: Arc<Shared>) -> io::Result<Box<dyn Running>>;
}

/// The system's backend: Windows' `RegisterHotKey` thread, or none elsewhere.
pub fn system() -> Arc<dyn Backend> {
    #[cfg(windows)]
    {
        Arc::new(crate::hotkey_win::WinBackend)
    }
    #[cfg(not(windows))]
    {
        struct NoHotkeys;
        impl Backend for NoHotkeys {
            fn start(&self, _: Arc<Shared>) -> io::Result<Box<dyn Running>> {
                Err(io::Error::new(io::ErrorKind::Unsupported, "hotkeys are Windows only"))
            }
        }
        Arc::new(NoHotkeys)
    }
}

/// The ONE hotkey service (see the module notes).
pub struct HotkeyService {
    backend: Arc<dyn Backend>,
    shared: Arc<Shared>,
    running: Mutex<Option<Box<dyn Running>>>,
}

impl fmt::Debug for HotkeyService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HotkeyService").field("running", &self.is_running()).finish_non_exhaustive()
    }
}

impl HotkeyService {
    /// A stopped service. `on_press` runs on the hotkey thread and must
    /// return quickly; `on_change` is told whenever what is registered
    /// changed (Settings shows it).
    pub fn new(backend: Arc<dyn Backend>, on_press: impl Fn(HotkeyAction) + Send + Sync + 'static, on_change: impl Fn() + Send + Sync + 'static) -> Self {
        let shared = Arc::new(Shared { plan: Mutex::default(), checks: Mutex::default(), on_press: Arc::new(on_press), on_change: Arc::new(on_change) });
        Self { backend, shared, running: Mutex::new(None) }
    }

    fn slot(&self) -> MutexGuard<'_, Option<Box<dyn Running>>> {
        self.running.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Register `bindings` (each with the game action it clashes with, if
    /// any: those are not registered): starts the thread if it is not
    /// running, else has it register again.
    pub fn start(&self, bindings: &[(HotkeyAction, Binding, Option<String>)]) -> io::Result<()> {
        let mut slot = self.slot();
        {
            let mut p = self.shared.lock();
            p.keys = bindings.iter().filter(|(_, _, c)| c.is_none()).map(|(a, b, _)| Want::of(*a, *b)).collect();
            p.clashes = bindings.iter().filter_map(|(a, _, c)| c.clone().map(|c| (*a, c))).collect();
            if slot.is_none() {
                p.escape = false;
                p.results.clear();
            }
        }
        match slot.as_ref() {
            Some(r) => r.poke(),
            None => *slot = Some(self.backend.start(self.shared.clone())?),
        }
        Ok(())
    }

    /// Register Escape too (drawer open) or not. Nothing while stopped.
    pub fn set_escape(&self, on: bool) {
        let slot = self.slot();
        let Some(r) = slot.as_ref() else { return };
        {
            let mut p = self.shared.lock();
            if p.escape == on {
                return;
            }
            p.escape = on;
        }
        r.poke();
    }

    /// Unregister everything and end the thread (game stopped, overlay
    /// switched off, Quit). Safe to call when stopped.
    pub fn stop(&self) {
        let r = self.slot().take();
        if let Some(r) = r {
            r.stop();
            {
                let mut p = self.shared.lock();
                *p = Plan::default();
            }
            (self.shared.on_change)();
        }
    }

    /// Whether the thread runs.
    pub fn is_running(&self) -> bool {
        self.slot().is_some()
    }

    /// The state of a bindable action's key.
    pub fn state(&self, action: HotkeyAction) -> KeyState {
        if !self.is_running() {
            return KeyState::Off;
        }
        let p = self.shared.lock();
        if let Some((_, c)) = p.clashes.iter().find(|(a, _)| *a == action) {
            return KeyState::Clash { action: c.clone() };
        }
        match p.results.iter().find(|(a, _)| *a == action) {
            Some((_, true)) => KeyState::On,
            Some((_, false)) => KeyState::InUse,
            None => KeyState::Off,
        }
    }
}

impl Drop for HotkeyService {
    fn drop(&mut self) {
        self.stop();
    }
}

// ── What Settings shows ──────────────────────────────────────────────────────

/// One binding in Settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HotkeyItem {
    /// `drawer` or `sos`.
    pub id: &'static str,
    /// What it does.
    pub label: &'static str,
    /// The binding (`Ctrl+Shift+O`).
    pub binding: String,
    /// `off` (game not running), `on`, `inUse`, `clash`.
    pub state: &'static str,
    /// A sentence for `inUse` / `clash`.
    pub problem: Option<String>,
}

/// The Hotkeys block in Settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HotkeysView {
    /// Drawer, SOS, then the mining reader.
    pub items: Vec<HotkeyItem>,
    /// What the clash check covers.
    pub note: String,
}

/// What Settings says the clash check covers.
pub const CLASH_NOTE: &str = "Checked against the key bindings you changed in the game (actionmaps.xml). The game's own default bindings are not in that file, so they are not checked.";
/// What Settings says without a game folder.
pub const NO_GAME_NOTE: &str = "The game folder was not found, so the game's key bindings could not be checked.";

/// A Settings item.
pub fn item(action: HotkeyAction, binding: &str, state: &KeyState) -> HotkeyItem {
    let (s, problem) = match state {
        KeyState::Off => ("off", None),
        KeyState::On => ("on", None),
        KeyState::InUse => ("inUse", Some(format!("{binding} is in use by another app. Pick another combination."))),
        KeyState::Clash { action: a } => ("clash", Some(clash_text(binding, a))),
    };
    HotkeyItem { id: action.as_str(), label: action.label(), binding: binding.to_owned(), state: s, problem }
}

/// "Ctrl+Shift+O is bound in the game to <action>. ..."
pub fn clash_text(binding: &str, game_action: &str) -> String {
    format!("{binding} is bound in the game to \u{201c}{game_action}\u{201d}. Pick another combination or change it in the game.")
}

/// The banner text when the SOS key is armed.
pub fn sos_armed_text(binding: &str) -> String {
    format!("Press {binding} again within {} s to send.", SOS_CONFIRM.as_secs())
}

// ── SOS: arm, then confirm ───────────────────────────────────────────────────

/// What a press of the SOS key did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SosPress {
    /// Armed: say so; a second press within the window sends.
    Armed,
    /// The second press in time: send now.
    Send,
    /// A send is still under way: ignored.
    Busy,
}

/// The SOS key's arm/confirm state. The clock is passed in, so tests drive it.
#[derive(Debug, Clone)]
pub struct SosArm {
    window: Duration,
    armed_at: Option<Instant>,
    sending: bool,
}

impl Default for SosArm {
    fn default() -> Self {
        Self::new(SOS_CONFIRM)
    }
}

impl SosArm {
    /// Disarmed, with this confirm window.
    pub fn new(window: Duration) -> Self {
        Self { window, armed_at: None, sending: false }
    }

    /// A press at `now`. An armed state older than the window counts as
    /// disarmed (no timer needed: it lapses silently).
    pub fn press(&mut self, now: Instant) -> SosPress {
        if self.sending {
            return SosPress::Busy;
        }
        match self.armed_at.take() {
            Some(at) if now.checked_duration_since(at).is_some_and(|d| d <= self.window) => {
                self.sending = true;
                SosPress::Send
            }
            _ => {
                self.armed_at = Some(now);
                SosPress::Armed
            }
        }
    }

    /// Whether a press at `now` would send.
    pub fn is_armed(&self, now: Instant) -> bool {
        !self.sending && self.armed_at.is_some_and(|at| now.checked_duration_since(at).is_some_and(|d| d <= self.window))
    }

    /// The send finished (sent or failed): the next press arms again.
    pub fn done(&mut self) {
        self.sending = false;
        self.armed_at = None;
    }

    /// Forget everything (game stopped).
    pub fn reset(&mut self) {
        *self = Self::new(self.window);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    #[test]
    fn parse_and_format() {
        for (text, canon) in [
            ("Ctrl+Shift+O", "Ctrl+Shift+O"),
            ("ctrl+shift+o", "Ctrl+Shift+O"),
            ("Shift + Ctrl + o", "Ctrl+Shift+O"),
            ("Control+Alt+5", "Ctrl+Alt+5"),
            ("Win+Alt+F12", "Alt+Win+F12"),
            ("Shift+F5", "Shift+F5"),
            ("meta+ctrl+Z", "Ctrl+Win+Z"),
            ("Alt+F24", "Alt+F24"),
            ("Ctrl+Alt+Shift+Win+A", "Ctrl+Alt+Shift+Win+A"),
        ] {
            let b = Binding::parse(text).unwrap_or_else(|e| panic!("{text}: {e:?}"));
            assert_eq!(b.to_string(), canon, "{text}");
            assert_eq!(Binding::parse(&b.to_string()), Ok(b), "round trip {text}");
        }
        assert_eq!(canonical("shift+ctrl+s").as_deref(), Some(DEFAULT_SOS));
        assert_eq!(canonical(DEFAULT_DRAWER).as_deref(), Some(DEFAULT_DRAWER));
    }

    #[test]
    fn refused_bindings() {
        use BindingError::*;
        for (text, why) in [
            ("", Malformed),
            ("O", NoModifier),
            ("F5", NoModifier),
            ("Shift+O", ShiftOnly),
            ("Shift+5", ShiftOnly),
            ("Ctrl+", Malformed),
            ("+O", Malformed),
            ("Ctrl++O", Malformed),
            ("Ctrl+Ctrl+O", Malformed),
            ("Ctrl+O+P", Malformed),
            ("Ctrl+O+Shift", Malformed),
            ("Ctrl+Shift", Malformed),
            ("Ctrl+Esc", BadKey),
            ("Ctrl+Space", BadKey),
            ("Ctrl+F0", BadKey),
            ("Ctrl+F25", BadKey),
            ("Ctrl+F05", BadKey),
            ("Ctrl+F100", BadKey),
            ("Ctrl+Ö", Malformed),
            ("Ctrl+\0", BadKey),
            ("Hyper+O", BadKey),
        ] {
            assert_eq!(Binding::parse(text), Err(why), "{text:?}");
        }
        assert_eq!(Binding::parse(&format!("Ctrl+{}", "A".repeat(MAX_BINDING_LEN))), Err(Malformed));
        assert_eq!(Binding::new(0x10, Key::Letter(b'A')), Err(Malformed));
    }

    #[test]
    fn virtual_key_codes() {
        let vk = |s: &str| Binding::parse(s).unwrap().key.vk();
        assert_eq!(vk("Ctrl+A"), 0x41);
        assert_eq!(vk("Ctrl+Z"), 0x5A);
        assert_eq!(vk("Ctrl+0"), 0x30);
        assert_eq!(vk("Ctrl+9"), 0x39);
        assert_eq!(vk("Ctrl+F1"), 0x70);
        assert_eq!(vk("Ctrl+F12"), 0x7B);
        assert_eq!(vk("Ctrl+F24"), 0x87);
        let b = Binding::parse("Ctrl+Alt+Shift+Win+O").unwrap();
        assert_eq!(b.mods, 0x2 | 0x1 | 0x4 | 0x8, "MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_WIN");
    }

    #[test]
    fn action_ids_round_trip() {
        for a in HotkeyAction::ALL {
            assert_eq!(HotkeyAction::from_id(a.id()), Some(a));
            assert!(a.id() > 0);
        }
        assert_eq!(HotkeyAction::from_id(0), None);
        assert_eq!(HotkeyAction::from_id(99), None);
        assert_eq!(HotkeyAction::parse_bindable("drawer"), Some(HotkeyAction::Drawer));
        assert_eq!(HotkeyAction::parse_bindable("sos"), Some(HotkeyAction::Sos));
        assert_eq!(HotkeyAction::parse_bindable("close"), None, "Escape is not bindable");
        assert_eq!(HotkeyAction::parse_bindable("Drawer"), None);
    }

    #[test]
    fn sos_arms_then_sends_within_three_seconds() {
        let t0 = Instant::now();
        let s = |ms: u64| t0 + Duration::from_millis(ms);
        let mut a = SosArm::default();
        assert!(!a.is_armed(t0));
        assert_eq!(a.press(s(0)), SosPress::Armed);
        assert!(a.is_armed(s(2999)));
        assert_eq!(a.press(s(2999)), SosPress::Send);
        // While sending, presses do nothing.
        assert_eq!(a.press(s(3100)), SosPress::Busy);
        assert_eq!(a.press(s(3200)), SosPress::Busy);
        a.done();
        // Next press arms again (never sends on one press).
        assert_eq!(a.press(s(3300)), SosPress::Armed);
        // Exactly at the edge still counts.
        assert_eq!(a.press(s(6300)), SosPress::Send);
    }

    #[test]
    fn sos_lapses_silently_without_a_second_press() {
        let t0 = Instant::now();
        let s = |ms: u64| t0 + Duration::from_millis(ms);
        let mut a = SosArm::default();
        assert_eq!(a.press(s(0)), SosPress::Armed);
        assert!(!a.is_armed(s(3001)), "lapsed");
        // A late press arms afresh instead of sending.
        assert_eq!(a.press(s(3001)), SosPress::Armed);
        assert_eq!(a.press(s(9000)), SosPress::Armed);
        assert_eq!(a.press(s(9500)), SosPress::Send);
        // Reset (game stopped) forgets a pending arm and a send in flight.
        let mut b = SosArm::default();
        assert_eq!(b.press(s(0)), SosPress::Armed);
        b.reset();
        assert_eq!(b.press(s(100)), SosPress::Armed);
        // A clock that goes backwards never sends.
        let mut c = SosArm::default();
        assert_eq!(c.press(s(5000)), SosPress::Armed);
        assert_eq!(c.press(s(1000)), SosPress::Armed);
        // A custom window.
        let mut d = SosArm::new(Duration::from_millis(500));
        assert_eq!(d.press(s(0)), SosPress::Armed);
        assert_eq!(d.press(s(600)), SosPress::Armed);
        assert_eq!(d.press(s(1000)), SosPress::Send);
    }

    #[test]
    fn texts_name_the_real_binding() {
        assert_eq!(sos_armed_text("Alt+F9"), "Press Alt+F9 again within 3 s to send.");
        let i = item(HotkeyAction::Drawer, "Ctrl+Shift+O", &KeyState::InUse);
        assert_eq!((i.id, i.state), ("drawer", "inUse"));
        assert!(i.problem.unwrap().contains("in use by another app"));
        let i = item(HotkeyAction::Sos, "Ctrl+Shift+S", &KeyState::Clash { action: "v_toggle_mining_mode".into() });
        assert_eq!(i.state, "clash");
        assert!(i.problem.unwrap().contains("v_toggle_mining_mode"));
        assert_eq!(item(HotkeyAction::Sos, "x", &KeyState::On).problem, None);
        assert_eq!(serde_json::to_value(item(HotkeyAction::Sos, "Ctrl+Shift+S", &KeyState::Off)).unwrap(), serde_json::json!({"id":"sos","label":"SOS (press twice within 3 s)","binding":"Ctrl+Shift+S","state":"off","problem":null}));
    }

    /// A backend that registers on the caller's thread: `taken` holds
    /// (mods, vk) pairs "another app" owns.
    #[derive(Default)]
    pub(crate) struct FakeBackend {
        pub taken: Mutex<Vec<(u8, u32)>>,
        pub registered: Arc<Mutex<Vec<(i32, u8, u32)>>>,
        pub threads: Arc<AtomicUsize>,
        pub starts: AtomicUsize,
    }

    struct FakeRunning {
        shared: Arc<Shared>,
        taken: Vec<(u8, u32)>,
        registered: Arc<Mutex<Vec<(i32, u8, u32)>>>,
        threads: Arc<AtomicUsize>,
    }

    impl FakeRunning {
        fn register(&self) {
            let reg = self.registered.clone();
            let reg2 = self.registered.clone();
            let taken = self.taken.clone();
            self.shared.register_all(
                move |id| reg.lock().unwrap().retain(|r| r.0 != id),
                move |id, m, vk| {
                    if taken.contains(&(m, vk)) {
                        return false;
                    }
                    reg2.lock().unwrap().push((id, m, vk));
                    true
                },
            );
        }
    }

    impl Running for FakeRunning {
        fn poke(&self) {
            self.register();
        }
        fn stop(self: Box<Self>) {
            self.registered.lock().unwrap().clear();
            self.threads.fetch_sub(1, SeqCst);
        }
    }

    impl Backend for Arc<FakeBackend> {
        fn start(&self, shared: Arc<Shared>) -> io::Result<Box<dyn Running>> {
            self.starts.fetch_add(1, SeqCst);
            self.threads.fetch_add(1, SeqCst);
            let r = FakeRunning { shared, taken: self.taken.lock().unwrap().clone(), registered: self.registered.clone(), threads: self.threads.clone() };
            r.register();
            Ok(Box::new(r))
        }
    }

    fn b(s: &str) -> Binding {
        Binding::parse(s).unwrap()
    }

    fn defaults() -> Vec<(HotkeyAction, Binding, Option<String>)> {
        vec![(HotkeyAction::Drawer, b(DEFAULT_DRAWER), None), (HotkeyAction::Sos, b(DEFAULT_SOS), None)]
    }

    type Pressed = Arc<Mutex<Vec<HotkeyAction>>>;

    fn service(fake: &Arc<FakeBackend>) -> (HotkeyService, Pressed, Arc<AtomicUsize>) {
        let pressed: Pressed = Arc::default();
        let changes = Arc::new(AtomicUsize::new(0));
        let (p, c) = (pressed.clone(), changes.clone());
        let svc = HotkeyService::new(Arc::new(fake.clone()), move |a| p.lock().unwrap().push(a), move || {
            c.fetch_add(1, SeqCst);
        });
        (svc, pressed, changes)
    }

    #[test]
    fn service_lifecycle_one_thread_registers_and_stops() {
        let fake = Arc::new(FakeBackend::default());
        let (svc, pressed, changes) = service(&fake);
        assert!(!svc.is_running());
        assert_eq!(svc.state(HotkeyAction::Drawer), KeyState::Off);
        svc.start(&defaults()).unwrap();
        assert_eq!(fake.threads.load(SeqCst), 1);
        assert_eq!(svc.state(HotkeyAction::Drawer), KeyState::On);
        assert_eq!(svc.state(HotkeyAction::Sos), KeyState::On);
        assert_eq!(*fake.registered.lock().unwrap(), vec![(1, 0x6, 0x4F), (2, 0x6, 0x53)]);
        // Re-binding reuses the thread.
        svc.start(&[(HotkeyAction::Drawer, b("Alt+F9"), None), (HotkeyAction::Sos, b(DEFAULT_SOS), None)]).unwrap();
        assert_eq!((fake.starts.load(SeqCst), fake.threads.load(SeqCst)), (1, 1));
        assert_eq!(*fake.registered.lock().unwrap(), vec![(1, 0x1, 0x78), (2, 0x6, 0x53)]);
        // Escape only while the drawer is open.
        svc.set_escape(true);
        assert!(fake.registered.lock().unwrap().contains(&(3, 0, VK_ESCAPE)));
        svc.set_escape(false);
        assert!(!fake.registered.lock().unwrap().iter().any(|r| r.0 == 3));
        // Presses reach the app; unknown ids are dropped.
        svc.shared.pressed(1);
        svc.shared.pressed(2);
        svc.shared.pressed(42);
        assert_eq!(*pressed.lock().unwrap(), vec![HotkeyAction::Drawer, HotkeyAction::Sos]);
        // Stop: nothing registered, no thread, states back to off.
        let before = changes.load(SeqCst);
        svc.stop();
        assert!(!svc.is_running());
        assert_eq!(fake.threads.load(SeqCst), 0);
        assert!(fake.registered.lock().unwrap().is_empty());
        assert_eq!(svc.state(HotkeyAction::Sos), KeyState::Off);
        assert!(changes.load(SeqCst) > before, "Settings told");
        svc.stop(); // twice is fine
        // Escape while stopped does nothing (and starts nothing).
        svc.set_escape(true);
        assert_eq!(fake.threads.load(SeqCst), 0);
        // A new start begins without Escape.
        svc.start(&defaults()).unwrap();
        assert!(!fake.registered.lock().unwrap().iter().any(|r| r.0 == 3));
        drop(svc);
        assert_eq!(fake.threads.load(SeqCst), 0, "dropping the service stops the thread");
    }

    #[test]
    fn taken_and_clashing_keys_are_reported_not_fatal() {
        let fake = Arc::new(FakeBackend::default());
        fake.taken.lock().unwrap().push((0x6, 0x4F)); // Ctrl+Shift+O held by another app
        let (svc, _, _) = service(&fake);
        svc.start(&[(HotkeyAction::Drawer, b(DEFAULT_DRAWER), None), (HotkeyAction::Sos, b(DEFAULT_SOS), Some("v_toggle_x".into()))]).unwrap();
        assert!(svc.is_running());
        assert_eq!(svc.state(HotkeyAction::Drawer), KeyState::InUse);
        assert_eq!(svc.state(HotkeyAction::Sos), KeyState::Clash { action: "v_toggle_x".into() });
        assert!(fake.registered.lock().unwrap().is_empty(), "neither registered");
        // Escape still works with the drawer key taken.
        svc.set_escape(true);
        assert_eq!(*fake.registered.lock().unwrap(), vec![(3, 0, VK_ESCAPE)]);
    }

    #[test]
    fn a_backend_that_fails_leaves_the_service_stopped() {
        struct Broken;
        impl Backend for Broken {
            fn start(&self, _: Arc<Shared>) -> io::Result<Box<dyn Running>> {
                Err(io::Error::other("no"))
            }
        }
        let svc = HotkeyService::new(Arc::new(Broken), |_| {}, || {});
        assert!(svc.start(&defaults()).is_err());
        assert!(!svc.is_running());
        assert_eq!(svc.state(HotkeyAction::Drawer), KeyState::Off);
        #[cfg(not(windows))]
        assert!(HotkeyService::new(system(), |_| {}, || {}).start(&defaults()).is_err());
    }

    #[test]
    fn key_checks_fire_once_per_press_with_exact_modifiers() {
        let fake = Arc::new(FakeBackend::default());
        let (svc, pressed, _) = service(&fake);
        svc.start(&defaults()).unwrap();
        let held: Arc<Mutex<Vec<u32>>> = Arc::default();
        let h = held.clone();
        let down = move |vk: u32| h.lock().unwrap().contains(&vk);
        let set = |keys: &[u32]| *held.lock().unwrap() = keys.to_vec();
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        // Held when the game comes to the front: no press.
        set(&[0x11, 0x10, 0x4F]);
        svc.shared.begin_checks(&down);
        svc.shared.check_keys(&down, at(0));
        assert!(pressed.lock().unwrap().is_empty());
        // Let go, then Ctrl+Shift+O: one drawer press, not repeated while held.
        set(&[]);
        svc.shared.check_keys(&down, at(50));
        set(&[0x11, 0x10, 0x4F]);
        svc.shared.check_keys(&down, at(400));
        svc.shared.check_keys(&down, at(450));
        svc.shared.check_keys(&down, at(900));
        assert_eq!(*pressed.lock().unwrap(), vec![HotkeyAction::Drawer]);
        // The same press also arriving as WM_HOTKEY is still one press.
        svc.shared.pressed_at(HotkeyAction::Drawer.id(), at(420));
        assert_eq!(pressed.lock().unwrap().len(), 1);
        // Two WM_HOTKEY presses 100 ms apart are two presses (a quick double tap).
        svc.shared.pressed_at(HotkeyAction::Mining.id(), at(10_000));
        svc.shared.pressed_at(HotkeyAction::Mining.id(), at(10_100));
        assert_eq!(pressed.lock().unwrap().iter().filter(|a| **a == HotkeyAction::Mining).count(), 2);
        pressed.lock().unwrap().retain(|a| *a != HotkeyAction::Mining);
        // O with Ctrl only, or with Ctrl+Shift+Alt: not the binding.
        set(&[]);
        svc.shared.check_keys(&down, at(1000));
        set(&[0x11, 0x4F]);
        svc.shared.check_keys(&down, at(1500));
        set(&[]);
        svc.shared.check_keys(&down, at(1550));
        set(&[0x11, 0x10, 0x12, 0x4F]);
        svc.shared.check_keys(&down, at(2000));
        assert_eq!(pressed.lock().unwrap().len(), 1);
        // Right-hand Win counts as Win for a Win binding.
        svc.start(&[(HotkeyAction::Drawer, b("Win+F9"), None)]).unwrap();
        set(&[]);
        svc.shared.check_keys(&down, at(2100));
        set(&[0x5C, 0x78]);
        svc.shared.check_keys(&down, at(2600));
        assert_eq!(*pressed.lock().unwrap(), vec![HotkeyAction::Drawer, HotkeyAction::Drawer]);
        // SOS twice, a second apart: two presses (arming, then sending).
        svc.start(&defaults()).unwrap();
        for (i, ms) in [4000u64, 5000].into_iter().enumerate() {
            set(&[]);
            svc.shared.check_keys(&down, at(ms - 100));
            set(&[0x11, 0x10, 0x53]);
            svc.shared.check_keys(&down, at(ms));
            assert_eq!(pressed.lock().unwrap().iter().filter(|a| **a == HotkeyAction::Sos).count(), i + 1);
        }
        // Escape only while the drawer is open.
        set(&[]);
        svc.shared.check_keys(&down, at(6000));
        set(&[VK_ESCAPE]);
        svc.shared.check_keys(&down, at(6100));
        assert!(!pressed.lock().unwrap().contains(&HotkeyAction::Close));
        svc.set_escape(true);
        set(&[]);
        svc.shared.check_keys(&down, at(6200));
        set(&[VK_ESCAPE]);
        svc.shared.check_keys(&down, at(6300));
        assert_eq!(pressed.lock().unwrap().last(), Some(&HotkeyAction::Close));
    }
}
