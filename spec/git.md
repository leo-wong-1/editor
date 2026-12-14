# Git

## Decisions

- Local only: no hosting providers (GitHub, GitLab, …). No permalinks, pull
  requests, "View on <provider>", PR numbers in blame, or author avatars;
  the `git` crate makes no HTTP requests. Remote branches use a generic icon.
- Uses the system `git` on the repository's `$PATH`; without one the
  repository is not opened. No bundled binary.
- Every repository is trusted: the user's git config applies (hooks,
  credential helpers, `core.sshCommand`, external diff tools). Only
  `core.fsmonitor` and `log.showSignature` are forced off.
- No `git` settings. Hardcoded: status and diffs on; gutter hunks in tracked
  files, no debounce, unstaged filled / staged hollow, hunk buttons shown;
  file name first in panel paths; linked worktrees under
  `<repo parent>/worktrees/<repo name>/`.
- Force-removing a linked worktree deletes its directory before
  `git worktree remove --force` (git can drop the entry and leave the folder),
  then empty parents up to the worktrees base dir.
- The diff base is always HEAD: gutter, file status colours, `git::Diff`, the
  project diff and per-file stats show working tree vs HEAD. No staged-only or
  unstaged-only views. Staging only selects what a commit takes and marks
  conflicts resolved. Branch diffs stay explicit (`git::DiffBranch`).
  Trade-off: a staged snapshot that was edited again can't be inspected.
- Timestamps use fixed English formats ("2024-02-24 15:04", "Feb 24, 2024"),
  not the macOS locale.
- Rare operations are left to the terminal: `git init`, fetch from / push to a
  chosen remote, force push, setting an upstream, replacing a pushed tag.

## Repository plumbing

- `.gitignore`, `.git` files, `commondir`, `MERGE_MSG` and the commit template
  are read only when they are regular files, so a FIFO can't block the
  scanner or job queue.
- Gitignore matching is our own copy of ripgrep's `ignore` matcher in
  `worktree`, without the crate and its walker deps. Rules follow
  gitignore(5): the last match wins and a bare `!` is a no-op. Matching is
  case-sensitive. One invalid glob drops the whole file.
- The global excludes file is `core.excludesFile` from `GIT_CONFIG_GLOBAL`
  (else `~/.gitconfig`, then `$XDG_CONFIG_HOME/git/config`), then the system
  config, else `$XDG_CONFIG_HOME/git/ignore`. The key is matched in any
  section and `include` is not followed. It is resolved once per launch.
- Trust Directory is offered only when `git rev-parse` fails with git's
  `safe.directory` hint; any other failure shows "Failed to open the
  repository" with the error.
- Editing the global git config refreshes local repositories.
- Remote commands run with `GIT_SSH_COMMAND="ssh -o ControlPersist=no"` so no
  ssh master outlives the app. Trade-off: `core.sshCommand` / `GIT_SSH` are
  ignored for them; configure ssh through `~/.ssh/config`.
- Diff bases for buffers opened together load in one git process; a failed
  base affects only its own buffer.
- HEAD text is syntax-parsed only once its diff can show deleted lines, so
  unchanged open files don't hold a second syntax tree.
- File changes refresh status for just the changed paths, but above 64 paths
  the whole repository is scanned (many pathspecs cost more than one scan).

## Blame

- Gutter only (`git::Blame`, "Git Blame"): no inline blame or blame hover.
- Context menu: "Blame Revision", "Blame Previous Revision" (when they apply)
  | "Copy Short SHA".

## Active folder and repository

- The project has one active folder and an optional active repository: the
  innermost one containing the folder, or a nested one picked explicitly.
  Session-only.
- The window header's project menu is the only switcher (`git::SelectRepo`,
  `title_bar::ToggleProjectMenu`): each open folder, its nested repositories
  indented, branch, a dot for changes, a check on the active row; then recent
  projects.
- A folder outside any repository can be active: the header shows only its
  name and the git panel says there is no repository.
- Focusing a file makes its folder and innermost repository active. Removing
  the active repository falls back to the folder's own, then any.

## Git panel

- Shows only changes: no tab bar, title, history, repository or branch name
  (the window header has them). Docked left, not configurable.
- One list, no sections: tree view is the changed part of the file tree (the
  project diff follows the same order); flat view is sorted by path. The
  tree/flat toggle is session-wide, starting in tree view. Tree indent
  matches the project panel. Conflicted and untracked files differ only by
  icon; with nothing staged the button reads "Commit Tracked".
- Click opens the project diff; secondary-click the single-file diff.
- The commit editor is a card like the editor panes, starts expanded, and has
  one button to fill the panel (accent coloured while filled). Filled or not
  it is the same auto-height editor with the same key bindings; only the
  layout around it changes. No commit
  modal: `git::Commit` / `git::Amend` focus the panel's editor.
- The commit message is exactly what was typed (or a commit template), with
  no rewrapping: nothing is suggested from the changed files or `MERGE_MSG`,
  and a blank message disables the commit button.
- A resolved conflict can't be unstaged from its checkbox
  (`git::UnstageFile` can).
- Removing untracked files says "Delete" everywhere, never "Trash".
- `git::RestoreFile` (Backspace/Delete in the Git Panel) and every other
  discard or delete always prompts for confirmation first.
- File menu: Show in Project Diff, Open File Diff, Open File, Open File
  History | Stage | Copy Path, Copy Repository-Relative Path | Reveal In
  Project Panel | Add to .gitignore / .git/info/exclude | Discard Changes,
  Restore File or Delete File. Reveal (`workspace::RevealInProjectPanel`,
  cmd-shift-e) shows for one file or folder that exists on disk. Ignore shows only for folders or when every selected file is
  untracked (`is_untracked`, not `is_created`, which includes staged adds).
- Changes menu, also the Stage All split-button dropdown: Stage All, Unstage
  All | Stash All, Stash Tracked, Stash Pop, View Stash | Discard Changes to
  Staged Files, Delete Untracked Files. The discard targets tracked files with
  staged changes and checks out the whole file from HEAD, unstaged edits
  included.

### Remote

- A remote button (Fetch / Push / Pull / Publish by branch state) with a
  dropdown: Fetch, Pull | Push, Push with Tags. Fetch fetches every remote.
- Pull is always `git pull --rebase --autostash`: no merge commits, dirty
  files don't block it. Dirty buffers with a file are saved first (cancelling
  cancels the pull). Trade-off: staged changes come back unstaged, local
  merges are linearised. Conflicts when reapplying the stash keep it, and the
  toast says so.
- Push never sends tags; Push with Tags runs `git push --tags` (lightweight
  tags included). A moved tag is rejected; the branch still goes through.
- Remote: the branch's own, else the only one, else `origin`. Otherwise an
  error toast; there is no remote picker.
- While a rebase is stopped on conflicts (`rebase-merge` / `rebase-apply`
  exists) the button row shows "Rebase in progress" with Abort / Continue
  (Continue needs every conflict staged). Commit, amend, uncommit, remote and
  stash actions are disabled meanwhile.
- Error toasts read "git push failed: <reason>": git's first `fatal:` /
  `error:` line, cut at 90 characters. "View Log" only when there is more.
  A successful push shows "View Log" only.

## Git History mode

The window is in Editor mode or Git History mode, switched by an icon-only
segmented control in the window header (`mode::Editor`, `mode::GitHistory`),
shown when the project is in a repository. Commit buffers are read-only with
no language server, so they never mix into editor panes.

- Git History hides docks, editor panes and the status bar. It is its own
  pane group: panes split like editor panes but have no New… menu. Zoom also
  hides the commit sidebar. Tabs are not restored after restart.
- It follows the active repository: entering returns to the active tab if it
  belongs to that repository, else to its graph. Picking a folder in the
  header always brings its graph to the front.
- The graph and commit views open only in history panes, switching to Git
  History mode. Whatever opens a history tab also opens the repository graph
  behind it. The repository graph tab is permanent (no close); file history
  graphs close normally.
- Focusing a dock or editor pane, or opening a project file, returns to
  Editor mode.
- Open tabs are reused, across every history pane: one commit view per commit
  (nothing re-read from git, except "Load Full Snapshot"), one revision or
  file diff tab per repository + commit + path. Reusing a tab in a hidden pane
  unzooms the pane hiding it.

### Commit sidebar

- A resizable sidebar on the left (shared width) shows the active tab's
  commit: author, refs, SHA, message (line breaks kept), changed files. Only
  the graph and commit views have it; revision and file diff tabs take the
  full width.
- The graph always selects the newest commit when nothing is selected, so the
  sidebar shows except for an empty history.
- Changed file rows look like the git panel's and have no tooltip.
- Keyboard (`CommitDetails`): `cmd-b` toggles focus with the tab, `escape` /
  `tab` return to it; arrows move and expand like the git panel, the commit
  diff following the selection; `enter` is "Show in Commit Diff", `cmd-enter`
  "Open File Diff". A click opens but keeps focus in the sidebar.
- In a file history graph the sidebar reveals that file in each commit, and
  opening the commit scrolls to it.

### Commit range

A combined diff of several commits, picked by its two ends. Only ranges: there
is no tree for an arbitrary set of commits without replaying them.

- In the graph, shift-click or cmd-click a second commit, or `shift-up` /
  `shift-down`, to pick the other end; a plain click or arrow goes back to one
  commit. A reload collapses the range to the commit last picked.
- The diff is the tree before the older end against the newer end (the empty
  tree for a root commit), so every file has two real sides and all the
  changed files operations work: "Open Revision" is the file at the newer end,
  "Open File Diff" the older side against it.
- When the older end is not an ancestor of the newer (two branches), the two
  trees are compared instead, shown as `older ↔ newer`.
- The graph highlights the commits the diff sums up (`older^..newer`), not the
  rows between the ends: rows of another branch stay unhighlighted, and merged
  side branches are included. Until the range has loaded only the ends show.
- The sidebar shows, in place of the commit header, the commit count and both
  ends ("to" the newer, "from" the older) with their short SHA and ref chips,
  in either mode, so the lines being diffed are visible. An end no ref points
  at shows a muted chip of its closest branch instead (`gpui/main~3`, from
  `git name-rev` over local and remote branches): a commit has no branch of
  its own, so exact refs stay the primary label. Then the list of
  commits in place of the message; clicking one goes
  to that commit (in the graph: selects it; in a range diff: opens its diff).
- `enter` or a double click opens the range diff tab, titled `older..newer`,
  reused per repository + both ends. File diff tabs are per range too, named
  `older..newer - file`; revision tabs are shared with the newer commit's.
- Range menu (right-click a highlighted commit): "Open Diff" | "Copy SHA
  Range" (`older^..newer`, what `git diff` / `git log` take). Tag entries are
  single-commit only.

### Changed files menu

Shared by the sidebar and the commit diff's buffer header: open | copy |
reveal.

- Sidebar: "Show in Commit Diff" / "Open File Diff" / "Open Revision" | "Copy
  Path" / "Copy Repository-Relative Path" | "Reveal File in Project".
- Buffer header: the same without "Show in Commit Diff", plus "Fold All" /
  "Unfold All". Its filename click is "Open Revision".
- "Show in Commit Diff" scrolls the commit view to the file. "Open File Diff" opens the
  file vs its parent, whole file, read-only. Its toolbar: previous/next hunk |
  "Show in Commit Diff", one level up (graph → commit → file, each view's
  toolbar leads to the one above). "Open Revision" opens the file at
  that commit at its first change (disabled for binary files).
- From the graph, "Open Revision" / "Open File Diff" build only that file,
  without a commit view.
- "Reveal File in Project" (`workspace::RevealInProjectPanel`) opens the
  project file in Editor mode, or toasts if it no longer exists.
- Both copy the repository-relative path: the header's file is the
  `RepoPath` at that commit (`DiskState::Historic`).

### Commit view

- No header: details are in the sidebar. Toolbar: unified/split, file count,
  +/- | search, previous/next hunk, "Show in Git History" (the commit's own
  repository). Read-only: no staging buttons.
- The search field is always visible, docked in the toolbar, searching as you
  type; `escape` clears, then returns focus.
- Files are built concurrently, the requested file first, and inserted as
  ready; the view scrolls to it without waiting, anchored so files inserted
  above don't move it. Opening from the graph reuses the sidebar's diff.
  Blame opens commits scrolled to the blamed file.

### Revisions

- A read-only tab with the minimap. Go to definition and find references are
  answered from the current project (language servers never see revisions):
  an unchanged line maps to the same spot in the current file, otherwise the
  word is looked up by exact symbol name. Deleted lines get none. Results
  open in Editor mode.
- The commit diff does the same on its new side.
- Rename, Format, Code Actions, Cut and Paste are disabled.

### Git graph

- Toolbar: branch filter and remote button on the left, search on the right.
  File history has only search.
- The remote button matches the git panel's (as a bordered pill), shown only
  on the active repository's graph and hidden mid-rebase. No Refresh button.
- Branch filter: "All Branches" or one branch (accent, with clear),
  session-only; dropped when the branch disappears or a specific commit is
  opened.
- Lanes sit at the Graph column's right edge; the rest shows as many refs as
  fit (checked-out branch first, first ref always shown), then `+N`. Columns
  are fixed, only resizable.
- Commit menu: "Open Diff" | "Copy Short SHA", "Copy Tag" | "Create Tag…" |
  "Delete Tag" (only with one tag). Entries that don't apply are hidden; no
  submenus. Each tag chip's menu has "Copy Ref Name" | "Delete Tag". Delete is
  local and has no prompt.
- Reloads keep the selection by SHA, else select the newest. Commits arriving
  above the newest show an "N new commits" pill. The first scan doesn't
  reload.
- Refresh (`cmd-r`) rescans worktrees and reloads, for changes the watcher
  misses (network mounts). It never fetches.
- Search is always visible ("Find in commits"): `enter` runs git over the whole
  message (case-insensitive, fixed string) or, for 7+ hex characters, a hash
  prefix, then steps through matches; `escape` clears. Matches are
  highlighted in the subject, message and SHA.
