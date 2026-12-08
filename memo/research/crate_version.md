# External crate versions

Question: are all external crates on their latest release, and which ones look
unmaintained (no crates.io release for more than a year)?

Snapshot: 8 Dec 2026. "Latest" is the newest stable release on crates.io and
"Released" its publish date. "Repo" dates are the last commit on the default
branch (GitHub API), used to tell "finished" from "abandoned". ⚠ = no release
since 8 Dec 2025. `Cargo.lock` has 374 packages; 79 are direct external
dependencies.

## Behind latest

| Crate | In lock | Latest | Released | Note |
|---|---|---|---|---|
| fancy-regex | 0.20.2 | 0.21.0 | 2026-12-03 | |
| resvg / usvg | 0.50.0 | 0.51.0 | 2026-12-07 | |
| skrifa | 0.49.0 | 0.50.0 | 2026-11-10 | gpui pins the version usvg uses so only one skrifa compiles; bump it together with usvg |

## Duplicates in the lock

- syn 2 + 3: `cbindgen` (build dependency) still depends on syn 2. Build
  time only.
- parking_lot 0.12 + 0.13: `alacritty_terminal` still pulls 0.12. Small,
  but it costs binary size until alacritty moves.

## All direct external crates

Everything below is at the latest release unless it appears in "Behind latest".

| Crate | Latest | Released |
|---|---|---|
| aho-corasick | 1.1.5 | 2026-08-03 |
| anyhow | 1.0.105 | 2026-11-23 |
| async-channel | 2.5.0 | 2025-07-06 ⚠ |
| async-lock | 3.5.0 | 2026-11-02 |
| async-task | 4.8.0 | 2026-12-03 |
| async-trait | 0.1.92 | 2026-08-08 |
| base64 | 0.23.1 | 2026-08-04 |
| bitflags | 2.13.2 | 2026-09-10 |
| block2 | 0.6.2 | 2025-10-04 ⚠ |
| cbindgen | 0.29.4 | 2026-06-09 |
| chardetng | 1.0.0 | 2026-03-30 |
| clap | 4.6.10 | 2026-11-24 |
| convert_case | 0.12.0 | 2026-08-27 |
| dispatch2 | 0.3.1 | 2026-02-26 |
| emojis | 0.9.1 | 2026-10-17 |
| encoding_rs | 0.8.44 | 2026-10-30 |
| etagere | 0.3.1 | 2026-11-30 |
| fancy-regex | 0.21.0 | 2026-12-03 |
| futures | 0.3.34 | 2026-08-11 |
| getrandom | 0.4.4 | 2026-12-07 |
| globset | 0.4.22 | 2026-11-22 |
| heapless | 0.9.4 | 2026-11-18 |
| ignore | 0.4.35 | 2026-11-22 |
| image | 0.25.10 | 2026-03-10 |
| imara-diff | 0.2.0 | 2025-06-14 ⚠ |
| indexmap | 2.14.2 | 2026-09-05 |
| inventory | 0.3.25 | 2026-10-07 |
| libc | 0.2.191 | 2026-10-16 |
| linkify | 0.12.0 | 2026-11-21 |
| log | 0.4.35 | 2026-10-30 |
| lru | 0.19.2 | 2026-11-23 |
| lyon | 1.0.19 | 2026-03-08 |
| nucleo-matcher | 0.3.1 | 2024-02-20 ⚠ |
| objc2 | 0.6.5 | 2026-10-05 |
| objc2-app-kit | 0.3.2 | 2025-10-04 ⚠ |
| objc2-core-foundation | 0.3.2 | 2025-10-04 ⚠ |
| objc2-core-graphics | 0.3.2 | 2025-10-04 ⚠ |
| objc2-core-text | 0.3.2 | 2025-10-04 ⚠ |
| objc2-foundation | 0.3.2 | 2025-10-04 ⚠ |
| objc2-io-surface | 0.3.2 | 2025-10-04 ⚠ |
| objc2-metal | 0.3.2 | 2025-10-04 ⚠ |
| objc2-quartz-core | 0.3.2 | 2025-10-04 ⚠ |
| ordered-float | 5.5.1 | 2026-10-25 |
| parking_lot | 0.13.0 | 2026-10-21 |
| percent-encoding | 2.3.2 | 2025-08-21 ⚠ |
| proc-macro2 | 1.0.107 | 2026-07-19 |
| pulldown-cmark | 0.13.6 | 2026-10-30 |
| quote | 1.0.47 | 2026-07-19 |
| raw-window-handle | 0.6.2 | 2024-05-17 ⚠ |
| regex | 1.13.2 | 2026-11-18 |
| resvg | 0.51.0 | 2026-12-07 |
| rustc-hash | 2.1.4 | 2026-12-04 |
| rustix | 1.1.6 | 2026-10-27 |
| serde | 1.0.229 | 2026-07-18 |
| serde_json | 1.0.157 | 2026-12-07 |
| shlex | 2.0.1 | 2026-05-17 |
| skrifa | 0.50.0 | 2026-11-10 |
| slotmap | 1.1.1 | 2025-12-06 ⚠ |
| smallvec | 1.16.6 | 2026-11-18 |
| smol_str | 0.3.7 | 2026-10-20 |
| spellbook | 0.4.2 | 2026-06-03 |
| syn | 3.0.10 | 2026-11-09 |
| sysinfo | 0.40.5 | 2026-11-30 |
| taffy | 0.16.1 | 2026-11-30 |
| tempfile | 3.27.0 | 2026-03-11 |
| thiserror | 2.0.21 | 2026-09-23 |
| time | 0.3.55 | 2026-08-01 |
| toml | 1.2.3 | 2026-11-25 |
| unicase | 2.10.0 | 2026-10-05 |
| unicode-normalization | 0.1.26 | 2026-10-16 |
| unicode-script | 0.5.9 | 2026-11-02 |
| unicode-segmentation | 1.13.3 | 2026-06-01 |
| url | 2.5.9 | 2026-11-20 |
| usvg | 0.51.0 | 2026-12-07 |
| uuid | 1.29.3 | 2026-11-17 |
| vte | 0.15.0 | 2025-02-02 ⚠ |
| which | 8.0.7 | 2026-12-04 |
| alacritty_terminal (git) | `aa5d942` (pinned rev) | upstream head `966f93a`, 2026-12-06 |
| lint (git, own, xtask only) | branch head | - |

## Stale (no release > 1 year): verdict

All of them are kept: each upstream repo is still active, or the crate is
intentionally frozen.

| Crate | Last release | Repo | Why keep |
|---|---|---|---|
| objc2-* / block2 | 2025-10-04 | 2026-11-21 | Same repo as `objc2` 0.6.5 (2026-10-05); framework crates release in batches. No alternative. |
| async-channel | 2025-07-06 | 2026-11-30 | smol-rs, feature-complete. |
| percent-encoding | 2025-08-21 | 2026-12-03 | rust-url (servo); `url` released 2026-11. |
| vte | 2025-02-02 | 2026-12-02 | alacritty; `alacritty_terminal` depends on it, so it stays regardless. |
| imara-diff | 2025-06-14 | 2026-06-21 | 0.2 is a recent rewrite, used by helix/gitoxide. |
| slotmap | 2025-12-06 | 2026-09-04 | Feature-complete; only just past the one-year mark. |
| nucleo-matcher | 2024-02-20 | 2026-06-22 | helix maintains it; matcher is done. Watch it. |
| raw-window-handle | 2024-05-17 | 2026-04-05 | Interface crate, intentionally frozen at 0.6. |

Notes:

- `parking` has no direct users but stays in the lock as a dependency of
  `event-listener`.
- `async-lock` is only used by `project`.
- The clipboard text hash uses `rustc_hash::FxHasher`, which is unseeded and
  stored in the pasteboard. A `rustc-hash` upgrade could change its output; the
  only effect is that paste metadata from an older build gets ignored once.
