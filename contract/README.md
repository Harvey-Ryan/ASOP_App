# Pinned ASOP desktop API contract

These files are verbatim copies from ASOP Terminal, the server this app talks to:

- Source repo: `Harvey-Ryan/asop_terminal`, directory `packages/shared/openapi/`
- Source commit: `7ef0ff0` (`master`, 2026-12-16, "server nickname in the desktop server list (#161)") plus ASOP Terminal branch `claude/project-thread-12ihkj` (adds `EventRow.guildIds`); re-pin from `master` once that merges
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
| `desktop.json` | `b75db4f14f1816b20a79f12bf2a737afe08b46ba35ef4738499250e2f7f8af47` |
| `desktop-tabs.json` | `487e099928d4b83c535db4670ab34db00a5c4a0927c29d9c6c6ddc11435b24d1` |
| `examples/events.json` | `1706628ce97069c02c3bda55f6cee6bf8ba33424746a4fc1a0d8dede6bf9c1f3` |
| `examples/jobs.json` | `0e3e50940ef31aa76f4cebfe7dd3e578ca7b1c980408a38b4375634c5f899f13` |
| `examples/loot.json` | `a746d1458d662d4a2ad7cceaae91847812c0d9c632d645dc87d6e4f7aa19a3ba` |
| `examples/trades.json` | `a395ed5f7caf37cc12837f37cd8968f067a8c773d048f504c0805f7015ee4f3d` |

The example answers use reserved example hosts (`asop.example`) and made-up ids.
