//! ASOP player core services.
//!
//! Pure Rust with no Tauri and no async runtime, so every test here runs on
//! Linux and Windows alike. Nothing in this crate starts a thread, timer,
//! poll loop or runtime on its own: work only happens when a caller asks for
//! it (see `docs/ARCHITECTURE.md`, "Footprint rules"). The only threads are
//! the session's: one sign-in poll thread while a sign-in runs, one alert
//! stream thread while signed in ([`session`]); and the game's
//! ([`presence::GameServices`]): one watcher thread while an install folder
//! is known, plus one Game.log reader and one presence thread only while the
//! game runs; and the party's ([`party`]): one heartbeat thread only while
//! the player is in a party; and the hotkeys' ([`hotkeys`]): one thread
//! only while the game runs with the overlay on; and the mining reader's
//! ([`mining`]): one thread only while the game runs with its switch on and
//! an area picked.
//!
//! `unsafe` is denied everywhere except `auth::credman` (Credential Manager),
//! `winsys` (the watcher's and reader's kernel32 calls, and showing the
//! overlay window without activating it, the drawer's foreground hand-back),
//! `hotkey_win` (`RegisterHotKey` and the hotkey thread's message queue),
//! `mining_win` (the mining reader's screen copy and OCR) and
//! `toast` (one
//! registry write naming the app for Windows notifications, and the deletes
//! that remove it again), Windows only.

#![deny(unsafe_code)]
#![warn(missing_docs)]

pub mod actionmaps;
pub mod asop;
pub mod auth;
pub mod cleanup;
pub mod contract;
pub mod eventclock;
pub mod game;
pub mod gamelog;
pub mod hotkeys;
pub mod mining;
pub mod jobs;
pub mod launcher;
pub mod modules;
pub mod net;
pub mod notify;
pub mod overlay;
pub mod party;
pub mod presence;
pub mod session;
pub mod settings;
pub mod sos;
pub mod stream;
pub mod update;
pub mod views;
#[cfg(feature = "demo")]
pub mod demo;
#[cfg(windows)]
#[allow(unsafe_code)]
mod winsys;
#[cfg(windows)]
#[allow(unsafe_code)]
pub mod toast;
#[cfg(windows)]
#[allow(unsafe_code)]
mod hotkey_win;
#[cfg(windows)]
#[allow(unsafe_code)]
mod mining_win;

#[cfg(test)]
mod contract_check;
#[cfg(test)]
mod testutil;

/// A random 64-bit number from std's per-process random hash keys. Used for
/// reconnect jitter and idempotency keys (uniqueness, not secrecy).
pub(crate) fn random_u64() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
    h.finish()
}

/// Uniform in `[0, 1)`.
pub(crate) fn random_unit() -> f64 {
    (random_u64() >> 11) as f64 / (1u64 << 53) as f64
}
