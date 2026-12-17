//! Windows calls for the game watcher and the Game.log reader (Windows only).
//!
//! The second place in the crate with `unsafe` (the first is
//! `auth::credman`): thin wrappers over kernel32, each call with a `SAFETY:`
//! note. Nothing here starts a thread, timer or poll loop; every wait blocks
//! on kernel objects (an event, a directory change, a process handle).
//!
//! What is used, and why:
//! - `CreateEventW` / `SetEvent`: the stop signal every wait also waits on.
//! - `CreateFileW` + `ReadDirectoryChangesW` (overlapped): the ONE directory
//!   watch on the game's install folder while the game is closed.
//! - `CreateToolhelp32Snapshot` / `Process32*W`: one look at the process
//!   list, only after a directory event (or once at start-up).
//! - `OpenProcess(SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION)`,
//!   `QueryFullProcessImageNameW`, `WaitForMultipleObjects`: learn where the
//!   game runs from and wait for it to exit. These rights are what any user
//!   process may ask for another of the same user; no admin, no debug rights,
//!   no memory access.
//! - `FindFirstChangeNotificationW`: Game.log's folder, only while the game
//!   runs.
//! - `GetFileInformationByHandle`: Game.log's file index, to tell a new log
//!   from the old one growing.
//! - `ShellExecuteW` ("open"): hand ASOP's sign-in page to the default
//!   browser. Only [`crate::auth::open_sign_in_page`] calls it, and only for
//!   an address [`crate::auth::is_sign_in_page`] accepts.
//! - user32 `SetLayeredWindowAttributes`, `ShowWindow(SW_SHOWNOACTIVATE)`,
//!   `SetWindowPos(HWND_TOPMOST, SWP_NOACTIVATE)`: show the in-game overlay
//!   window without ever activating it (it must not take focus from the
//!   game), and give its layered (click-through) style the attributes
//!   Windows needs before it draws a layered window. Only
//!   [`crate::overlay::show_without_focus`] calls it, with the app's own
//!   overlay window.
//! - user32 `SetWindowDisplayAffinity`: leave the overlay out of screen
//!   copies while the mining reader runs ([`crate::overlay::exclude_from_capture`]).
//! - user32 `GetForegroundWindow` / `SetForegroundWindow`: the overlay
//!   drawer records which window had the foreground when it opens (the
//!   game), takes the foreground so the player can click and press Escape,
//!   and hands it back when it closes. Opening and closing the drawer
//!   re-apply the window's styles, so [`crate::overlay::show_without_focus`]
//!   runs again after each (layered attributes, shown without activation).

use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::ptr;
use std::time::Duration;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_OPERATION_ABORTED, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification,
    GetFileInformationByHandle, ReadDirectoryChangesW, BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, OpenProcess, QueryFullProcessImageNameW, SetEvent, WaitForMultipleObjects, INFINITE,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

fn wide(p: &Path) -> Vec<u16> {
    p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}

/// A kernel handle closed on drop.
struct Owned(HANDLE);

// SAFETY: a kernel handle is a process-wide value; any thread may wait on or
// close it. Each `Owned` is closed exactly once (in `drop`).
unsafe impl Send for Owned {}
unsafe impl Sync for Owned {}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful Create*/Open* call and is
        // owned by this value alone.
        unsafe { CloseHandle(self.0) };
    }
}

/// A manual-reset event: the stop signal.
pub(crate) struct Event(Owned);

impl Event {
    pub(crate) fn new() -> io::Result<Self> {
        // SAFETY: no security attributes, no name; returns null on failure.
        let h = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        if h.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(Owned(h)))
    }
    pub(crate) fn set(&self) {
        // SAFETY: valid event handle owned by self.
        unsafe { SetEvent(self.0 .0) };
    }
    fn raw(&self) -> HANDLE {
        self.0 .0
    }
}

/// Outcome of waiting on an object together with the stop event.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Woke {
    /// The object was signalled.
    Object,
    /// The stop event was set.
    Stop,
    /// The timeout passed.
    Timeout,
}

fn wait2(object: HANDLE, stop: &Event, timeout: Option<Duration>) -> io::Result<Woke> {
    let handles = [stop.raw(), object];
    let ms = timeout.map_or(INFINITE, |d| d.as_millis().min(u128::from(INFINITE - 1)) as u32);
    // SAFETY: two valid handles that outlive the call; bWaitAll = FALSE.
    let r = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, ms) };
    // The stop event is listed first so that it wins when both are set.
    match r {
        x if x == WAIT_OBJECT_0 => Ok(Woke::Stop),
        x if x == WAIT_OBJECT_0 + 1 => Ok(Woke::Object),
        WAIT_TIMEOUT => Ok(Woke::Timeout),
        _ => Err(io::Error::last_os_error()),
    }
}

// ── The directory watch ──────────────────────────────────────────────────────

/// Bytes in the change buffer. Below 64 KiB, the limit for network drives.
const DIR_BUF_WORDS: usize = 8 * 1024; // 32 KiB

/// `ReadDirectoryChangesW` on one folder (and, with `subtree`, everything
/// under it), overlapped so the wait can also end on the stop event.
pub(crate) struct DirWatch {
    dir: Owned,
    event: Event,
    // Boxed: the kernel writes into these while a read is pending, so they
    // must not move. Freed only after the read is cancelled and finished.
    ov: Box<OVERLAPPED>,
    buf: Box<[u32; DIR_BUF_WORDS]>,
    pending: bool,
    subtree: bool,
    filter: FILE_NOTIFY_CHANGE,
}

// SAFETY: the OVERLAPPED holds raw handles (its event) and the kernel may
// write into the boxed buffer while a read is pending; both are owned by this
// value, used by one thread at a time (`&mut self`), and the pending read is
// cancelled and drained in `drop` on whichever thread drops it.
unsafe impl Send for DirWatch {}

impl DirWatch {
    /// Open the folder (read sharing for everybody, so the game and the
    /// launcher can rename, write and delete in it). The first read is armed
    /// by the first `wait`, on the waiting thread: Windows cancels a pending
    /// read when the thread that issued it exits, so it must be issued by the
    /// thread that keeps waiting (the app opens the watch on a short-lived
    /// pool thread).
    pub(crate) fn open(path: &Path, subtree: bool, filter: FILE_NOTIFY_CHANGE) -> io::Result<Self> {
        let name = wide(path);
        // SAFETY: NUL-terminated path; FILE_FLAG_BACKUP_SEMANTICS is what
        // opens a directory (no backup privilege is used or needed for a
        // folder the user can list).
        let h = unsafe {
            CreateFileW(
                name.as_ptr(),
                FILE_LIST_DIRECTORY,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
                ptr::null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let dir = Owned(h);
        let event = Event::new()?;
        let mut ov: Box<OVERLAPPED> = Box::default();
        ov.hEvent = event.raw();
        Ok(Self { dir, event, ov, buf: Box::new([0u32; DIR_BUF_WORDS]), pending: false, subtree, filter })
    }

    /// Issue the read now (on the calling thread) if none is pending.
    pub(crate) fn ensure_armed(&mut self) -> io::Result<()> {
        if self.pending {
            Ok(())
        } else {
            self.arm()
        }
    }

    fn arm(&mut self) -> io::Result<()> {
        // The event is manual-reset: clear it before the next read.
        self.ov.Internal = 0;
        self.ov.InternalHigh = 0;
        // SAFETY: buffer and OVERLAPPED are boxed (stable addresses) and live
        // until the read completes or is cancelled and drained in `drop`.
        let ok = unsafe {
            windows_sys::Win32::System::Threading::ResetEvent(self.event.raw());
            ReadDirectoryChangesW(
                self.dir.0,
                self.buf.as_mut_ptr().cast(),
                (DIR_BUF_WORDS * 4) as u32,
                i32::from(self.subtree),
                self.filter,
                ptr::null_mut(),
                &mut *self.ov,
                None,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        self.pending = true;
        Ok(())
    }

    /// Block until the folder changes (`Some(raw FILE_NOTIFY_INFORMATION
    /// bytes)`, empty after a buffer overflow) or `stop` is set (`None`).
    /// An error means the watch is gone (folder deleted, drive removed).
    pub(crate) fn wait(&mut self, stop: &Event) -> io::Result<Option<Vec<u8>>> {
        if !self.pending {
            self.arm()?;
        }
        match wait2(self.event.raw(), stop, None)? {
            Woke::Stop => return Ok(None),
            Woke::Timeout => return Ok(Some(Vec::new())),
            Woke::Object => {}
        }
        let mut n = 0u32;
        // SAFETY: the read on this handle and OVERLAPPED has completed (its
        // event is set); bWait = FALSE.
        let ok = unsafe { GetOverlappedResult(self.dir.0, &*self.ov, &mut n, 0) };
        self.pending = false;
        if ok == 0 {
            let e = io::Error::last_os_error();
            if e.raw_os_error() == Some(ERROR_OPERATION_ABORTED as i32) {
                // Cancelled (not by us): arm again and report "maybe changed".
                self.arm()?;
                return Ok(Some(Vec::new()));
            }
            return Err(e);
        }
        let n = (n as usize).min(DIR_BUF_WORDS * 4);
        // SAFETY: the kernel wrote `n` bytes into the buffer, which is
        // 4-byte aligned and DIR_BUF_WORDS * 4 bytes long.
        let bytes = unsafe { std::slice::from_raw_parts(self.buf.as_ptr().cast::<u8>(), n) }.to_vec();
        self.arm()?;
        Ok(Some(bytes))
    }
}

impl Drop for DirWatch {
    fn drop(&mut self) {
        if self.pending {
            let mut n = 0u32;
            // SAFETY: cancel the read on our handle, then wait (bWait = TRUE)
            // until the kernel is done with the buffer before it is freed.
            unsafe {
                CancelIoEx(self.dir.0, &*self.ov);
                GetOverlappedResult(self.dir.0, &*self.ov, &mut n, 1);
            }
        }
    }
}

// ── Folder change notification (Game.log while the game runs) ────────────────

/// `FindFirstChangeNotificationW` on one folder (not its subfolders).
pub(crate) struct ChangeNotify(HANDLE);

// SAFETY: see `Owned`.
unsafe impl Send for ChangeNotify {}

impl ChangeNotify {
    pub(crate) fn open(dir: &Path, filter: FILE_NOTIFY_CHANGE) -> io::Result<Self> {
        let name = wide(dir);
        // SAFETY: NUL-terminated path; returns INVALID_HANDLE_VALUE on failure.
        let h = unsafe { FindFirstChangeNotificationW(name.as_ptr(), 0, filter) };
        if h == INVALID_HANDLE_VALUE || h.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(h))
    }

    /// Wait for a change, the stop event or the timeout.
    pub(crate) fn wait(&mut self, stop: &Event, timeout: Duration) -> io::Result<Woke> {
        let w = wait2(self.0, stop, Some(timeout))?;
        if w == Woke::Object {
            // SAFETY: valid change handle; re-arms it for the next change.
            unsafe { FindNextChangeNotification(self.0) };
        }
        Ok(w)
    }
}

impl Drop for ChangeNotify {
    fn drop(&mut self) {
        // SAFETY: handle from FindFirstChangeNotificationW, closed once.
        unsafe { FindCloseChangeNotification(self.0) };
    }
}

// ── Processes ────────────────────────────────────────────────────────────────

/// Ids of running processes whose file name equals `exe` (ASCII case
/// ignored). One snapshot of the process list.
pub(crate) fn processes_named(exe: &str) -> Vec<u32> {
    let mut out = Vec::new();
    // SAFETY: snapshot of processes only; INVALID_HANDLE_VALUE on failure.
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap == INVALID_HANDLE_VALUE {
        return out;
    }
    let snap = Owned(snap);
    let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    // SAFETY: valid snapshot handle and a PROCESSENTRY32W with dwSize set.
    let mut ok = unsafe { Process32FirstW(snap.0, &mut e) };
    while ok != 0 {
        let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
        let name = String::from_utf16_lossy(&e.szExeFile[..len]);
        if name.eq_ignore_ascii_case(exe) {
            out.push(e.th32ProcessID);
        }
        // SAFETY: as above.
        ok = unsafe { Process32NextW(snap.0, &mut e) };
    }
    out
}

/// A process opened for waiting (SYNCHRONIZE) and for its image path
/// (PROCESS_QUERY_LIMITED_INFORMATION). Nothing more.
pub(crate) struct Process(Owned);

impl Process {
    pub(crate) fn open(pid: u32) -> io::Result<Self> {
        // SAFETY: plain OpenProcess; null on failure.
        let h = unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if h.is_null() {
            // Some protected processes refuse the query right: wait-only.
            // SAFETY: as above.
            let h = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
            if h.is_null() {
                return Err(io::Error::last_os_error());
            }
            return Ok(Self(Owned(h)));
        }
        Ok(Self(Owned(h)))
    }

    /// Full path of the process's exe, if Windows tells us.
    pub(crate) fn image(&self) -> Option<PathBuf> {
        let mut buf = vec![0u16; 32 * 1024];
        let mut len = buf.len() as u32;
        // SAFETY: buffer of `len` u16s; len is updated to the length written.
        let ok = unsafe { QueryFullProcessImageNameW(self.0 .0, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) };
        if ok == 0 {
            return None;
        }
        buf.truncate(len as usize);
        Some(PathBuf::from(OsString::from_wide(&buf)))
    }

    /// Block until the process exits (true) or `stop` is set (false).
    pub(crate) fn wait(&self, stop: &Event) -> io::Result<bool> {
        Ok(wait2(self.0 .0, stop, None)? == Woke::Object)
    }
}

// ── Files ────────────────────────────────────────────────────────────────────

/// (volume serial, file index) of an open file: the same file keeps it while
/// it grows; a re-created Game.log gets a new one. (Creation time is no good:
/// NTFS "tunnels" it to a file re-created under the same name.)
pub(crate) fn file_id(f: &File) -> Option<(u64, u64)> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: a valid file handle borrowed from `f` for the call; `info` is a
    // plain struct the call fills.
    let ok = unsafe { GetFileInformationByHandle(f.as_raw_handle() as HANDLE, &mut info) };
    if ok == 0 {
        return None;
    }
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    Some((u64::from(info.dwVolumeSerialNumber), index))
}

// ── Browser ──────────────────────────────────────────────────────────────────

/// Ask Windows to open `url` in the person's default browser. The caller
/// checks the address; this only passes it on.
pub(crate) fn open_in_browser(url: &str) -> io::Result<()> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let wide = |s: &str| std::ffi::OsStr::new(s).encode_wide().chain(Some(0)).collect::<Vec<u16>>();
    let (verb, file) = (wide("open"), wide(url));
    // SAFETY: both strings are NUL-terminated UTF-16 that outlive the call;
    // no window, parameters or directory. The result is a status code
    // (> 32 = success), never a handle to close.
    let r = unsafe { ShellExecuteW(ptr::null_mut(), verb.as_ptr(), file.as_ptr(), ptr::null(), ptr::null(), SW_SHOWNORMAL) };
    if (r as isize) > 32 {
        Ok(())
    } else {
        Err(io::Error::other(format!("ShellExecuteW failed ({})", r as isize)))
    }
}

// ── The overlay window ───────────────────────────────────────────────────────

/// Leave the app's overlay window out of screen copies (`WDA_EXCLUDEFROMCAPTURE`,
/// Windows 10 2004+) while the mining reader copies the screen, so the banner
/// is never read as the scan number; `WDA_NONE` puts it back. True if done.
pub(crate) fn exclude_from_capture(hwnd: isize, exclude: bool) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{IsWindow, SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE};
    let h = hwnd as windows_sys::Win32::Foundation::HWND;
    // SAFETY: plain values only; user32 checks the window handle and fails
    // on one that is not a window of this process.
    unsafe { IsWindow(h) != 0 && SetWindowDisplayAffinity(h, if exclude { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE }) != 0 }
}

/// Show `hwnd` (the app's own overlay window: layered and click-through)
/// topmost without activating it. True if every call succeeded.
pub(crate) fn show_overlay(hwnd: isize) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        IsWindow, SetLayeredWindowAttributes, SetWindowPos, ShowWindow, HWND_TOPMOST, LWA_ALPHA, SWP_NOACTIVATE,
        SWP_NOMOVE, SWP_NOSIZE, SW_SHOWNOACTIVATE,
    };
    let h = hwnd as windows_sys::Win32::Foundation::HWND;
    // SAFETY: user32 checks every window handle it is given; a handle that
    // is not a window makes these calls fail with an error, never touch
    // memory. No pointers are passed.
    unsafe {
        if IsWindow(h) == 0 {
            return false;
        }
        // Full alpha: the page draws its own see-through parts; without
        // attributes Windows does not draw a layered window at all.
        let a = SetLayeredWindowAttributes(h, 0, 255, LWA_ALPHA) != 0;
        // The return value is the previous visibility, not success.
        ShowWindow(h, SW_SHOWNOACTIVATE);
        let b = SetWindowPos(h, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) != 0;
        a && b
    }
}

/// The foreground window (0 if none).
pub(crate) fn foreground() -> isize {
    // SAFETY: no arguments; returns a window handle or null.
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() as isize }
}

/// Bring `hwnd` to the foreground, if it is still a window. Windows lets a
/// process do this only when it may (it just received the hotkey, or owns
/// the foreground); otherwise it fails and nothing changes.
pub(crate) fn set_foreground(hwnd: isize) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{IsWindow, SetForegroundWindow};
    let h = hwnd as windows_sys::Win32::Foundation::HWND;
    // SAFETY: user32 checks the handle; a stale one fails, never touches memory.
    unsafe { hwnd != 0 && IsWindow(h) != 0 && SetForegroundWindow(h) != 0 }
}
