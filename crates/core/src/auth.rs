//! Sign-in (stub).
//!
//! Will implement the device-code sign-in flow and keep the token in the
//! Windows Credential Manager (DPAPI). The token never reaches settings, logs,
//! crash files or IPC responses to the UI. Scopes are requested per module
//! when it is switched on.
//!
//! Phase 0: no code. Adding it needs the maintainer's OK.
