# Binary size by crate

Question: what takes up space in the release `ed` binary?

Snapshot: 3 Dec 2026 (commit `b57819fbfc`, v2.23.0), arm64 macOS, release
profile (`lto = "thin"`, `codegen-units = 1`, `panic = "abort"`,
`strip = true`). Per-crate numbers from `cargo bloat --release -p ed --crates`,
section sizes from `size -m target/release/ed`.

`cargo bloat` builds the binary unstripped (59.2 MiB) and can leave that in
`target/release/ed`. Check the size afterwards and rebuild with
`cargo build --release -p ed` if needed.

## Whole binary

The shipped binary is 41.3 MiB.

| Part | Size | What it is |
|---|---|---|
| `__TEXT,__text` | 35.0 MiB | machine code (broken down by crate below) |
| `__TEXT,__const` | 2.9 MiB | read-only data: embedded assets (icons, themes, spell dictionary), lexer tables, string literals |
| `__DATA_CONST` | 1.8 MiB | vtables, relocated constants |
| `__LINKEDIT` | 1.2 MiB | dyld binding info, code signature (symbol table is stripped; unstripped it is 19.1 MiB) |
| unwind / exception tables | 0.2 MiB | nearly gone with `panic = "abort"` |
| `__cstring` | 0.2 MiB | C string literals |

The binary is memory-mapped, so pages that are never touched cost no RAM. The
size mostly matters for disk usage and cold-start page-ins, not for memory
usage while running.

History:

| Snapshot | Shipped binary | `.text` | `__const` |
|---|---|---|---|
| early Nov 2026, unstripped, unwinding | 117.6 MiB | 59.3 MiB | |
| + `panic = "abort"`, strip fixed | 64.9 MiB | 49.4 MiB | |
| 17 Nov 2026, after trimming | 52.4 MiB | 38.3 MiB | 10.2 MiB |
| 3 Dec 2026, tree-sitter replaced by the in-tree lexer | 41.3 MiB | 35.0 MiB | 2.9 MiB |

## `.text` by crate

| Crate | Size | % of `.text` | Notes |
|---|---|---|---|
| gpui | 7.8 MiB | 22.3% | UI framework, generic over every view/element type |
| std | 5.1 MiB | 14.6% | includes monomorphized std generics (`Vec`, iterators, `HashMap`) instantiated by every crate |
| async_task | 2.2 MiB | 6.2% | one `RawTask::run` per spawned future type, with the future's body inlined into it (see below) |
| editor | 2.0 MiB | 5.7% | |
| mermaid | 1.5 MiB | 4.3% | largest optional feature: mermaid diagrams in markdown preview |
| project | 1.4 MiB | 3.9% | |
| sum_tree | 1.3 MiB | 3.6% | generic B-tree, instantiated per item type |
| workspace | 1.1 MiB | 3.2% | |
| git_ui | 794 KiB | 2.2% | plus `git_ui_core` 133 KiB |
| serde_core | 496 KiB | 1.4% | |
| harfrust | 389 KiB | 1.1% | text shaping for SVG text, pulled in by gpui through usvg |
| multi_buffer | 382 KiB | 1.1% | |
| regex_automata | 381 KiB | 1.1% | |
| ui | 375 KiB | 1.0% | |
| image_webp | 333 KiB | 0.9% | image viewer, WebP decoding |
| usvg | 321 KiB | 0.9% | SVG parsing |
| serde_json | 315 KiB | 0.9% | |
| read_fonts | 305 KiB | 0.8% | font tables, used by harfrust |
| language | 270 KiB | 0.8% | now includes the in-tree lexer |
| taffy | 251 KiB | 0.7% | layout |
| everything else | ~9.9 MiB | ~28% | ~190 crates, each under 0.7% |

Other crates that only exist for one feature: `spellbook` 213 KiB (spell
check), `zune_jpeg` 209 KiB + `image` 175 KiB (image viewer), `fancy_regex`
184 KiB (used only by `project`), `clap_builder` 162 KiB (CLI args in `ed` and
`control`), `markdown_preview` 107 KiB, `terminal` 100 KiB + `terminal_view`
132 KiB.

Gone since the 17 Nov snapshot: tree-sitter and its grammars (most of the old
1.0 MiB [Unknown] and of the 7 MiB of parse tables in `__const`; [Unknown] is
now 97 KiB), `syntect` (83 KiB), the `scheduler` crate (443 KiB, gpui now
dispatches tasks straight to GCD).

`async_task` grew from 579 KiB to 2.2 MiB. That is attribution, not new code:
without the `scheduler` indirection, LTO inlines each spawned future's `poll`
into its `RawTask::run`, so code that used to count under `editor`, `lsp`,
`picker`, `git_ui` etc. now counts under `async_task`. Those crates all
shrank (`picker` 358 → 102 KiB, `lsp` 359 → 204 KiB), and `.text` overall
went down 3.3 MiB.

## Takeaways

- Read-only data is no longer a big part: replacing tree-sitter took
  `__const` from 10.2 MiB to 2.9 MiB, the largest single drop (~7 MiB of the
  11 MiB saved since 17 Nov).
- There is no single big dependency left to cut. About 37% of the code is gpui
  plus std generics, which is the cost of using gpui at all.
- `mermaid` (a local crate used only by `markdown_preview`) is still the
  biggest feature you could drop (1.5 MiB) if you don't use mermaid diagrams.
- SVG support costs about 1.3 MiB across `usvg`, `harfrust`, `read_fonts`,
  `resvg`, `tiny_skia`; it is needed for icons, so not optional.
- Generic-heavy crates (`gpui`, `sum_tree`, `async_task`) grow with every new
  view or task type. That's expected and doesn't hurt runtime.
- cargo-bloat attributes symbols by name, so numbers are approximate. With LTO,
  inlined code is counted under the caller's crate, or, as with `async_task`,
  under whichever generic function it got inlined into.
