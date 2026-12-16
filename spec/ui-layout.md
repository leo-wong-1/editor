# UI layout

## Overview

The editor area and the terminal are opaque rounded cards on one opaque chrome
colour. Always on, no setting: theme colours plus a shared card style, with no
changes to GPUI's clipping. Theme: see `theme.md`.

## Fonts

- Constants in `ui::font`, not settings: UI font `.SystemUIFont` 16px,
  ligatures off; buffer font `JetBrainsMono Nerd Font` 15px; both weight 400.
  Mermaid uses the buffer family. `theme` has no font settings.
- The UI size is fixed. Only the buffer size changes, through in-memory zoom
  that resets on restart and clamps to 6–100px:
  `ed::{Increase,Decrease,Reset}BufferFontSize`, no arguments, never written
  to settings.
- The markdown preview (default: UI size) and the git commit editor (12px)
  zoom on their own when focused.

## Menu labels

- "Open X" opens a tab ("Open File", "Open File Diff", "Open Revision", "Open
  File History"); action names follow (`git::OpenFile`).
- "Show in X" reveals in another place ("Show in Git History", "Show in
  Project Diff" / "Show in Commit Diff", never plural). "Reveal" goes to a
  file's place in the project ("Reveal In Project Panel", "Reveal File in
  Project").
- Change verbs, same in git and project panels: "Discard Changes" (modified →
  HEAD), "Restore File" (deleted), "Delete File" (untracked).
- Git surfaces copy "Copy Repository-Relative Path"; elsewhere "Copy Relative
  Path" is worktree-relative.
- "View" only for commands that open a picker or modal ("View Stash", "View
  Commit") and tool output named after the tool ("View Log", "View HIR").
- Menus copy a commit's short SHA ("Copy Short SHA"); the full SHA is only in
  the commit details panel.

## Context menus

- Lead with the surface's main task, then groups: open | copy | change | lose
  work, one separator each. Lose-work commands go last; one without a prompt
  sits alone. Exceptions: the tab menu starts with Close, the project panel
  with New File.
- Tab and multibuffer header menus put copy before places: Copy Path, Copy
  Relative Path | Reveal In Project Panel, Reveal in Finder, (Open Preview,)
  Open in Terminal. The editor's own menu keeps the same order for the
  places it offers (Reveal in Finder, Open Preview, Open in Terminal).
- Groups whose entries are conditional go through `ContextMenu::group`, which
  separates a group only when it and what precedes it are both non-empty, so
  no builder tracks group emptiness by hand.
- Tab menu: Close, Close Others, (Close Multibuffers,) Close All | Pin Tab
  and the item's own entries (terminal Rename) | copy |
  places. No Close
  Left / Close Right: rarely used, they crowded the close group.
- Hide entries that never apply to the target; disable ones that can't run now.
- Every context menu closes on focus loss, including the window going inactive.

## Chrome and cards

- The chrome is `panel_background`; `background`, title bar colours and
  `status_bar_background` equal it.
- One card role (editor, gutter, toolbar, terminal, active tab backgrounds):
  the chrome shaded -33% (about 5 HSL lightness points darker) in the dark
  theme, lighter in the light theme. The active line is translucent.
- Each pane is a card: its tab bar sits on the chrome, everything below it is
  the card (`editor_background`, 10px radius, no border).
- GPUI clips to rectangles only, so card content sits in a 3px inset and the
  card paints a card-coloured ring over it whose inner edge is concentric
  (7px). That mask trims anything in a content corner (active line, minimap,
  diff backgrounds); content never rounds its own corners. The mask sits below
  the drag-target overlay. Keep inset >= radius × (1 − 1/√2).
- `CARD_GAP` (8px, `ui::utils`) separates cards from each other, window edges
  and open docks. Split panes are separate cards; the resize handle covers the
  gap, and neighbour lookup (pane navigation, "open to the side") looks across
  it.
- Inactive split panes are dimmed (70% overlay) over the card only, never the
  tab bar. The active pane has no border.
- Docks have no border and blend into the chrome; panes in them draw their own
  cards; a non-pane bottom panel sits on the chrome.
- Optional per-window 2px border in one of `built_in::accent_colors`, picked
  from a row of 16px circles on the last row of the project menu (below a
  separator, starting on the menu's text edge). The picked circle is ringed;
  clicking it again clears it; the menu stays open. Stored per project
  (`.ed/workspace.json`); a window without a root folder keeps it until it
  closes. Painted over the chrome edge (moves nothing), following the macOS
  window corner (16px radius, square in fullscreen).

## Top row and window header

- No title bar row: the window's top row is the sidebar and the tab bars,
  laid out like any pane row: `CARD_GAP` from the top edge, the 36px tab row,
  then the card. Everything in it (traffic lights, header, tab labels, tab bar
  buttons) sits on the tab row's centre line.
- Traffic lights at (16, 19), derived from `CARD_GAP` and the tab row height.
  Only the red close button shows (also in fullscreen); minimize and zoom stay
  on `cmd-m`, `ctrl-cmd-f` and titlebar double click. Applies to every window
  with a custom traffic light position. The header's first text is 16px from
  the close button.
- The window header, left to right: traffic light room, project name (active
  folder, `git.md`), `worktree / branch` pickers (git projects only; menus
  open downward), the mode switch, Go Back / Go Forward.
- Header text buttons share `title_bar::worktree_branch::header_text_button`:
  tab label size, regular weight, 14px leading icon. Project name full
  contrast, worktree and branch muted (a breadcrumb); the branch icon keeps
  its change-status colour. While its menu is open a button gets an accent
  label and no fill.
- Mode switch: icon-only segmented buttons on a faint borderless track (2px
  inset): Editor (`cmd-1`, `mode::Editor`), Git History (`cmd-2`,
  `mode::GitHistory`, git only), Terminal (`cmd-3`, `mode::Terminal`). Shown
  when more than one mode is available; the keys work in any mode. The shown
  mode's button has a neutral fill and accent icon.
- Segmented controls (the switch, `ToggleButtonGroup`) fill the selected
  segment neutrally with accent content. A selected button keeps its fill on
  hover (`ButtonLike`).
- Every standalone top-row control is 26px high
  (`workspace::pane::TOP_ROW_BUTTON_SIZE`). Top-row icon buttons
  (`workspace::pane::top_row_icon_button`) are a 16px icon in a 26px square,
  4px apart; the switch's buttons are 22px high so its track is 26px. Header
  controls are 8px from the project name and from each other's group.
- The header sits on a strip above the sidebar (left dock or Git History
  sidebar) and is drawn over the mode's content, never clipped by it. When the
  sidebar is narrower, the header overhangs and the top-left tab bar keeps
  room before its tabs, so tabs hold still when the sidebar is toggled. With
  no sidebar, or while zoomed, the header moves to the start of the top-left
  pane's tab bar at the same x. A zoomed dock gets its own header row.
- Titlebar areas (drag moves the window, double click zooms or minimises per
  macOS settings): the header strip, traffic light room, the gap above top-row
  tab bars, and the empty tab bar space of top-row panes. Lower panes' empty
  tab bar space keeps its double-click action. An empty top-row pane still
  draws its tab bar.
- Panel header rows one tab high (outline panel search) line up with the tab
  row.

## Tabs and tab bars

- Tab bars are 36px, have no bottom line and no borders between tabs. Every
  pane always shows its tab bar with its buttons, pinned tabs in the same row.
  No `tab_bar` or `tabs` settings.
- Tabs fill the bar's height with 10px rounded tops. Inactive tabs and the bar
  are chrome-coloured with no fill; the active tab takes the card colour and
  flares into the card with concave 10px curves, like a browser tab.
- The bar is inset 10px on the left, and the first tab keeps another 10px for
  its flare (an S-curve with the card corner). A flare is clipped where a tab
  strip starts after another tab (unpinned after pinned). Without end buttons
  the strip stops 10px short of the right edge. Dragged tabs have no flares.
- Every tab shows its file icon and git status colour; the close button is on
  the right, appears on hover, and is quiet (no fill, no tooltip; the muted ×
  brightens). Closing the active tab activates the previously active one, else
  its left neighbour. No diagnostic badges. The tab switcher and file headers
  use the same icon and colouring.
- Terminal panel panes use pill tabs: the whole pane, tab bar included, is one
  card, with pills inside its top edge (button radius, top-row height). Pills
  have no fill: active pill full-contrast text, inactive muted, hover
  `ghost_element_hover`. A plain terminal icon is accented only on the active
  pill of the focused pane; the active label goes muted when the pane loses
  focus. Task status icons keep their colours. Split drop zones cover only the
  content below the pills; dimming covers the whole card.
- Buttons: no split buttons or split menu (except terminal mode, below); split
  by dragging a tab to an edge or `pane::Split*`. No search button. Shared
  buttons come from `pane::render_tab_bar_pane_buttons`: a preview (eye)
  button for files with a preview (Option-click: in a split), then Zoom,
  rightmost. Center panes put a `+` (`workspace::NewFile`) before them, the
  terminal panel a `+` (`NewTerminal`, set in `new_terminal_pane`). Buttons
  show only on the focused pane.
- Each pane's tab bar (with the header inside it) is its own cached view. It
  re-renders when the pane or something inside it notifies, and on git status
  changes. Anything else a tab shows reaches it through
  `ItemEvent::UpdateTab`.

## Previews

- Only Markdown has a preview. It goes through `workspace::preview`: the
  preview crate sets the one `PreviewProvider` (tooltip, how to open), since
  `workspace` can't depend on it. `preview::OpenPreview` (`cmd-shift-v`),
  `OpenPreviewToTheSide`, the tab bar button and the "Open Preview" menu
  entries all use it. A pane handles them only while its active item has a
  preview. A language change updates the tab. A preview is bound to one file.

## Image viewer

- An SVG is an image, not a source file with a preview: it opens in the image
  viewer like any other format. Its XML is for looking at, not editing:
  `image_viewer::ToggleSource` (the `</>` button left of the zoom pill, SVG
  only) swaps the image for a read-only editor inside the same tab, and back.
  That editor has no minimap, which the button would cover.
  So a file still has one tab, the tab never holds unsaved changes, and
  panes need no rule for two views of one file. The source takes the
  keyboard while shown; search, go to line and the status bar's editor items
  do not follow it. Both views follow the file on disk.
- A file that stops being readable as an image shows no image and no status
  bar entry until it reads again; a broken SVG keeps the source toggle (told
  by its extension then).
- An SVG is rasterized again as the zoom grows, so it stays sharp: at the next
  power of two above the zoom, with the texture's long side bounded.
- The image sits on a checkerboard box whose colours are from whichever of
  light/dark the image's pixels, blended over it, contrast with more (APCA),
  so a light icon stays visible in a light theme; there is no switch. Zooming
  and panning never flip it; a reload decides again.
- The zoom pill (`ui::ZoomControls`, floating top right; there is no toolbar
  item): zoom out, the percentage, zoom in, fit (`icons::FIT_TO_SCREEN`,
  corner brackets around a box; Maximize stays for pane zoom). The pill is
  given only the scale.
- The viewer handles the global zoom actions (`IncreaseBufferFontSize`,
  `DecreaseBufferFontSize`, `ResetBufferFontSize`) and `actions::FitToView`
  (`cmd-shift-0`), so the View menu, the zoom keys and the pill act on the
  focused viewer and never on the editor font. It has no zoom actions of its
  own.
- The percentage is the real scale; clicking it resets to 100%. Fit shrinks
  to the pane without enlarging and is the starting state. Buttons and keys
  step through the same round scales, 10%–1600%
  (`ZoomControls::next_zoom_in/out`). Pinch and cmd-scroll zoom continuously
  within that range; an image fitted below 10% stays put on a zoom-out
  gesture instead of growing to 10%.

## Toolbars and empty panes

- Pane toolbars and the Git History header sit flat in the card, no bottom
  line, with shared metrics: 6px vertical / 8px horizontal padding around a
  32px row, square buttons with 16px (`IconSize::Medium`) icons, 14px control
  text; counts and stats stay small. Right-side items stay right-aligned.
  Editor panes have no breadcrumbs or quick action bar (`editor.md`).
- Multibuffers have no fold-all button (`editor::ToggleFoldAll`,
  cmd-shift-enter in search bars, View > Fold All / Unfold All); a multibuffer
  with nothing else to show has no toolbar row. While a search input has
  focus, fold actions go to the searched editor or results.
- An empty pane keeps a blank tab-bar-height strip and its card, with centred
  keybinding hints read from the keymap, styled like the project search
  landing page: New File, Open File, Go to File (terminal
  mode: New Terminal, Run Command; both open the finder). There is no welcome page.

## Status bar

- Shown only in Editor mode and not while zoomed, with the language and cursor
  position buttons. No worktree or branch pickers.
- The last item on the left is the active file's path: worktree-relative
  (under the root's name when several roots are open, absolute for a file
  outside the project), directory muted and truncated from its start when
  space runs out. A click reveals the file in the project panel.
- It replaces the bottom gap and pads its content evenly above and below.
- A cached view with fixed height (a default button plus the gaps); items must
  not be taller than a default button. Items fed by frequent events (active
  editor, diagnostics, scrollbar markers) notify only when what they show
  changed.
- Items can't be hidden; items with no other menu entries, and dock panel
  buttons, have no right-click menu.
- Buttons that open a pane item (project search, diagnostics, Git History
  graph) turn accent while it is the active tab (`status_item_color`); those
  that open a modal (cursor position, language) while it is open. Diagnostics
  keeps its icon colours; only its check icon takes the accent.

## Modes

- Only the window header and status bar (plus notifications, toasts, modals)
  are outside the modes. Each mode renders its area with its own cached view
  and module; only the shown mode is drawn, and a hidden mode redraws nothing.
- Actions act only in their own mode and are ignored elsewhere; switching is
  always explicit (`cmd-1`/`2`/`3`). Docks belong to Editor mode.
- `cmd-1`…`cmd-9` don't activate panes, and the image viewer and branch/stash
  picker don't bind `cmd-1`–`cmd-3`.
- Git History mode (`git.md`): the history sidebar and panes fill the docks'
  and center's area; no status bar. The sidebar shows the active item's
  `Item::side_card`, styled like a left dock (flat, resizable, 8px gap).

### Terminal mode

- Terminal panes fill the docks' and center's area, split like editor panes;
  no status bar. The workspace owns them, apart from the terminal panel's; the
  terminal crate plugs in through `TerminalModeDelegate`.
- Terminal mode is for work in shells; the bottom dock (`cmd-j`) for a quick
  shell and task output. Tasks always run in the dock.
- Showing the mode with no terminals starts a shell (not on a repeated `cmd-3`
  while shown); the first show in a window restores the saved layout
  (`configuration.md`). Closing the last terminal leaves an empty pane
  (`EmptyPaneHints::Terminal`).
- The top row holds only the window header on a sidebar-style strip (moves the
  window). Below it, panes use pill tabs inside their cards; their tab bars
  are not titlebar space.
- Tab bar buttons: `+` (shell in the project's default directory), Split
  Right (`cmd-d`), Split Down (`cmd-shift-d`), Zoom. A split opens a focused
  pane with a shell in the active terminal's directory; only a move split of a
  pane with another tab left moves the tab. Dragging a tab to an edge moves it.
- `workspace::NewTerminal` opens in terminal mode's active pane while shown,
  else in the terminal panel. "Open in Terminal" (`workspace::OpenTerminal`)
  opens a shell there in terminal mode and switches to it.
- Context menu: Copy, Paste, Paste Text, Select All | New Terminal | Clear
  Terminal | Close Terminal Tab. Right-click without a selection selects the
  word under the pointer; Copy is disabled on a blank cell.
- Pane navigation stays among terminal panes; Zoom expands one.
- The switch's Terminal button shows a red dot, in every mode, while a
  terminal mode terminal runs a foreground job (the close/quit prompt's test).
  The workspace caches the flag and rechecks it only on a terminal's tab
  change or add/remove. A terminal checks its foreground process on output and
  again after 100ms of quiet output.
- Editor panes have no terminals (`NewCenterTerminal` is gone; they refuse
  dropped terminal tabs).

## Panes

- A tab lives in exactly one pane; the same file is never open twice. Opening
  something open reveals and focuses its tab; the caller's pane only decides
  where new tabs go. "Open to the side" on an open file reveals it.
- Splitting (`pane::Split*`, dragging a tab to an edge) moves the active tab
  into the new pane; nothing is cloned (`SplitMode`: `MovePane` default,
  `EmptyPane`). Splitting a pane's only tab opens an empty pane on the other
  side, leaving the tab focused on the side asked for. Dragging a pane's only
  tab over its own pane offers no split zones.
- Pane actions come in four directions each: `ActivatePane*` moves focus,
  `MovePane*` moves the pane to that border of the layout, and
  `MoveItemToPane*` moves the active tab into the neighbouring pane (nothing
  happens without one; a new pane is split's job). There is no pane swap.
- Fixed behaviour (no workspace settings): bottom dock between left and right
  docks; splits go right or down; drop zones are 20% of the pane's smaller
  side; no max tab count; focus never follows the mouse; native macOS
  fullscreen; platform default text rendering.
- Closing the active item in an empty pane closes the window. Files deleted on
  disk keep their tab; a buffer without unsaved edits follows the deletion and
  becomes empty (undo restores the text as unsaved edits); unsaved edits are
  kept.
- Preview tabs are always on (`TogglePreviewTab` works). Project panel single
  click, opening from a multibuffer and single-file code navigation open
  previews (navigation replaces the current preview). The file finder and
  multibuffer navigation results open permanent tabs.

## Navigation history

- One back/forward history covers every center and Git History pane. Going
  back or forward reveals the entry's tab wherever it is, switching mode if
  needed; a closed file reopens in the last active center pane. Moving focus
  between panes records the position left.
- Opening a file at a position (preview, terminal and editor path links, the
  finders' `path:row`, CLI `path:row`) adds one entry, the place left. The
  target editor's previous cursor is recorded only when that editor was
  already the active item, where it is the place left.
- `workspace::GoBack` / `GoForward` are bound only to `cmd-[` / `cmd-]` and
  work anywhere in the window; their buttons are only in the window header.
  The terminal panel keeps its own panes and history.

## Docks

- Fixed pixel size (width for side docks, height for bottom). A side dock may
  shrink when space is tight and springs back.
- The project, git and outline panels and the Git History sidebar share a
  240px minimum width (`dock::SIDEBAR_MIN_WIDTH`).
- Resizing the left dock resizes all its panels; other docks only the active
  panel.
- One key per dock (panel `ToggleFocus` actions stay in the palette and View
  menu):
  - `cmd-b` / `cmd-r` (`workspace::CycleLeftDock` / `CycleRightDock`):
    hidden → each enabled panel → hidden (left: project → git; right:
    outline). Follows what is visible, not focus. The shown panel takes focus;
    closing returns focus to the center only if the dock had it. A dock hidden
    behind a zoomed view counts as hidden.
  - `cmd-j` (`terminal_panel::ToggleShell`): with a shell in front of a
    visible panel, hides it; otherwise shows and focuses a shell (active tab,
    else the first shell in the active pane, then other panes, else a new one).

## Zoom

- `workspace::ToggleZoom` (`shift-escape`) expands the focused pane; in the
  terminal dock, only the focused terminal pane.
- A zoomed view covers exactly the cards' area, on the chrome, down to the
  bottom gap (no status bar); the window header moves into its top row.
- A zoomed dock belongs to Editor mode: hidden in other modes, focused and
  still zoomed on return.

## Drag and drop

- Drop targets take `text_accent`: `ThemeColors::drop_target_border()` is the
  accent, `drop_target_background()` a faint wash; themes can't set them.
- In a tab bar, a thin rounded accent bar marks where the tab will land (after
  the target when moving right within its pane, before otherwise, none when
  it wouldn't move). A split zone shows a card-radius box with a 1px accent
  outline and faint fill; the project panel uses the same box for folders
  (`project-panel.md`).

## Outline panel

- Symbols use the UI font at the project panel's label size, keeping syntax
  colours but not theme weight or style.
- In multibuffers it always shows excerpts, symbols and search matches under
  each file.

## Density

One UI density. `DynamicSpacing` is a plain enum whose `BaseXX` is XX px at a
16px rem; `px()` scales it with the UI font size.
