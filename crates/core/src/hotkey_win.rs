//! The hotkey thread (Windows only): `asop-hotkeys`.
//!
//! A module with `unsafe` (each call has a `SAFETY:` note), alongside
//! `winsys`, `auth::credman` and `toast`. What it does:
//!
//! - The thread makes its message queue (`PeekMessageW(PM_NOREMOVE)`), then
//!   registers the wanted keys with `RegisterHotKey(NULL, id, mods |
//!   MOD_NOREPEAT, vk)`. With no window, Windows posts `WM_HOTKEY` to the
//!   registering thread's own queue, so no window class or message-only
//!   window is needed (the same as one with `HWND_MESSAGE`, with less to
//!   create and destroy).
//! - With the game in the background it blocks in `GetMessageW` (no
//!   timeout, no polling). `WM_HOTKEY` is
//!   handed to [`Shared::pressed`]; [`WM_REBIND`] (posted by the app when
//!   the bindings change or the drawer opens/closes) registers again;
//!   `WM_QUIT` unregisters every key and ends the thread.
//! - `RegisterHotKey` failing (another app holds the combination) is only
//!   reported (`Shared::register_all` records it); the thread carries on.
//!
//! - Star Citizen switches registered hotkeys off while it has focus (see
//!   `hotkeys`). The thread listens for Windows' foreground event
//!   (`SetWinEventHook(EVENT_SYSTEM_FOREGROUND)`, out of context: delivered
//!   to this thread's queue, nothing loaded into any other process). While
//!   the window in front is the game's (class `CryENGINE` or title `Star
//!   Citizen`) or the overlay's own, it waits with `MsgWaitForMultipleObjects` for at most
//!   [`KEY_CHECK_EVERY`] and then looks at its own combinations' keys
//!   ([`Shared::check_keys`], `GetAsyncKeyState`). Any other window in front:
//!   back to `GetMessageW`.
//!
//! Hotkeys are per-thread: only this thread registers and unregisters them.

use crate::hotkeys::{Backend, Running, Shared, KEY_CHECK_EVERY, THREAD_NAME};
use std::cell::Cell;
use std::io;
use std::time::Instant;
use std::ptr;
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;
use windows_sys::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows_sys::Win32::Foundation::{HWND, WAIT_TIMEOUT};
use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, RegisterHotKey, UnregisterHotKey, MOD_NOREPEAT};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetMessageW, GetWindowTextW, GetWindowThreadProcessId, MsgWaitForMultipleObjects, PeekMessageW, PostThreadMessageW, EVENT_SYSTEM_FOREGROUND, MSG, PM_NOREMOVE, PM_REMOVE,
    QS_ALLINPUT, WINEVENT_OUTOFCONTEXT, WM_APP, WM_HOTKEY, WM_QUIT,
};

/// Star Citizen's main window: its class (CryEngine), or its title.
const GAME_CLASS: &str = "CryENGINE";
/// See [`GAME_CLASS`].
const GAME_TITLE: &str = "Star Citizen";

thread_local! {
    /// The game's window is in front (set by the foreground event, this thread only).
    static GAME_FRONT: Cell<bool> = const { Cell::new(false) };
}

fn window_text(hwnd: HWND, class: bool) -> String {
    let mut buf = [0u16; 64];
    // SAFETY: `buf` is a live buffer of the length passed; a stale window
    // handle makes the call return 0, it never touches other memory.
    let n = unsafe {
        if class {
            GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32)
        } else {
            GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32)
        }
    };
    String::from_utf16_lossy(&buf[..n.clamp(0, buf.len() as i32) as usize])
}

/// Whether `hwnd` is the game's window (only Windows is asked, never the
/// game), or this app's own overlay. Opening the drawer over the game makes
/// Windows report the overlay in front for a moment even when it is refused
/// the foreground and the game keeps it (seen in CI, Dec 22): counting the
/// overlay too keeps the keys checked, so the same key closes the drawer.
fn is_game(hwnd: HWND) -> bool {
    if hwnd.is_null() {
        return false;
    }
    if window_text(hwnd, true) == GAME_CLASS || window_text(hwnd, false) == GAME_TITLE {
        return true;
    }
    let mut pid = 0u32;
    // SAFETY: `pid` is a live u32 the call fills; a stale handle returns 0.
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    // SAFETY: no arguments.
    pid == unsafe { GetCurrentProcessId() } && window_text(hwnd, false) == crate::overlay::TITLE
}

unsafe extern "system" fn on_foreground(_: HWINEVENTHOOK, _: u32, hwnd: HWND, _: i32, _: i32, _: u32, _: u32) {
    GAME_FRONT.with(|f| f.set(is_game(hwnd)));
    eprintln!("PROBE foreground {:?} class {} title {} game {}", hwnd, window_text(hwnd, true), window_text(hwnd, false), is_game(hwnd));
}

fn key_down(vk: u32) -> bool {
    // SAFETY: plain value in, plain value out.
    (unsafe { GetAsyncKeyState(vk as i32) } as u16) & 0x8000 != 0
}

/// "Register the wanted keys again" (a private thread message).
const WM_REBIND: u32 = WM_APP + 0x51;

/// `RegisterHotKey` on the calling thread's queue.
pub(crate) struct WinBackend;

struct Thread {
    tid: u32,
    join: Option<JoinHandle<()>>,
}

impl Thread {
    fn post(&self, msg: u32) -> bool {
        // SAFETY: plain values; a thread id that has no queue (any more)
        // makes the call fail, it never touches memory.
        unsafe { PostThreadMessageW(self.tid, msg, 0, 0) != 0 }
    }
}

impl Running for Thread {
    fn poke(&self) {
        if !self.post(WM_REBIND) {
            eprintln!("hotkeys: could not reach the hotkey thread");
        }
    }

    fn stop(mut self: Box<Self>) {
        // The queue exists from the thread's first instruction after the
        // start handshake, so WM_QUIT cannot be lost.
        self.post(WM_QUIT);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for Thread {
    fn drop(&mut self) {
        if let Some(j) = self.join.take() {
            self.post(WM_QUIT);
            let _ = j.join();
        }
    }
}

fn unregister(id: i32) {
    // SAFETY: NULL window = this thread's hotkeys; an id that is not
    // registered makes the call fail harmlessly.
    unsafe { UnregisterHotKey(ptr::null_mut(), id) };
}

fn register(id: i32, mods: u8, vk: u32) -> bool {
    // SAFETY: plain values; NULL window = post WM_HOTKEY to this thread.
    unsafe { RegisterHotKey(ptr::null_mut(), id, u32::from(mods) | MOD_NOREPEAT, vk) != 0 }
}

fn run(shared: &Shared, ready: mpsc::Sender<u32>) {
    let mut msg = MSG::default();
    // SAFETY: `msg` is a plain struct the call may fill; PM_NOREMOVE only
    // makes Windows create this thread's message queue.
    unsafe { PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_NOREMOVE) };
    // SAFETY: no arguments.
    let tid = unsafe { GetCurrentThreadId() };
    // SAFETY: an out-of-context hook with a plain callback in this module;
    // its events are delivered to this thread's queue and the hook is
    // removed below, on this thread, before the thread ends.
    let hook = unsafe { SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, ptr::null_mut(), Some(on_foreground), 0, 0, WINEVENT_OUTOFCONTEXT) };
    if hook.is_null() {
        eprintln!("hotkeys: no foreground events; in-game key checks are off");
    }
    // SAFETY: no arguments.
    GAME_FRONT.with(|f| f.set(is_game(unsafe { GetForegroundWindow() })));
    shared.register_all(unregister, register);
    let _ = ready.send(tid);
    let handle = |m: &MSG| match { eprintln!("PROBE msg 0x{:x} w {}", m.message, m.wParam); m.message } {
        WM_HOTKEY => shared.pressed(m.wParam as i32),
        WM_REBIND => shared.register_all(unregister, register),
        _ => {}
    };
    let mut checking = false;
    let mut next = Instant::now();
    'outer: loop {
        let front = !hook.is_null() && GAME_FRONT.with(Cell::get);
        if front != checking {
            eprintln!("PROBE checking {front}");
        }
        if front && !checking {
            shared.begin_checks(key_down);
            next = Instant::now() + KEY_CHECK_EVERY;
        }
        checking = front;
        if !front {
            // SAFETY: as above; NULL window = every message of this thread.
            // Returns 0 for WM_QUIT and -1 on error (both end the loop).
            let r = unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) };
            if r == 0 || r == -1 {
                break;
            }
            handle(&msg);
            continue;
        }
        let wait = next.saturating_duration_since(Instant::now()).as_millis().min(u128::from(u32::MAX)) as u32;
        // SAFETY: no handles; wakes for any message or after `wait` ms.
        let r = unsafe { MsgWaitForMultipleObjects(0, ptr::null(), 0, wait, QS_ALLINPUT) };
        if r != WAIT_TIMEOUT {
            // SAFETY: as above; PM_REMOVE takes each message off the queue
            // (and delivers the foreground events on the way).
            while unsafe { PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
                if msg.message == WM_QUIT {
                    break 'outer;
                }
                handle(&msg);
            }
        }
        if Instant::now() >= next {
            if GAME_FRONT.with(Cell::get) {
                shared.check_keys(key_down, Instant::now());
            }
            next = Instant::now() + KEY_CHECK_EVERY;
        }
    }
    if !hook.is_null() {
        // SAFETY: the hook this thread set above.
        unsafe { UnhookWinEvent(hook) };
    }
    for a in crate::hotkeys::HotkeyAction::ALL {
        unregister(a.id());
    }
}

impl Backend for WinBackend {
    fn start(&self, shared: Arc<Shared>) -> io::Result<Box<dyn Running>> {
        let (tx, rx) = mpsc::channel();
        let join = std::thread::Builder::new().name(THREAD_NAME.into()).spawn(move || run(&shared, tx))?;
        match rx.recv() {
            Ok(tid) => Ok(Box::new(Thread { tid, join: Some(join) })),
            Err(_) => {
                let _ = join.join();
                Err(io::Error::other("the hotkey thread ended before it was ready"))
            }
        }
    }
}
