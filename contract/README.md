# Pinned ASOP desktop API contract

These files are verbatim copies from ASOP Terminal, the server this app talks to:

- Source repo: `Harvey-Ryan/asop_terminal`, directory `packages/shared/openapi/`
- Source commit: `9d9d189632e37bd1ca5e154f1f3655baaf4afe9c` (2026-12-11, "feat(desktop): upload links for Toad Uplink's 3D models (v1.79.0)")
- Contract version: `desktop.json` `info.version` = **1.79.0**; `desktop-tabs.json` `info.version` = 1.0.0

ASOP Terminal owns the contract. Do not edit these files here: a change goes into
ASOP Terminal first (its own rules), then this copy is replaced as a whole and the
hashes below are updated in the same pull request.

The Rust types the app uses are hand-written in `crates/core/src/contract.rs`.
`crates/core/src/contract_check.rs` (run by `cargo test`) fails when:

- a route the app calls (`asop::ROUTES`) is missing, changed method or changed scope;
- an answer schema dropped, retyped or made nullable a field the app reads
  (a minimal and a full answer are built from every schema and read with the app's types);
- an enum gained a value the app does not know;
- a request body the app sends no longer fits;
- a pinned example no longer parses;
- a file below differs from its hash (SHA-256 of the file with LF line ends).

| File (under `contract/openapi/`) | SHA-256 |
|---|---|
| `desktop.json` | `0f8131f58bb35ec4bab8a72dfebd15dd9356801cbf8f1094c621e2d160561b84` |
| `desktop-tabs.json` | `8a971127073cfaf66413b29d2e67afa355fbb33b10c8e5312025a549ce48f981` |
| `examples/events.json` | `e1b769a6986fa0887c0f684a42a96dd9bc04afb5adb9909107463205d31a6bf0` |
| `examples/jobs.json` | `0e3e50940ef31aa76f4cebfe7dd3e578ca7b1c980408a38b4375634c5f899f13` |
| `examples/loot.json` | `a746d1458d662d4a2ad7cceaae91847812c0d9c632d645dc87d6e4f7aa19a3ba` |
| `examples/trades.json` | `a395ed5f7caf37cc12837f37cd8968f067a8c773d048f504c0805f7015ee4f3d` |

The example answers use reserved example hosts (`asop.example`) and made-up ids.
