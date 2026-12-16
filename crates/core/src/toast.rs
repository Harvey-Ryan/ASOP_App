//! Windows toast notifications, the hub's [`Sink`] in the app (Windows only).
//!
//! - Uses the WinRT notification API through the `windows` crate (already in
//!   the tree through Tauri/WebView2; this adds only its `UI_Notifications`
//!   and `Data_Xml_Dom` bindings). No new process, no polling, no thread of
//!   our own: showing a toast is one call on the caller's thread.
//! - An unpackaged app needs an AppUserModelID for its toasts. Once per run,
//!   before the first toast, the app writes ONE registry value:
//!   `HKCU\Software\Classes\AppUserModelId\ASOP.Player`, `DisplayName` =
//!   `ASOP Player` (per user, no elevation; the documented way for unpackaged
//!   apps). Nothing else is registered: no COM activator, so a click works
//!   while the app runs (it always does, in the tray).
//! - A click (or the "On my way" button) is handed to `on_activate` as the
//!   toast's argument (`open:<view>`, `onit:<id>`); the app checks it with
//!   [`crate::notify::parse_activation`].
//! - The last few toasts are kept so their click handlers stay alive.
//!
//! - [`forget`] removes that value and Windows' own per-app notification
//!   settings, for a clean removal ([`crate::cleanup`]).
//!
//! `unsafe` here: the `RegSetKeyValueW` and `RegDeleteTreeW` calls, each with
//! a `SAFETY:` note.

use crate::notify::{toast_xml, Sink, Toast};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock};
use windows::core::{IInspectable, Interface, HSTRING};
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{NotificationSetting, ToastActivatedEventArgs, ToastNotification, ToastNotificationManager};

/// The app's AppUserModelID for notifications.
pub const AUMID: &str = "ASOP.Player";
/// Toasts kept alive for their click handlers.
const KEEP: usize = 8;

type ActivateFn = Arc<dyn Fn(&str) + Send + Sync>;

/// Shows toasts. Holds nothing until the first one.
pub struct WinToasts {
    on_activate: ActivateFn,
    keep: Mutex<VecDeque<ToastNotification>>,
    registered: OnceLock<bool>,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Name the app for Windows notifications (one HKCU value).
fn register() -> bool {
    use windows_sys::Win32::System::Registry::{RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ};
    let key = wide(&format!("Software\\Classes\\AppUserModelId\\{AUMID}"));
    let name = wide("DisplayName");
    let value = wide("ASOP Player");
    let bytes = u32::try_from(value.len() * 2).unwrap_or(0);
    // SAFETY: `key`, `name` and `value` are NUL-terminated UTF-16 buffers
    // that live until the call returns; `bytes` is `value`'s length in bytes,
    // NUL included, as REG_SZ requires. The call only reads them.
    let r = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), REG_SZ, value.as_ptr().cast(), bytes) };
    r == 0
}

/// Registry keys (under HKCU) that name the app for notifications: ours, and
/// the per-app settings Windows makes once the app has shown a toast.
pub const REGISTRY_KEYS: [&str; 2] =
    ["Software\\Classes\\AppUserModelId\\ASOP.Player", "Software\\Microsoft\\Windows\\CurrentVersion\\Notifications\\Settings\\ASOP.Player"];

/// Remove every trace of the app's notifications (Settings -> Remove from
/// this PC): its toasts in the Action Center, then [`REGISTRY_KEYS`]. Returns
/// how many keys could not be removed (0 = clean; a key that is not there
/// counts as removed).
pub fn forget() -> usize {
    use windows_sys::Win32::System::Registry::{RegDeleteTreeW, HKEY_CURRENT_USER};
    let _ = ToastNotificationManager::History().and_then(|h| h.ClearWithId(&HSTRING::from(AUMID)));
    let mut failed = 0;
    for k in REGISTRY_KEYS {
        let key = wide(k);
        // SAFETY: `key` is a NUL-terminated UTF-16 buffer that lives until the
        // call returns; the call only reads it. HKEY_CURRENT_USER is a
        // predefined handle.
        let r = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, key.as_ptr()) };
        // 0 = removed, 2 = ERROR_FILE_NOT_FOUND (nothing there).
        if r != 0 && r != 2 {
            failed += 1;
        }
    }
    failed
}

/// What Windows says about the app's toasts (CI proof and diagnostics).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToastCheck {
    /// `enabled`, `disabledForApplication`, `disabledForUser`,
    /// `disabledByGroupPolicy`, `disabledByManifest`, or `error`.
    pub setting: &'static str,
    /// Toasts of this app in the Action Center now (`None` if unreadable).
    pub in_action_center: Option<u32>,
}

impl WinToasts {
    /// A sink; registers nothing until the first toast.
    pub fn new(on_activate: impl Fn(&str) + Send + Sync + 'static) -> Self {
        Self { on_activate: Arc::new(on_activate), keep: Mutex::new(VecDeque::new()), registered: OnceLock::new() }
    }

    fn show_inner(&self, t: &Toast) -> windows::core::Result<()> {
        if !*self.registered.get_or_init(register) {
            eprintln!("toast: could not register the app name");
        }
        let doc = XmlDocument::new()?;
        doc.LoadXml(&HSTRING::from(toast_xml(t)))?;
        let n = ToastNotification::CreateToastNotification(&doc)?;
        // Same tag replaces an older toast of the same thing (e.g. a call).
        let tag: String = t.tag.chars().filter(|c| c.is_ascii_alphanumeric() || *c == ':' || *c == '_' || *c == '-').take(64).collect();
        let _ = n.SetTag(&HSTRING::from(tag));
        let cb = self.on_activate.clone();
        n.Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(move |_, args| {
            if let Some(a) = args.as_ref() {
                if let Ok(a) = a.cast::<ToastActivatedEventArgs>() {
                    if let Ok(s) = a.Arguments() {
                        cb(&s.to_string_lossy());
                    }
                }
            }
            Ok(())
        }))?;
        ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(AUMID))?.Show(&n)?;
        let mut keep = self.keep.lock().unwrap_or_else(|e| e.into_inner());
        keep.push_back(n);
        while keep.len() > KEEP {
            keep.pop_front();
        }
        Ok(())
    }

    /// What Windows reports for the app's toasts.
    pub fn check(&self) -> ToastCheck {
        let setting = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(AUMID))
            .and_then(|n| n.Setting())
            .map(|s| match s {
                NotificationSetting::Enabled => "enabled",
                NotificationSetting::DisabledForApplication => "disabledForApplication",
                NotificationSetting::DisabledForUser => "disabledForUser",
                NotificationSetting::DisabledByGroupPolicy => "disabledByGroupPolicy",
                NotificationSetting::DisabledByManifest => "disabledByManifest",
                _ => "other",
            })
            .unwrap_or("error");
        let in_action_center = ToastNotificationManager::History()
            .and_then(|h| h.GetHistoryWithId(&HSTRING::from(AUMID)))
            .and_then(|v| v.Size())
            .ok();
        ToastCheck { setting, in_action_center }
    }
}

impl Sink for WinToasts {
    fn show(&self, t: &Toast) {
        if let Err(e) = self.show_inner(t) {
            // The HRESULT only: never the toast text.
            eprintln!("toast failed: {:#010x}", e.code().0);
        }
    }
}
