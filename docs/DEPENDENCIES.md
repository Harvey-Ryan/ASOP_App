# Direct dependencies and why

Every direct dependency, pinned with `=` in its `Cargo.toml`. A new one needs the
maintainer's OK (docs/RULES.md). Sizes are for the Windows release exe
(`opt-level = "s"`, LTO, stripped), measured by the Windows workflow.

## Phase 0 (approved 2026-12-15)

tauri, tauri-build, tauri-plugin-single-instance, serde, serde_json, url
(+ `@tauri-apps/api`, vite, typescript on the UI side).

## Phase 1a: ASOP sign-in, API client, alert stream (`crates/core`)

| Crate | Version | Why | Alternatives considered |
|---|---|---|---|
| `ureq` | =3.6.0, `default-features = false`, features `rustls-no-provider`, `platform-verifier` | The ONE HTTPS client. Blocking, so no async runtime in core; small; HTTP/1.1 parsing from its own `ureq-proto`. `Agent::shutdown()` interrupts a blocked read, which is how sign-out stops the alert stream at once. Default features (aws-lc-rs, webpki-roots, gzip) are off. | `reqwest` (pulls hyper, tokio, h2: far bigger; async). `hyper` directly (async, much more code). Tauri's `tauri-plugin-http` (reqwest underneath, and exposes HTTP to the web view). Hand-written HTTP/1.1 over rustls (more security-sensitive code to own). |
| `rustls` | =0.23.49, `default-features = false`, features `ring`, `std`, `tls12` | TLS (required by ureq's rustls mode). No native-tls/OpenSSL/SChannel wrapper. | native-tls (SChannel; brings `schannel`, different behaviour per Windows version; task says no native-tls). |
| `windows-sys` | =0.61.2 (Windows only), features `Win32_Foundation`, `Win32_Security_Credentials` | `CredWriteW` / `CredReadW` / `CredDeleteW` / `CredFree` for the token. Already in the tree through Tauri (same version); this adds only two binding modules. | `keyring` crate (more deps, more backends than needed); `windows` crate (heavier). |

Transitive crates new to the Windows graph: `ring` 0.17.14 (crypto; Apache-2.0
AND ISC), `rustls-webpki` 0.103.17 (ISC), `untrusted` 0.9.0 (ISC),
`rustls-pki-types`, `rustls-platform-verifier` 0.7.1 (checks server
certificates with Windows' own `CertGetCertificateChain`, so the Windows root
store and revocation apply), `ureq-proto`, `httparse`, `utf8-zero`, `subtle`,
`zeroize`, `getrandom` 0.2 (ring). `http`, `base64`, `log`, `percent-encoding`
were already in the tree.

### Size impact (Windows release exe, measured in CI)

| Build | `asop-player.exe` |
|---|---|
| Phase 0 (`be21a55`, Windows run 49657493467) | 2.96 MB |
| Phase 1a (`phase1/asop-core`, Windows run 49666032935) | 4.04 MB (4,231,168 bytes) |
| Difference | +1.08 MB for ureq + rustls + ring + platform verifier + the new core code |

Signed-out idle footprint did not move measurably (private WS 1.27 -> 1.39 MB,
private bytes 1.77 -> 1.90 MB, CPU 0 %): nothing of the client is built until the
first request (ureq builds its TLS config lazily).

### Choices and trade-offs

- **Crypto provider `ring`, not `aws-lc-rs`.** aws-lc-rs builds a large C library
  (cmake/NASM on Windows) and adds the OpenSSL licence; ring is smaller and builds
  with the MSVC compiler alone. rustls 0.23.48 marks `ring::default_provider()`
  `#[deprecated]` with the note "no support for post-quantum algorithms": ring has
  no X25519MLKEM768 hybrid key exchange. Classical X25519 / ECDHE with TLS 1.3 and
  1.2 stays fully supported. The call site carries `#[allow(deprecated)]` and a
  comment. Switching to aws-lc-rs later is a one-line provider change.
- **Root certificates from Windows (`platform-verifier`), not `webpki-roots`.**
  Uses the machine's trust store and revocation checks; no bundled CA list to go
  stale; webpki-roots would also need the CDLA-Permissive-2.0 licence.
- **No gzip, no cookies, no proxy from the environment** (`ureq` config
  `proxy(None)`), no redirects followed, no idle pooled connections.

### `deny.toml` change

ISC is not on the general allow-list. It is added only as per-crate exceptions
for `ring`, `rustls-webpki` and `untrusted` (any rustls build needs them). ISC is
OSI-approved and permissive (MIT-equivalent wording). Nothing else was loosened.

### `unsafe`

`crates/core/src/lib.rs` changed `#![forbid(unsafe_code)]` to
`#![deny(unsafe_code)]`: `forbid` cannot be lifted for one module. The only
`#[allow(unsafe_code)]` is `auth::credman` (Windows only): the four
Credential Manager calls, each with a `SAFETY:` comment.

## Phase 1b: game watcher, Game.log reader, presence (`crates/core`)

No new crate. `windows-sys` (=0.61.2, already a direct dependency and in the
tree through Tauri) gets more binding modules only: `Win32_Security` (type
needed by `CreateEventW` / `CreateFileW`), `Win32_Storage_FileSystem`
(`CreateFileW`, `ReadDirectoryChangesW`, `FindFirstChangeNotificationW`,
`GetFileInformationByHandle`), `Win32_System_IO` (overlapped results,
`CancelIoEx`), `Win32_System_Threading` (events, `OpenProcess`,
`QueryFullProcessImageNameW`, `WaitForMultipleObjects`) and
`Win32_System_Diagnostics_ToolHelp` (one process-list snapshot).
`Cargo.lock` does not change.

`unsafe` is now allowed in one more module, `crates/core/src/winsys.rs`
(Windows only): the kernel32 calls above, each with a `SAFETY:` comment.

## Phase 1d: SOS, party, Windows notifications (`crates/core`)

No new crate. Two crates already in the Windows graph get more features:

| Crate | Version | Change | Why | Alternatives considered |
|---|---|---|---|---|
| `windows` | =0.62.2 (Windows only) | Now a direct dependency of `asop-core` (it was already in the tree at this exact version through `tao`, `wry` and `webview2-com`), `default-features = false`, features `std`, `Data_Xml_Dom`, `Foundation_Collections`, `UI_Notifications` | Windows toast notifications (`ToastNotificationManager`, `ToastNotification`, `XmlDocument`, the click handler, the Action Center history for the CI proof). | `tauri-plugin-notification` (pulls `notify-rust` + `tauri-winrt-notification` + `quick-xml`, and exposes notifications to the web view); `winrt-notification` / `notify-rust` (new crates doing the same calls); tray balloon via `Shell_NotifyIconW` (needs the tray icon's window, which `tray-icon` does not expose, and no button for "On my way"). |
| `windows-sys` | =0.61.2 (already direct) | + `Win32_System_Registry` | One `RegSetKeyValueW`: `HKCU\Software\Classes\AppUserModelId\ASOP.Player` `DisplayName`, the name Windows shows on the app's toasts (unpackaged apps need it). | A Start-menu shortcut with an AppUserModelID (needs an installer; installers come later). |

`Cargo.lock` gains one line: `asop-core` now lists `windows` among its
dependencies. No package is added or changes version. `unsafe` is allowed in
one more module, `crates/core/src/toast.rs` (Windows only): the one registry
call, with a `SAFETY:` comment. Exe size: see the Phase 1d PR (measured by the
Windows workflow).

## Phase 2a: in-game overlay shell

No new crate, no new crate feature, no npm package. `windows-sys`
(`Win32_UI_WindowsAndMessaging`, already enabled for `ShellExecuteW`'s show
flag) now also supplies `SetLayeredWindowAttributes`, `ShowWindow`,
`SetWindowPos` and `IsWindow` for showing the overlay without activating it
(`crates/core/src/winsys.rs`, `show_overlay`, with a `SAFETY:` comment).
`ui/vite.config.ts` (new) only lists every top-level page as an entry;
`Cargo.lock` and `package-lock.json` do not change.

## Phase 2b: in-game hotkeys and the drawer (`crates/core`)

No new crate, npm package, host or process. `windows-sys` (=0.61.2, already a
direct dependency) gets one more binding module: `Win32_UI_Input_KeyboardAndMouse`
(`RegisterHotKey`, `UnregisterHotKey`, `MOD_NOREPEAT`). The hotkey thread's
message calls (`PeekMessageW`, `GetMessageW`, `PostThreadMessageW`) and the
drawer's foreground calls (`GetForegroundWindow`, `SetForegroundWindow`) come
from `Win32_UI_WindowsAndMessaging`, already enabled; `GetCurrentThreadId`
from `Win32_System_Threading`, already enabled. `Cargo.lock` does not change.
The actionmaps.xml clash check is a small bounded scanner in
`crates/core/src/actionmaps.rs`, not an XML crate.

`unsafe` is allowed in one more Windows-only module,
`crates/core/src/hotkey_win.rs` (each call with a `SAFETY:` note).

## Phase 2c: mining signature reader (`crates/core`)

No new crate, npm package, host or process (maintainer-approved: extra
features of the existing `windows` / `windows-sys` crates only).
`Cargo.lock` does not change.

| Crate | Version | New features | Used for |
|---|---|---|---|
| `windows-sys` | =0.61.2 (already direct) | `Win32_Graphics_Gdi`, `Win32_System_Com` | `GetDC`, `CreateCompatibleDC`, `CreateDIBSection`, `BitBlt`, `GdiFlush`, `SelectObject`, `DeleteObject`, `DeleteDC`, `ReleaseDC`: copying the picked screen area (and nothing else) into one DIB; `CoInitializeEx` / `CoUninitialize`: the reader thread joins COM's multithreaded apartment for its WinRT calls. |
| `windows` | =0.62.2 (already direct) | `Media_Ocr`, `Graphics_Imaging`, `Storage_Streams`, `Globalization` | Windows' own text reader (`OcrEngine`), the `SoftwareBitmap` it reads, the `DataWriter` buffer the pixels go into, and the en-US `Language` fallback. `IAsyncOperation::join` comes from `windows-future`, already in the tree through `windows`. |

The rock list comes from ASOP's public `GET /api/game-tools/mining` on the
one allowed host, through the existing `asop::Client` (no token sent). It is
not part of the desktop OpenAPI contract, so it is not in `asop::ROUTES`.

`unsafe` is allowed in one more Windows-only module,
`crates/core/src/mining_win.rs` (each call with a `SAFETY:` note).
