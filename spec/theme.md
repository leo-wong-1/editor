# Theme

## Verifying

- `test/theme_test` paints both appearances side by side from hardcoded state
  (hand-tagged code, fills, list and popup states, the ANSI grid, the contrast
  ladder) with theme colours only: no project, parsing or language server.
  `cargo run -p theme_test` opens it; `cargo run -p theme_test -- <file.png>`
  saves a screenshot and exits. Check palette changes there, and add a sample
  to it when a new colour role needs one.
- Tune a colour by editing the palette in `theme::built_in` and running
  `theme_test`; the ladder shows each text role's APCA contrast.

## Contrast and roles

- Contrast is measured in APCA (`theme::contrast`): the runtime fix recolours
  text below `MINIMUM_CONTRAST` (45) in the editor, the Markdown preview and
  the terminal. One's colours are kept as they are
  rather than tuned to a ladder, so low-contrast roles (dark comments, light
  bright white in the terminal) rely on that fix.
- Where search dims the text around the matches (editor.md) they get a
  `search_match_border` outline and no fill; the active match keeps One's
  active-match fill and is the one fill whose text is recoloured at runtime.

## Themes and palette

- There are two themes, One Dark and One Light, Zed's default theme, both
  built in Rust in `theme::built_in`, so there is no theme JSON, no refinement
  or fallback derivation, and no `theme_settings` crate. To change colours,
  edit `theme::built_in` and rebuild.
- The theme follows the OS light/dark appearance and nothing else: there is no
  setting or toggle. `ed` syncs it at startup, when a workspace window opens,
  and when a window reports an appearance change
  (`Window::observe_appearance`), then refreshes every window. Native window
  chrome is not overridden, so it follows the OS too.
- `theme::built_in` is the single origin of every colour: a `Palette` per
  appearance holding One's values from Zed's `assets/themes/one/one.json` as
  RGBA hex, and theme fields that read the palette through constructors
  shared by both appearances. Fields One leaves unset take the nearest One
  colour (focused borders, renamed, conflict markers, diff hunks from the
  version-control colours). No theme field holds a colour from outside the
  palette (except the macOS traffic lights).
- Kept from ed's earlier Nord theme, so indent guides look as before: the
  accent list (Nord frost and aurora when dark, the same hues deepened when
  light), which colours editor indent guides by depth and also the git graph,
  blame and window accents; and the panel / plain indent guide colour (Nord
  snow when dark, Nord polar night when light) at 10% opacity, 18% when
  active.
- The syntax theme is One's, plus `comment.todo` (comment keywords,
  editor.md) in bold warning yellow, and `lifetime` (Rust) in One's keyword
  purple. Captures One leaves out fall back to
  their prefix (`type.builtin` → `type`) or stay unstyled.
- Each theme is one lazily built `static`: `built_in::theme_for(appearance)`
  returns it, and `theme::theme()` (re-exported `built_in::theme()`) returns the
  active one as `&'static Theme` with no context argument, picked by one
  process-wide atomic flag
  (`built_in::set_appearance`). There is no theme global, no `theme::init`,
  and no `Arc` around the theme, the syntax theme or the accents (a fixed
  array). Tests cannot install another theme.
- Both syntax themes list the same captures in the same order, so a
  `HighlightId` means the same capture in either and highlight maps are
  resolved once from `theme::theme()`, when a grammar loads its highlights
  query (and lazily for the fallback highlighter), never on a switch. Nothing
  hands the theme to the language registry, and cached highlight runs are
  never checked against the map. A `&'static SyntaxTheme` held across
  frames is the theme of one appearance, so holders re-read it when rendering.
- Colours resolved outside rendering are refreshed lazily, by whoever holds
  them noticing the switch when it next renders, not by a theme-changed event:
  an editor styled with another theme drops its minimap rows and scrollbar
  markers and re-resolves semantic tokens, LSP document symbols, the matching
  bracket and spell-check highlights; mermaid diagrams re-render. Accepted
  gaps, which keep the old colours until their next update: tree-sitter
  outlines and search excerpts in the outline panel, the commit details ref
  colour, and an open diagnostic hover.
- `WindowAppearance` is `Light` or `Dark` only. macOS vibrant and
  high-contrast appearances map onto them by name.
- Terminal colours, bright and dim variants included, are One's as listed.
- `StatusColors` only has the fields the UI reads; unused `_background` /
  `_border` variants and `predictive` are gone.
- There are no Vim/Helix theme colours (`vim_*`).
- There is no theme registry, theme picker, light/dark mode toggle, `Settings`
  app-menu submenu, or theme settings (`theme`, `markdown_preview.theme`,
  `theme_overrides`, `experimental.theme_overrides`).
