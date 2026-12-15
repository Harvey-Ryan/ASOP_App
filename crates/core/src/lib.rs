//! ASOP player core services.
//!
//! Pure Rust with no Tauri and no async runtime, so every test here runs on
//! Linux and Windows alike. Nothing in this crate starts a thread, timer,
//! poll loop or runtime on its own: work only happens when a caller asks for
//! it (see `docs/ARCHITECTURE.md`, "Footprint rules").
//!
//! Phase 0 implements [`modules`], [`net`] and [`settings`]. The remaining
//! modules are documented stubs that fix the shape of the crate.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod asop;
pub mod auth;
pub mod game;
pub mod gamelog;
pub mod jobs;
pub mod modules;
pub mod net;
pub mod notify;
pub mod settings;
pub mod update;
