# Finder

- One finder modal (`cmd-p`) searches files, commands and project symbols.
  There is no command palette (no action, `cmd-shift-p`, menu item or
  landing-page entry), no symbol picker or tab switcher, and no `ctrl-tab`
  (`cmd-t` opens a new tab). Commands are the finder's Commands scope
  (`commands.rs`).
- It has four scopes, shown in a bar at its bottom (clickable): All, Files,
  Commands, Symbols. `tab` / `shift-tab` cycle them, wrapping around.
  - All lists the best files (at most 12) above the best commands (at most 5),
    separated by a line; the order of the two groups is fixed, so rows don't
    reorder as results arrive. `up`/`down` moves through both groups. It never
    offers the create-file row. Symbols are not part of All (a workspace
    symbol request per keystroke); they have their own scope.
  - Files and Commands list every match of their kind.
- `cmd-p` opens it in All; pressing it again closes it. There is no
  hold-modifier quick switch (releasing a modifier never confirms). Confirm
  with `enter`.
- Files and symbols belong to Editor mode: in Git History and Terminal mode
  the finder opens with only the Commands scope and no scope bar.
- With an empty query All lists the recent files, then the commands run this
  session (most recent first, at most 5; kept in memory only). Commands lists
  those first, then every command alphabetically. Open tabs have no group of
  their own: recent files cover them.
  With nothing to list yet (no recent file or command) the list says what
  can be typed; "No matches" is only for a query that found nothing.
- The Go menu's entry is Open Finder…: in Terminal and Git History mode it
  lists commands, not files.
- A file change on disk refreshes the files but never the commands: an
  unchanged query keeps its command rows and the selection on them.
- A command the user moved onto (keys or mouse) stays selected when the files
  of that query arrive later, and `enter` runs it without waiting for them.
  Only the automatic default selection follows the file results.
- Commands are the actions available at the focus the finder was opened from;
  confirming one returns focus there and dispatches it. Each row shows the
  action's key binding. A finder dismissed by running a command is not
  kept for `workspace: reopen last picker`, so that command, run from the
  finder, reopens the picker before it.
- Switching scope keeps the query and the window's frame: every scope has the
  same width, a results area fixed at 36rem (about 19 rows, taller than
  other pickers so All's files and commands fit without scrolling; less in a
  short window; it doesn't shrink to fit), and one-line rows (a symbol's location sits beside its
  label). Symbols are built when first shown.

- History (recently opened files, the current file, and selected matches)
  only lists paths that are still files. They are checked when the finder
  opens and again on every worktree update while it is open, so a file deleted
  meanwhile drops out without reopening the finder. Paths outside the worktree
  are checked on disk.
- When the top match is the file in the active tab (from history or from
  search, e.g. a query matching only its directory), the second match is
  preselected. A query with a row (`foo.rs:42`) keeps the top match.
- Path ranking (`fuzzy`) adds a small bonus for matches near the end of
  the path, so a path that repeats the query (`x/x.py` for `x`) ranks above one
  matching only once (`y/x.py`).
- All fuzzy matching (pickers, completions, outline, file finder) goes through
  one `fuzzy` crate built on `nucleo-matcher`; there is no second in-house
  matcher. Consequences: whitespace splits the query into terms matched
  independently in any order; smart case only downranks a case mismatch (0.9
  per character), never drops it; the length penalty is a mild tie-break; and
  accents are ignored (`cafe` matches `café`).
- Pickers are a plain results list: there is no preview pane (the
  `picker_preview` crate is gone), no Actions… footer menu, and no drag
  resizing. A picker has a fixed width and a max height it shrinks below to
  fit its content.
- The finder opens one file per confirm: it has no multi-select, no
  open-without-dismiss and no open-in-split actions. The text finder keeps
  multi-select (`tab`) and its split keys (`cmd-h/j/k/l`).
- The text finder seeds its query only from an explicit selection, never the
  word under the cursor: confirming a match moves the cursor onto it, and
  reseeding on reopen would wipe the search. The focused pane's item is tried
  before the center item.
- The text finder and the project search tab hand their results, and any
  search still running, to each other (`ToProjectSearch`, `ToTextFinder`)
  without searching again.
- An absolute path of an existing file is a query too. A file inside a visible
  worktree is listed as that worktree's file; any other file (outside the
  project, or in a hidden single-file worktree) is listed first by its
  absolute path and opens without adding a worktree to the project, like a
  history entry from outside it. Fuzzy search is skipped when the path
  resolves. Upstream's related handling of excluded files and `a/`/`b/` diff
  prefixes for excluded directories isn't ported.
- The in-app open/new path prompt (`open_path.rs`) lives in the finder crate
  but is a separate modal: workspace's `prompt_for_open_path` /
  `prompt_for_new_path` hooks are set on workspace creation. It browses one
  directory level at a time, fuzzy-matching entries of the typed directory.
