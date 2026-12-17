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
//! - It blocks in `GetMessageW` (no timeout, no polling). `WM_HOTKEY` is
//!   handed to [`Shared::pressed`]; [`WM_REBIND`] (posted by the app when
//!   the bindings change or the drawer opens/closes) registers again;
//!   `WM_QUIT` unregisters every key and ends the thread.
//! - `RegisterHotKey` failing (another app holds the combination) is only
//!   reported (`Shared::register_all` records it); the thread carries on.
//!
//! Hotkeys are per-thread: only this thread registers and unregisters them.

use crate::hotkeys::{Backend, Running, Shared, THREAD_NAME};
use std::io;
use std::ptr;
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey, MOD_NOREPEAT};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetMessageW, PeekMessageW, PostThreadMessageW, MSG, PM_NOREMOVE, WM_APP, WM_HOTKEY, WM_QUIT};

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
    shared.register_all(unregister, register);
    let _ = ready.send(tid);
    loop {
        // SAFETY: as above; NULL window = every message of this thread.
        // Returns 0 for WM_QUIT and -1 on error (both end the loop).
        let r = unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) };
        if r == 0 || r == -1 {
            break;
        }
        match msg.message {
            WM_HOTKEY => shared.pressed(msg.wParam as i32),
            WM_REBIND => shared.register_all(unregister, register),
            _ => {}
        }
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
