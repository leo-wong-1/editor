# Extensions and WebAssembly

## Decision

No extension system or WebAssembly build target. The editor runs natively on
macOS.

## Behaviour

- Languages, grammars, and language servers come only from built-in code and
  user settings/files. Snippets come only from built-in code; the theme is the
  built-in Nord theme, dark or light (see `theme.md`). The user config
  `themes/` folder is never read or watched.
- There are no icon themes: no `icon_theme` setting, selector, or menu item.
  File/folder/chevron icons are one hardcoded set (`file_icons` crate,
  `icons::file` consts over `assets/icons/file_icons/`); to change icons, replace the asset files.
- There are no loadable grammars: syntax comes from the bundled lexer
  grammars (`lexer.md`).
- The standalone VS Code theme importer is removed; this fork does not provide
  a theme conversion tool.
- Extension crates, host proxies, builders, adapters, settings, and remote
  install/sync messages are removed.
- No Extensions page, menu item, keybinding, or install/update status.
- No browser backend, Wasm worker scheduler, or direct Wasm runtime/tooling
  dependencies. Native scheduling and timing use operating-system threads and clocks.
- Third-party dependencies may retain unused Wasm/WASI target entries in
  `Cargo.lock`; these are not built for supported targets.

## Build requirements

- Native builds need a Rust toolchain and the target platform's SDK/C toolchain.
- macOS Metal shaders compile at app startup; the Xcode Metal toolchain is not required.
