# Editor

## Behaviour

- There is no bracket colorization (rainbow brackets). Bracket pairs are
  used only for matching, autoclose and navigation.
- Occurrence highlights — LSP document highlights (read/write symbol
  occurrences) and selected-text occurrence highlights — only run in
  single-file editors. Multibuffers (project search, find references, etc.)
  already highlight their matches, and stacking occurrence highlights on top
  made results unreadable. The selection itself and bracket highlights still
  show everywhere.
- Only one kind of occurrence highlight shows at a time: if a language server
  for the file supports document highlights, those are used and selected-text
  highlights are off; otherwise selected-text highlights are the fallback.
  Having both on the same page was messy.
- In a single-file editor, both kinds of occurrence highlights are also
  suppressed while buffer search is showing matches, so only the matches are
  highlighted and nothing can be confused with them. They come back once the
  matches are cleared (search dismissed, or the query finds nothing).
- Cut with an empty selection cuts the whole line. The clipboard always gets
  the line with a trailing newline (as Copy does), so it pastes as a line even
  when it was the buffer's last or only one. Whole lines cut through the end
  of the buffer take the newline before the first of them, so no empty last
  line is left.
- Hovering a gutter row (after a short delay) shows a bookmark-icon button left
  of the line number. Clicking it copies the worktree-relative `path:line` to
  the clipboard. If any selection covers the clicked row, it copies the
  location of all selections instead (same as `editor::CopyFileLocation`):
  line ranges joined by commas, e.g. `path:1,3,5-7`, with overlapping or
  adjacent lines merged into one range. In a multibuffer each file gets its
  own line. After copying, the
  button turns into a green check ("Copied!") for 2s, staying visible even
  after the mouse leaves, matching the shared copy-button feedback. The button is hidden for
  buffers without a worktree file, on rows with a run indicator, on the left
  side of a split diff, and in editors that hide runnables (previews).
  Singleton editors always reserve gutter space for it. The button (like run
  indicators, which share the slot) is centered between the git strip and the
  line numbers, so the gap stays even when numbers fill their column (1000+
  line files).
  The gutter right-click menu has a matching "Copy File Location" entry with
  the same row/selection behaviour.
- No vertical scrollbar: the minimap is the vertical scroll widget. The
  markers the scrollbar used to carry are drawn on the minimap, aligned with
  the minimap row of their line (so clicking a marker lands on it): cursor
  lines as a faint full-width band, git hunks as a thin bar on the left edge,
  search/selection/symbol occurrences and diagnostics as two lanes on the
  right edge. All marker kinds are always on (git hunks only when git diff is
  enabled); there are no editor `scrollbar` settings. Past 100 cursors no
  cursor bands are drawn, and cursor positions are then resolved only until
  one is found off-screen (to keep the horizontal scrollbar shown), not for
  every cursor on every frame. In files longer than
  the minimap, off-screen markers scroll in with the minimap. Editors without
  a minimap have no vertical scroll widget. The minimap cannot be toggled
  and is opt-in at construction: only `Editor::single_file`, the single-file
  editor, builds one. Multibuffers, diff sides (single-file ones included)
  and the LSP log use the other constructors and have none.
- An editor is built by one of four constructors, each for one kind:
  `single_line` and `auto_height` (inputs: no gutter, LSP or project;
  `auto_height` is a prose input, so also no autoclose, wrap guides or indent guides),
  `full` (the full editor, over any multibuffer) and `single_file` (full, plus minimap).
  They share one base state that branches on nothing; each constructor sets
  what its kind adds, so construction never takes a mode to decide what to
  build. `EditorMode` is fixed at construction and carries no options
  (`Full` has none); it only tells layout and key contexts which kind this is.
- The placeholder of an empty editor is a plain string, one row per `\n`. It
  is never soft wrapped: a row wider than the editor is clipped, so callers
  keep placeholders short enough for the narrowest width they are shown at.
- An auto-height editor sizes itself by its content within its line limits,
  unless its parent gives it a height (a flex row stretching it), which it
  then fills. That is how the commit box fills the git panel without
  changing mode.
- The buffer search bar writes a seeded or recalled query straight into the
  query buffer and closes that undo step, so typing right after starts its
  own step (the query editor recorded no selections for the seed, and a
  grouped step would log a transaction it did not start).
- Fixed editor behaviour, with no settings: blinking bar cursor with movement
  animation; full-width current-line highlight; rounded selections (editor
  and terminal); selected-text occurrence highlights on; 75ms LSP document
  highlight debounce; hover popover on, sticky, 300ms show and hide delays;
  snippets sorted inline with other completions; 3-line vertical scroll
  margin; full editors scroll one page past the last line. The minimap shows
  only in the active editor (toggleable per editor), up to 80 columns wide,
  with an always-visible borderless thumb.
- The editor has no settings at all (no `EditorSettingsContent` or
  `EditorSettings`). Also fixed:
  - Mouse: alt adds cursors, cmd/ctrl follows links; shift+cmd/ctrl or
    shift+alt starts a columnar selection. Alt scrolls 4x faster. Clicks never
    autoscroll. No drag-and-drop of selected text and no middle-click paste.
    Double-click in a multibuffer selects a word like in a single file.
  - Search: starts with no options set, searches as you type, wraps around,
    no smartcase, and the status bar search button is always shown. Search
    seeds its query from the word under the cursor (the text finder only from
    an explicit selection); in a split diff, project
    search seeds from the side last focused, like buffer search.
  - Navigation: when go to definition (action or cmd-click) finds nothing
    else, it tries go to declaration, so an impl item jumps to its trait
    item (rust-analyzer), and then falls back to find all references. It
    centers the target. With text selected forward, it looks up the last
    selected character rather than the position after it. There is no Go to Declaration action. Results open in a multibuffer
    unless the action asks for the picker (`open_results_in`).
  - LSP: diagnostics down to hints; inline code actions; document colors as
    inlays only; document links on.
  - Rename edits the name in place: a single-line editor replaces the name
    as the placeholder of a fold over it. It is outlined exactly like the
    current snippet tabstop (same colour, radius, no fill) and hugs the text
    as it grows (width assumes a monospace font, one cell per character).
    Enter confirms, escape or moving the cursor cancels. It stays a child
    editor rather than editing the buffer like a snippet: the server renames
    the old name, so the buffer must keep it until the rename is applied.
    A split diff takes no folds, so rename does not start there.
  - A code action's snippet edit is applied by the project as plain text, in
    one transaction with the action's other edits and anchored to the same
    document version, so it lands whatever has focus. The focused
    single-buffer editor then puts the cursor on its tabstop; undo returns to
    the selection from before that. Rename then starts there when
    the server asks for it (`rust-analyzer.rename`) or the action is a
    `refactor.extract` kind, so extract variable/function ends in renaming
    the made-up name. A failed prepare-rename in this flow is only logged.
  - rust-analyzer's "Remove all unused imports" always covers the whole
    file: confirming it asks again with the full buffer range, since the
    assist only cleans the range it was requested for.
  - A rename or code action run in a multibuffer whose edits stay inside the
    cursor's excerpt is recorded in that multibuffer's undo history, so undo
    and redo work there as in a single file. Wider edits open their own
    multibuffer, which undoes them as a whole.
  - Undoing a rename or code action applied in place puts the cursor back
    where it was when the edits landed. Undoing an edit this editor has no
    cursor for (e.g. made in another pane) leaves the selection alone.
  - LSP request failures are logged once, by the request layer; a request
    the server declined (cancelled, content modified) is not logged.
  - Completions: kind letter always shown, details left-aligned, no scrollbar.
  - Snippets: a snippet stays active while the cursor is inside its inserted
    text or on one of its tabstops, so the cursor can move and completions can
    be used freely between tabstops. The current tabstop follows the cursor
    (click or move onto another and it becomes current); Tab continues from
    it. It ends when the cursor reaches its final tabstop, however it got
    there, when the cursor leaves, or on Escape; Escape with a completion menu open only
    closes the menu. Its tabstops are outlined (the current one stronger), an
    empty one as a sliver a third of a cell wide; the final tabstop has none.
  - Multibuffers: 8 lines of excerpt context (`EXCERPT_CONTEXT_LINES`); expand
    by 20 lines (`EXPAND_EXCERPT_LINES`). Highlighted text keeps an APCA
    contrast of at least 45.
  - Diffs open split, and fall back to unified below 100 columns. The
    unified/split toggle is a session-wide choice (`GlobalDiffViewStyle`): it
    switches every open diff view and applies to new ones, and is not saved.
- The minimap runs the full card height. The minimap thumb, its markers and the
  current-line highlight are plain square quads; the pane card's corner mask
  (`ui-layout.md`) rounds them where they reach the card's corners.
- Minimap text is drawn as blocks, not glyphs: each run of non-whitespace
  characters is one faded quad in its syntax color, on a one-cell-per-character
  grid (`WindowTextSystem::layout_monospace_line`, `ShapedLine::paint_blocks`).
  Its lines are never shaped by CoreText and it paints far fewer primitives.
- Laid-out rows are kept across frames (`LineCache`, one per editor, so the
  minimap has its own) while the display snapshot would produce the same
  chunks (`same_chunks_as`: buffer edit/non-text counts, display map layer
  versions, highlights by content) in the same style (`LineStyle`: text
  style, font size, syntax theme, search spotlight and the other
  `EditorStyle` fields a row is laid out from). A frame then lays out only
  the rows that scrolled into view; a cursor move, blink or animation frame
  lays out none.
  - A row's laid-out content (`LineContent`) is immutable and shared by
    reference between the cache and the frame's lines; what a frame adds to a
    row (point diagnostics, rendered inline elements) lives beside it in
    `LineWithInvisibles`.
  - A row is laid out again when the highlight fills its text colors were
    contrast-adjusted against (selections, search matches, word diffs)
    differ from the ones it was cached with.
  - Rows with rendered inline elements (fold placeholders, chunk renderers)
    are never cached: the elements are rendered in every frame.
  - Rows are kept within twice the visible row count of the viewport.
  - The theme and the editor mode aren't part of the check: the editor drops
    the cache when it is styled with another theme or `set_mode` is called.
    Anything else a row comes to be laid out from must be added to `same_chunks_as` or `LineStyle`, or rows go stale.
  - An edit, a reparse or new semantic tokens still drop every row, the
    minimap's several hundred included; nothing says which rows changed.
- A row's painted text is kept with its cached row and moved, not painted
  again, when the row is drawn elsewhere (`paint_lines_recorded`,
  `Window::replay_paint` in `gpui/rendering.md`). A scroll frame then paints
  only the rows it exposes and a cursor frame paints none; the minimap's
  blocks go the same way.
  - Every row's text starts on a whole device pixel (`LineWithInvisibles::origin`),
    as the selection and cursor quads around it already did, so a row moves
    by whole device pixels and a moved row equals a painted one.
  - A row is painted again when its content, x origin or line height
    changed, when it paints more than its text (whitespace markers inside a
    selection, point diagnostics), or when it was recorded partly clipped at
    the top or bottom edge and has moved since.
  - Trade-offs: a glyph whose baseline lands within float error of half a
    device pixel may sit one device pixel off after a move, until the row
    is painted again; and each kept row holds a copy of its primitives (a
    few MB for an editor and its minimap).
- A minimap draws changed text at most every 250 ms
  (`MINIMAP_CONTENT_REFRESH_INTERVAL`, `MinimapRefresh`): one keystroke
  changes the display snapshot several times (edit, reparse, semantic
  tokens, diagnostics) and each would lay out every minimap row. The first
  change starts the interval, the minimap keeps its last picture until it
  ends, then renders once with whatever is current. So the minimap's text
  trails typing by up to 250 ms; its markers and thumb, which the parent
  paints, do not. Every other input (below) still renders it in the same
  frame.
- The minimap is a cached view and nothing notifies it. Its parent editor
  compares what the minimap draws from it (`MinimapInputs`) in every prepaint
  and has it rendered again in that frame (`Window::invalidate_cached_view`)
  when one changed: non-empty selections, background highlights by content,
  the parent's focus, or the minimap's scroll position; and, at the interval
  above, the display snapshot (`same_chunks_as`). Empty cursors are not an input: the minimap draws
  no active line of its own, the parent's cursor marker shows it. So a cursor
  move, blink or hover redraws the editor without rendering the minimap.
  Anything else a minimap is made to draw from its parent must be added to
  `MinimapInputs`, or it goes stale.
- A minimap lays out no gutter, crease trailers, diff hunk strips or word
  diff highlights, and has no scroll width.
- The line number column is as wide as the widest line number in digit
  advances (`ch_advance`), not shaped text.
- The horizontal scrollbar matches the `ui` scrollbars (project panel): no
  track, a thin rounded thumb inset in a 14px hitbox.
  It auto-shows while scrolling or when the buffer has markers (git hunks,
  highlights, diagnostics, off-screen cursors). Panels and the terminal
  default their scrollbars to `auto` instead of inheriting from the editor;
  panels and the terminal have no `scrollbar` setting (always `auto`), and
  the project panel always scrolls horizontally for long file names.
- No sticky scroll: enclosing outline items are never pinned to the top of
  the editor (removed with its `sticky_scroll` setting). Multibuffer sticky
  buffer headers are a separate feature and remain.
- A multibuffer header is a filled row: one editor line on
  `editor_header_background`, with a 1px `editor_header_border` rule under
  it across the gutter and text. The fill is the active line's tint at full
  strength and the rule one step stronger, so a highlighted first line under
  the header reads as weaker than it; on the chrome colour the two merged
  into one band.
  The fold chevron sits in the gutter column and the file icon starts at the
  code's text column. The row has no hover tint, like a tab; a folded,
  selected header in a focused editor draws its rule in `border_focused`. Trade-off: the row
  follows the buffer line height, not the UI font, so a buffer font much
  smaller than the UI font crowds its 20px buttons.
- A header block is 2 rows, a blank row then the header line, so files are
  set apart by one blank line and the rule ties the header to its own code.
  The first file's block is the header line alone (`block_map`): nothing is
  above it, and the blank row read as a gap under the toolbar.
- The header block is opaque, so the sticky header masks the code scrolling
  under it (no gradient or shadow) and the split divider stops at each
  header. The sticky header is the header line only: it stays on its own
  line until that reaches the top, pins flush there, and the next header
  block pushes it out (`sticky_header_top`).
- Go to next/previous hunk unfolds the file the hunk is in; other folded
  files stay folded. A folded file hides its hunks but they still count, so
  without this the cursor moved into text that is not shown.
- Gutter expand-excerpt buttons are line-number dim at rest and take the
  default text colour on hover.
- A multibuffer header shows one hover control, the "⋮" menu button (it also
  stays while its menu is open). There is no "Open File" button: clicking
  the filename opens the file, and the menu's open group ends with an entry
  that does the same under the addon's label ("Open File", or e.g. "Open
  Revision"), after the addon's own open entries. A labelled button duplicated the filename
  click and a second one (commit view) made the row wordy. The diff stat
  follows the path on the left, where it gets read (at the right edge it
  went unnoticed). Opening from a multibuffer is mouse-only (header
  filename/menu, gutter line number, double-click): there is no
  `OpenExcerpts` action, and it always opens one buffer with one cursor at
  the clicked spot, never the multibuffer's selections.
- A multibuffer header's menu (right click anywhere on the header, or its
  "⋮" button): open | Copy Path, Copy Relative Path | Reveal In Project
  Panel, Reveal in Finder, Open in Terminal | Fold All, Unfold All, and for
  find-references results Hide/Show Test References (the last group acts on
  the whole multibuffer). Copy Path and the reveal group also cover a file
  loaded without a worktree entry (excluded) while it is on disk. Addons can replace the reveal group via
  `buffer_header_reveal_entries`, e.g. the commit diff's "Reveal File in
  Project".
- Find-references results can hide references in test code:
  `editor::ToggleTestReferences`, also "Hide/Show Test References" in the
  header context menu's last group (there is no toolbar row or button for it). While
  hidden the tab title reads "Non-test refs to X". A reference is test code
  when its file's path looks like a test (`language::is_test_path`), else
  when it sits inside a Rust item under a test attribute
  (`BufferSnapshot::test_item_ranges`: `#[test]`, `#[cfg(test)]`,
  `test-support` gates, ...). The check is lexical (`languages.md`);
  macro-generated tests are missed. Classification runs only when hiding, so
  opening results never lexes files. Toggling
  rebuilds the excerpts of files with test references, so manual excerpt
  expansion there is lost. If every reference is a test, nothing is hidden.
- Smooth scrolling is always on, with no setting. Jumps (page/half-page
  scrolls and autoscroll to the cursor: search, go-to-definition, `G`) move
  the scroll anchor at once; only drawing trails it, easing out (cubic) to ~95% in `motion::NAVIGATION`.
  Everything except painting (selections, events, saved position, LSP
  ranges) sees the destination immediately. Jumps of one row snap, so typing
  or stepping past the viewport edge never lags; jumps longer than a screen
  skip ahead and animate only the last screen. A new jump mid-animation starts
  from the drawn position. Both sides of a split diff animate together. Mouse
  and trackpad scrolling are not animated.
- Cursor animation (neovide-style trail) keeps the vscode-neovide-cursor
  timing proportions, scaled so a long move is ~95% there in
  `motion::NAVIGATION` (90ms). Each corner axis is a critically damped
  `gpui::SpringConfig` (`critically_damped(length)`);
  the trail logic (per-corner lengths, snapping) stays in `cursor_motion`.
  A same-row move of one character (up to two em advances, so a full-width
  character counts) snaps, so typing and `h`/`l` draw no animation frames.
- No mouse-wheel zoom: Cmd/Ctrl+scroll scrolls like a plain scroll and never
  changes the buffer font size (removed with its `mouse_wheel_zoom` setting).
- The gutter has no settings: line numbers (with space reserved for 4
  digits), runnables, fold toggles and default-width git diff strips are
  always shown. There is no `gutter` settings block and no
  `editor::ToggleLineNumbers` action or keybinding.
- Gutter line numbers are always absolute. Relative line numbers are removed
  (no `relative_line_numbers` setting, no `editor::ToggleRelativeLineNumbers`).
- No signature help: no popup, actions, keybindings or settings. The LSP
  `textDocument/signatureHelp` request isn't sent, the client capability isn't
  advertised. Use go-to-definition or
  hover to see a function's parameters.
- Code lenses only appear in the hover popover: never as lines in the editor
  or in the code action menu. Lenses whose range covers the hovered position
  (i.e. hovering a definition's name) show as a clickable row at the top of
  the LSP hover popover, above the signature and docs; they're fetched and
  resolved alongside the hover request. Always on whenever a language server
  provides lenses: there is no `code_lens` setting or `editor::ToggleCodeLens`
  action.
- Inlay hints and LSP semantic highlights are always on whenever a language
  server provides them; stop the server to get rid of them. Semantic tokens
  are requested only for languages with semantic token rules (see
  `configuration.md`); other languages never send semantic token requests. Semantic tokens always layer on top of lexer
  highlighting, never replace it. There is no `semantic_tokens` setting, no
  `inlay_hints.enabled` / `inlay_hints.toggle_on_modifiers_press`, no
  `editor::ToggleInlayHints` / `editor::ToggleSemanticHighlights` action or
  keybinding. The per-kind `inlay_hints.show_*`
  filters, background and debounce settings remain.
- Servers send full hint labels (rust-analyzer's `inlayHints.maxLength` is
  off) and the editor elides them: past 25 characters the rest of each
  enclosing bracket group becomes `…` (`Result<Result<(Connection, …), …>, …>`).
  A hint that ends its line gets 60 characters instead, whatever the line's
  length or the pane's width. Hovering an
  elided hint shows the full label in the hover popover, above the hint's own
  tooltip; label parts before the elision keep their links and commands.
- Inlay hints are fetched per 50-row chunk and cached without limit until an
  edit or a server refresh invalidates them. Singleton buffers of up to 1000
  rows fetch every chunk (on open and on each invalidation); larger buffers
  and multibuffers fetch only the chunks in the viewport.
- The hover popover's code lens row renders in the UI font, like the outline
  panel; the signature and docs below it use the shared hover markdown style.
- No breadcrumbs anywhere (no breadcrumbs toolbar item, `Item::breadcrumbs`
  API, `toolbar` settings block or `editor::ToggleBreadcrumb`), and no quick
  action bar (selections menu, editor controls, code actions): those stay
  reachable through actions, keybindings and the finder's commands. Preview
  moved to the tab bar (see ui-layout.md). With no other toolbar item, an editor's card starts right
  at the text. No symbol path anywhere either: multibuffer headers show only
  the file name and its directory, so rendering them never waits on outlines
  or language servers.
- Buffer search (editors, terminals, previews, logs) is a floating pill over
  the top right corner of the pane's item, not a toolbar row: opening it never
  moves the content, and it may cover the text under it. `cmd-f` (or the menu
  / action) opens or refocuses it; `escape` or its close button dismisses it.
  There is no search button in the tab bar or toolbar.
  - Controls: query, case and regex toggles, match count (only while there
    are matches), previous / next, close. A query with no match turns red.
  - No whole-word toggle and no search-in-selection in buffer search; "select
    all matches" has no button, only its action and key.
  - On editable items a chevron opens a second row (replace, replace next,
    replace all) and the pill becomes a card.
  - The pill has a fixed width (wider on editable items). The inputs are
    single-line: a long query scrolls sideways. There is no multi-line
    query; match across lines with a regex (`\n`). The project search
    query and replace inputs are single-line too.
  - Terminal search is literal only: query, count, previous / next, close.
    The regex toggle is a preference kept across items; it only applies
    where the item supports it, so a query carried into a terminal is
    searched literally.
  - While there are matches, the text outside them is dimmed
    (`ui::utils::SPOTLIGHT_DIM`) so they stand out. Every match is the same
    rounded box, kept 1px inside its line so boxes on neighbouring lines
    don't touch: outlined with plain text colour inside (a transparent
    background highlight is painted as an outline), and solid yellow for the
    active one (theme.md), which is not also painted as a selection.
  - Word diffs are not drawn while the text is dimmed: any background
    highlight keeps its text bright, so they would read as matches. The
    added / removed line backgrounds stay.
  - "Find in results" dims project search results the same way; the project
    matches lose their fill while it shows matches.
  - Project search inputs are pills of the same shape, docked in the toolbar
    with a quiet border: the query pill holds the query, its options (case,
    whole word, regex), the match count (only while there are matches) and
    previous / next; the replace pill holds replace next / all; include and
    exclude are a pill each. The toggles that add rows (filters, replace)
    and the filter options sit after the pills in a column of one width, so
    the pills line up.
  - `enter` in a search input always means "next match", and focus stays in
    the input. Project search (which searches as you type) first searches if
    the inputs changed or found nothing, then reveals the first match, then
    steps; `shift-enter` steps back. While the search for the current inputs
    is still running over the previous results, `enter` only confirms it:
    its first match is revealed when it arrives. Trade-off: `enter` no longer re-runs an
    unchanged project search that has matches, and no longer moves focus to
    the results (`escape` does).
  - Project search results do not follow the disk: excerpt text reloads with
    its buffer and deleted files drop out, but the match set is only as fresh
    as the last run. The refresh button in the query pill (`cmd-r`) re-runs
    the unchanged search in place; the spinner takes its place while a search
    runs. Unsaved edits in the results are offered for saving first; a
    failed save leaves the results in place.
  - Project search shows at most 10,000 matches (5,000 files), also within
    one file; the count gets a `+` only when matches were left out. Replace
    All replaces the matches shown; when some were left out it searches
    again so the rest show up for another Replace All.
    Trade-off: no re-run on file change, which would cost a full project
    search per burst of writes and move results under the reader.
  - The pill is drawn on the editor background with a strong border, so it
    stays apart from a multibuffer header under it in both appearances.
  - In an editor the pill sits left of the minimap, which counts as the
    item's right border (`SearchableItem::search_bar_right_inset`).
  - In a split diff the search covers one side: the focused one when the
    pill opens, and it follows focus after that (clicking into the other
    side re-runs the query there and clears the first side's matches). A
    search on the left moves to the right when the diff goes unified.
  - Multi-buffer views keep their toolbar row for their own controls; the
    pill floats below that row. In project search results the same pill is
    "Find in results".
  - Diff views share one toolbar layout: the left says what the diff shows
    (`editor::DiffStyleToolbar`: unified/split, then the file count and +/-
    line counts), the right holds what can be done with it (hunk navigation,
    staging, commit; each view's own toolbar item). The stat sits with the
    view controls so the left reads the same in every diff view and the
    right is only actions. The single-file diff follows it with its own
    item (unified/split, the full-file toggle, then +/-; no file count) and
    the same right side as the project diff; per-hunk restore lives on the
    hunk controls only.
  - A read-only view can dock the pill (`SearchableItem::search_bar_docked`,
    used by the commit view): it is always shown, at the head of the
    toolbar's right group, flat with a quiet border and a search icon, like
    the project search and git graph fields, and 32px high border included
    like them, so it fits the toolbar row. It has no close button and one
    row only (a bad regex just turns the query red); the count and previous
    / next show only while there are matches. `escape` clears the query,
    then on an empty field returns focus to the item, and otherwise is left
    to the item. Moving to a docked item from a tab whose bar was closed
    clears the old query, and the find pasteboard is not searched on focus
    (only on next / previous match), so a diff is never dimmed by a search
    nobody typed there. Leaving it closes the bar for the next tab.
- Block rows (buffer headers, split-diff spacers) never get the current-line
  highlight: the split's left side draws no header of its own, so a cursor in
  a folded file would otherwise leave a stray band beside the header.
- Diagnostics views (project and current file) have no toolbar: they always
  show errors and warnings (no warnings toggle, `include_warnings` setting or
  `ToggleWarnings`), and update live from language server events, so there is
  no refresh/stop button or `ToggleDiagnosticsRefresh`; restarting a language
  server clears and republishes its diagnostics.
- No outline modal ("Go to Symbol in Editor", `outline::Toggle`,
  `cmd-shift-o`): the outline panel is the way to browse a buffer's symbols.
- Read-only editors (Git History revisions and commit diffs, read-only
  buffers) share the editing UI but leave out what can only edit: controls
  follow the editor's capability, not the mode it is shown in, and are hidden
  rather than disabled since they can never apply there. Buffer search offers no
  replace (no toggle, row, or `ToggleReplace`/replace-deploy) on any search
  item that is not editable.
  The cursor and selection keep the editor's colours: the lock icon is the
  read-only cue.
- Read-only is a property of the file, never a user toggle. A worktree
  buffer is `Capability::ReadOnly` when the file isn't writable or is a
  library source (there is no `read_only_files` setting); this is re-derived on
  every worktree entry change, so `chmod` takes effect live (entries carry
  `is_writable`). Git revisions and commit views are read-only too.
  There is no "Make Tab Read-Only/Editable" menu entry, no
  `workspace::ToggleReadOnlyFile` action, and no soft-read-only (`Read`)
  `Capability`.
- A read-only item shows a plain lock icon in place of its leading (file)
  icon, the same on every tab kind and on multibuffer excerpt headers;
  trailing slots stay for things the user can act on.
- Multibuffers filter edits per excerpt by each buffer's capability; a
  capability change counts as a non-text state update, so multibuffers
  resnapshot and stop editing that buffer immediately.
- A multibuffer syncs only the buffers that reported a change since its last
  sync, so every buffer mutation that affects dirty, conflict, deleted-file or
  capability state must mark the buffer as changed (`Buffer::was_changed`).
- Diagnostics have one per-editor switch, `editor::ToggleDiagnostics`, which turns underlines,
  inline messages, problem navigation and LSP pulls on or off together. Inline
  messages always show while diagnostics are on: there is no
  `editor::ToggleInlineDiagnostics` action and no `diagnostics.inline.enabled`
  setting (the other `diagnostics.inline` settings remain).
- Run/test code lenses are never requested: gutter runnables cover them.
  rust-analyzer isn't told the client supports `rust-analyzer.runSingle` (so
  it omits "Run" / "Run Test" lenses), and gopls's `test` codelens is left at
  its default (off). Lens commands handled client-side are limited to showing
  locations.
- rust-analyzer's extensions are actions in the `rust` namespace, not
  `editor`, as they only apply to Rust buffers. `rust::OpenDocs` is bound to
  F1; the mouse context menu offers the rest, as their own section, whenever
  the language at the clicked position is Rust: "Go to Related Tests"
  (`rust::GoToRelatedTests`), "Expand Macro"
  (`rust::ExpandMacroRecursively`), "View Memory Layout"
  (`rust::ViewMemoryLayout`), "View HIR" (`rust::ViewHir`) and "View MIR"
  (`rust::ViewMir`). They don't ask rust-analyzer whether they apply at that
  position, so where the server has nothing to say (e.g. no macro there, a
  struct with a field it can't lay out, or its "Not inside a ..." answer for
  HIR / MIR outside a body) an auto-hiding toast says so.
  - Related tests navigate like a go-to: one test opens in place, several open
    in a multibuffer. They aren't offered as tasks to run.
  - The other four open a read-only buffer. The memory layout is a tree with
    one line per field, offsets relative to the parent.
  - Tabs are titled after what they show: "HIR for Foo::new" / "MIR for
    Foo::new" (the outline symbols around the cursor) and "Memory Layout for
    Foo" (the type rust-analyzer reports).
  - There is no "go to parent module".
- Text inside highlights (search matches, selections, etc.) is recolored to
  keep `theme::contrast::MINIMUM_CONTRAST` against the highlight background.
  The Markdown preview applies the same rule to its search matches and
  selection. Both use the shared `ui::utils::highlight_contrast` helpers (APCA
  itself lives in `theme::contrast`), so
  anything else that paints text highlights should go through them too.
- Line endings are always LF: new files start as LF and every file is
  converted to LF on format/save. There is no line-ending setting, selector or
  status bar indicator.
- LSP on-type formatting (e.g. after Enter) is requested inside the edit's
  transaction, before auto-indent lands at its end: the position is kept as a
  right-biased anchor and resolved when the request is built, so the server
  sees the indented column. Its edits move cursors like any other edit: text
  inserted at a cursor lands before it (as in VS Code), so a YAML `- ` list
  prefix ends up left of the cursor. A server that wants the cursor elsewhere
  says so with `window/showDocument`, which doesn't recenter the view when the
  target is already on screen in the active editor.
- There is no notion of private files or secrets: no `private_files` or
  `redact_private_values` settings, no `redactions.scm` queries, and no
  is-private flag on worktree entries or files. `.env`, key and
  certificate files open, copy, rename and jump-to-symbol like any other file.
  Logs and error messages are not scrubbed for secret-looking environment
  variables; logs stay local.
- Project search include/exclude fields take globs, not fuzzy queries like the
  file finder: they are yes/no filters, and a glob's literal prefix limits which
  gitignored directories are scanned. A pattern without glob syntax matches
  that path at any depth (`editor` matches every `editor` directory or file).
- Editor prepaint layout steps read the snapshot prepaint already holds
  rather than re-snapshotting the display map. Work for optional UI
  (mouse context menu, hover popovers, diff hunk controls, buffer header
  selection data) starts only after checking that the UI is present.
- The newest selection is identified by selection id during layout, not by
  comparing resolved ranges.
- A wrap guide sits at its column times the shaped width of one space.

## Display map

- Layers, bottom up: inlay → fold → tab → wrap → block, under `DisplayMap`.
  Each turns the text of the layer below into its own coordinate space.
- Every layer has the same shape: a `Transform` sum tree whose summary holds
  `input` (layer below) and `output` (layer above) text summaries, a
  `Snapshot`, `<a>_point_to_<b>_point` conversions, row and chunk iterators,
  and `sync(snapshot, edits_below) -> (snapshot, edits_here)`.
- An `Edit` is a region to invalidate, not a description of the change; one
  edit covering everything would be correct, only slower.

## Invisibles

- Highlighted: ASCII controls (shown with their control glyphs), Unicode
  whitespace, blank non-space characters (U+2800, U+115F, U+1160, U+3164,
  U+FFA0, U+FFFC), Format characters and invisible nonspacing marks; all but
  controls are replaced by a space.
- Not highlighted: unassigned codepoints (the font already shows a
  replacement), emoji flag tags U+E0020..U+E007F, and U+3000 ideographic space
  (already shows wide).
- U+200D and nonspacing marks are highlighted but kept in the string, since
  they combine; mid-glyph highlights are ignored by the font system.

## Markdown

- Markdown rendering, the preview and Mermaid diagrams: see `markdown/`.

## Spell checking

- Spell checking, the bundled dictionaries and word lists: see `spellcheck.md`.
