# Git

## Decision

Git support is local-only. There is no notion of a hosting provider (GitHub,
GitLab, …): remote URLs are never parsed into web links, and the `git` crate
makes no HTTP requests.

No git binary is bundled. All git operations use the system `git` found on the
repository's `$PATH`; if none is found, the repository is not opened.

## Behaviour

- `.gitignore`, `.git` files, `commondir`, `MERGE_MSG` and the commit template
  are read only when they are regular files (`Fs::load_regular_file`): a FIFO
  there would block the worktree scanner or the repository's job queue until
  a writer shows up. Files the user opens directly may still be FIFOs.
- Every repository is trusted (there is no restricted mode): git runs with
  the user's own config, so hooks, credential helpers, `core.sshCommand` and
  external diff tools all apply. Only `core.fsmonitor` and
  `log.showSignature` are forced off.
- The git panel offers Trust Directory only when `git rev-parse` fails with
  git's `--add safe.directory` hint (kept in every version and translation).
  Any other failure, or a repository that can't be opened, shows "Failed to
  open the repository" with the error. A failed Trust Directory shows a toast;
  a successful one is picked up by the global git config watcher.
- Remote commands (push/pull/fetch) run with
  `GIT_SSH_COMMAND="ssh -o ControlPersist=no"`, so they never leave an ssh
  master running after the app quits. An existing master is still reused.
  Trade-offs: without one, every remote command pays a full ssh handshake;
  `core.sshCommand`, `GIT_SSH` and an inherited `GIT_SSH_COMMAND` are
  ignored for these commands, so ssh is configured through `~/.ssh/config`.
- Editing git's global config (`~/.gitconfig` or
  `$XDG_CONFIG_HOME/git/config`, `~/.config/git/config` by default) refreshes
  local repositories, as git reads both.
- No permalinks: the editor's Copy/Open Permalink to Line, the file
  Copy/Open File Permalink actions and their menu entries are removed.
- No pull requests: the `git::CreatePullRequest` action is removed, and a
  successful push only shows a toast with "View Log"; PR/MR links in push
  output are not surfaced.
- Commits show no remote links: blame and commit tooltips show no PR number,
  the blame context menu has no "Open Commit Permalink", and the commit view
  and git graph have no "View on <provider>" button. Remote branches in the
  branch picker use a generic server icon.
- The `git_hosting_providers` setting is removed.
- Commit author avatars are removed everywhere (blame gutter, blame and commit
  tooltips, commit view, git graph). Authors are shown by
  name/email only.
- The `git.blame` settings group (`show_avatar`) is removed.
- No inline blame: the cursor-line blame (end of line or status bar), the
  `git.inline_blame` settings, `editor::ToggleGitBlameInline` and the "Inline
  Git Blame" menu toggle are removed. The `editor::BlameHover` cursor popover
  is removed too. The only blame UI is the gutter (`git::Blame`, menu entry
  "Git Blame"). Its context menu: "Copy Short SHA" | "Blame Revision",
  "Blame Previous Revision" (when they apply).
- Commit timestamps (blame/commit tooltips, branch and stash pickers) use
  fixed English formats ("2024-02-24 15:04", "Feb 24, 2024", 24-hour), not the
  macOS locale or Language & Region settings.
- Diff bases for buffers opened together load in one git process. A base
  that fails to load affects only its own buffer: on open that diff fails,
  on reload the buffer keeps its current base.
- The diff base is always HEAD: gutter hunks, file status colours and
  `git::Diff` show working changes. The `git.diff_base` setting, the
  `git::DiffHead`/`git::ToggleDiffBase` actions and the "Diff Against Default
  Branch" editor menu toggle are removed. Branch diffs remain available
  explicitly via `git::DiffBranch` / Compare With Branch.
- The HEAD text behind a file's diff is only syntax-parsed once that diff can
  show deleted lines (the file, or its staged index, differs from HEAD); after
  that it stays parsed. Every open buffer has a HEAD diff (gutter, project
  search results), so unchanged files would otherwise hold a second syntax
  tree each.
- File changes refresh git status for just the changed paths (coalesced to
  their common ancestors), but above 64 paths the whole repository is scanned
  instead: git matches every pathspec against every index entry, so many
  pathspecs cost more than one full scan on large repositories.
- There are no `git` settings; the former defaults are hardcoded: git status
  and diffs always on; gutter hunks in tracked files, recalculated without
  debounce; unstaged hunks filled, staged hollow; stage/restore hunk buttons
  shown; git panel paths show the file name first; the branch picker shows
  commit authors; file diffs open showing the full file; linked worktrees are
  created under `<repo parent>/worktrees/<repo name>/`.

## Active folder and repository

- The project has one active folder (a visible worktree) and an optional
  active repository: the innermost repository containing the folder, or a
  repository nested inside it that was picked explicitly. Picking a repository
  also makes its folder active. Both are session-only.
- The window header's project menu is the only switcher (no repository picker
  in the git panel or Git History); `git::SelectRepo` and
  `title_bar::ToggleProjectMenu` open it. It lists every open folder, each
  followed by the repositories nested in it (submodules, vendored repositories)
  as indented rows, with branch, a dot when it has changes, and a check on the
  active row; then recent projects. Nested rows can't be removed. The menu's
  folder section shows whenever there is more than one row.
- A folder outside any repository can be picked: the header then shows only
  its name (no worktree / branch, no Git History button in the mode switch) and the
  git panel only says there is no repository (no `git init` from the app: it
  is done from a terminal).
- Two folders in one repository are separate rows; the check follows the one
  picked. With a nested repository active the header reads
  `folder/path/to/repo`.
- Focusing a file makes its folder and innermost repository active (none for
  a file outside any repository).
- When the active repository is removed, the active folder's own repository
  takes over (or none); when the active folder is removed, any remaining
  repository does.

## Git panel

- The panel never names the repository or branch: the window header right
  above does. The row above the commit card only holds the remote button
  (Fetch / Push / Pull / Publish), and is left out without one.
- There is one Pull: `git pull --rebase --autostash`. No merge pull, so local
  commits never produce merge commits, and uncommitted changes don't block
  the pull.
  - Dirty buffers that have a file are saved first (autostash rewrites files
    on disk); cancelling a save cancels the pull. Untitled buffers are left
    alone.
  - Git owns the stash, so a rebase that stops on conflicts keeps the
    uncommitted changes until `rebase --continue` / `--abort` reapplies them.
    The stop is reported as an error with git's own hint.
  - While a rebase is stopped on conflicts (git's `rebase-merge` /
    `rebase-apply` state directory exists; `REBASE_HEAD` can go stale) the remote
    button row shows "Rebase in progress" with Abort and Continue
    (`git::RebaseAbort` / `git::RebaseContinue`) instead. Continue is disabled
    until every conflict is staged; both save dirty buffers first.
  - Actions that don't apply mid-rebase are disabled rather than left to
    fail or confuse: commit / amend, uncommit, fetch / pull / push and the
    stash entries. Staging, restoring and resolving stay available. Branch
    switching is not gated.
  - When the reapplied changes conflict with what was pulled, the pull still
    succeeds: the toast says the changes are still in the stash, to be dropped
    after resolving.
  - Trade-off: staged changes come back unstaged, and local merge commits are
    linearised.

- The remote button's dropdown has four entries, in both places: Fetch, Pull,
  then, under a separator, Push and Push with Tags. Fetch always fetches every
  remote. There is no Fetch From, Push To or Force Push (no `git::FetchFrom`,
  `git::PushTo`, `git::ForcePush`): rare enough to be done from a terminal.
- Push never sends tags; "Push with Tags" (`git::PushWithTags`) pushes the branch and every local tag the remote lacks
  (`git push --tags`; `--follow-tags` would skip the lightweight tags Create
  Tag makes). Trade-off: a tag moved after it was pushed is rejected by the
  remote (the branch still goes through, git's error is shown); the remote's
  tag has to be replaced from a terminal.

- Pull and Push never ask which remote: they use the branch's configured one,
  else the repository's only one, else `origin` (git's own default, so
  Publish works in a fork with an `upstream` remote). A branch without one in
  a repository with several remotes and no `origin` gets an error toast (set
  it once from a terminal, e.g. `git push -u <remote> <branch>`). There is no
  remote picker.
- A git error toast says why it failed, not only that it did: "git push
  failed: <reason>", where the reason is git's first `fatal:` / `error:` line,
  else the error's first line, cut at 90 characters (the toast is one line).
  "View Log" is offered only when the error holds more than the toast shows;
  otherwise the toast has a dismiss button. Reason: a failure is often a
  normal, lasting state (several remotes and none set), not a glitch.

- The panel shows only changes: no tab bar, no "Changes" title and no History
  tab. Commit history lives in Git History mode only.
- The commit message editor is a floating card like the editor panes:
  `editor_background`, `CARD_RADIUS` corners, spanning the dock's full width
  (no extra inset), so its gaps to the window edge and to the center cards are
  the same `CARD_GAP` as between any two cards. The branch row and commit
  text then share one left edge. No divider lines above or below: the branch
  row, last-commit row and title-length warning sit directly on the
  chrome-coloured panel. The card stays a card when collapsed (just the commit
  button row) or filling the panel.
- There is no commit modal: the commit editor lives only in the panel, with a
  single top-right button that toggles filling the panel. While filled, the
  button stays visible in the accent colour (like the pane zoom toggle) so the
  expanded state is obvious. `git::Commit` /
  `git::Amend` from outside the editor open the panel and focus its commit
  editor (amend loads the last commit message) instead of opening a modal.
- Not configurable: docked left only (360px default width), always has a
  status bar button, shows status icons (labels keep the default colour),
  folder icons in tree view, per-file and total diff stats, and no commit
  title length warning. Clicking an entry opens the project diff;
  secondary-click opens the single-file diff. The commit editor starts
  expanded. Untracked files are not folded in the project diff.
- Tree/flat view is session-wide state shared by every git panel and project
  diff, not persisted; each launch starts in tree view. The panel header has
  only a tree/flat toggle (same as the commit history's changed files). The
  flat view is always sorted by path; there is no sort option.
- Changes are one list with no sections or group-by option: the tree view is
  the changed part of the repository's file tree, and the project diff
  follows the same order. Conflicted and untracked files are told apart by
  their status icon only. With nothing staged the commit button reads
  "Commit Tracked", the only hint that untracked files are left out.
- A resolved (fully staged) conflict can't be unstaged from its checkbox, and
  unstaging a folder skips them; `git::UnstageFile` is the escape hatch.
- There are no staged-only or unstaged-only views: no Staged / Unstaged
  lists, no `git::ViewStagedChanges` / `git::ViewUnstagedChanges`, no
  per-section stage actions. Every diff of uncommitted work (project diff,
  single-file diff, gutter) compares the working tree with HEAD. Staging
  itself stays (checkboxes, hunk buttons): it selects what a commit takes and
  marks conflicts resolved. Trade-off: after staging a file and editing it
  again, the staged snapshot can't be inspected in the app.
- Per-file diff stats are working tree vs HEAD only (one `git diff --numstat`
  per status refresh). The index text is loaded only to track which hunks are
  staged; it is never shown, so it is not syntax-parsed.
- Removing untracked files uses "Delete" wording everywhere (menu items,
  prompts, errors, `git::DeleteUntrackedFiles`), matching the project panel,
  even though files are moved to the system trash. Never say "Trash".

## Git History mode

Commit history is kept apart from editing: the window is either in Workspace
mode (docks, editor panes) or in Git History mode, which shows only
one pane holding the git graph and commit tabs. Commit buffers are read-only
blobs with no language server, so they are not mixed into editor panes.

- An icon-only, segmented "Editor" / "Git History" switch at the end of the
  window header, after Go Back / Go Forward, switches modes (`ui-layout.md`).
  It is shown whenever the project is in a git repository. "Git
  History" (`mode::GitHistory`) follows the active repository (the folder picked
  in the window header): it returns to the active history tab if that tab belongs
  to the active repository, otherwise it opens (or reuses) that repository's
  graph. A tab belongs to its graph's repository, or to the repository of the
  commit in its sidebar. Mode-switching actions live in the `mode`
  namespace (`mode::Editor`, `mode::GitHistory`), one per mode.
- While Git History is shown, picking another folder (changing the active
  repository) applies the same rule, so the history switches to that
  repository's graph; tabs of other repositories stay open. Picking a folder
  or repository from the header menu while Git History is shown always brings
  its repository graph to the front (`git_graph::Open`), even when it is
  already the active one, so re-picking the current folder leaves a commit tab
  or another repository's graph. The active tab has no fill: it shows full-contrast text and an
  accent-coloured icon, while inactive tabs are muted. Both show the ghost
  hover background, so the filled pill no longer pulls focus from the content.
- Git History mode hides the docks, editor panes and the status bar (it
  offers too little there to be worth the space). There is no Git Graph button;
  picking a folder in the window header returns to its graph (below). The history area is
  its own pane group, apart from the editor panes: normal panes (folder tabs,
  card, the same toolbar items as editor panes) that split like editor panes:
  dragging a tab to a pane edge, `pane::Split*`, and "open to the side"
  (Option-click on a preview button) all split within the history group and
  stay in Git History mode. As in Editor mode, splitting for "open to the
  side" neither activates nor focuses the new pane: focus stays where it was,
  and the focused pane is always the active one. Preview actions from the keyboard target the
  history tab when Git History is shown.
  Its tab bars have, on the focused pane, Zoom
  (back/forward is the window header's, shared with Editor mode); there is no New… menu, since files and terminals belong
  to Editor mode. Zoom shows only that pane, without the commit sidebar
  (as zooming hides docks, other panes and the status bar in Editor mode). Every history tab is read-only, so the tab context menu
  leaves out "Close Multibuffers". History tabs and
  splits are not restored after a restart, but survive switching modes.
- The graph and commit views open in the active history pane (the last
  focused one); reopening a graph or commit that is already open activates
  its tab in whichever pane holds it. An emptied history pane closes
  unless it is the last one.
- The graph and every commit view open only in a history pane: the graph
  from `git_graph::Open` / File History, commits from the graph, blame, commit
  tooltips, the stash picker and the git panel. Opening one switches to Git
  History mode. A new repository-wide graph is always the first tab of its pane.
- Git History always holds the repository graph: whatever opens a history tab
  (File History, a commit, a revision) also opens its repository's graph as
  the first tab of that pane, behind it, unless that graph is already open, so
  closing the tab lands on the graph instead of leaving the mode.
  The repository-wide graph tab is permanent (`Item::is_permanent`): it has no
  close button, no Pin/Unpin entries, and every close path (Close, Close All,
  middle click, max tabs) skips it, so Git History mode is left through the
  window header switch. File history graphs close as usual.
- "Open Revision" (the buffer header's filename click and first menu entry,
  "Open File" elsewhere) on a
  commit diff excerpt opens that revision as a read-only tab in the active
  history pane, since it can't use workspace features. Buffers that are
  project files still open in the editor. It shows the minimap like any editor: "active editor"
  means the active item of the pane shown in the current mode (the active
  history pane in Git History mode), not the last active editor pane.
- Revisions get go to definition (cmd+hover underline, cmd+click, shift for
  the type) and find references from the project's language servers, answered
  for the file as it is now: language servers only know the current project,
  so revisions are never sent to them. When the line is unchanged between the
  revision and the current file, the request goes to the same spot in the
  current file. Otherwise the word is looked up by exact name in the project's
  symbols, preferring the revision's own file when it defines it; references
  then come from that definition, only when the name matches exactly one. A
  name that no longer exists gets no result. Results are current project
  files, so opening one switches to Editor mode. The commit diff does the
  same on its new side (added and unchanged lines); a commit's diff and its
  revision tabs share the current files they keep open. Deleted lines, and the
  old side of a split diff, get none: in any diff, a deleted line's text isn't
  in the buffer, so definitions and references are never asked for there.
- A revision tab takes the provider of the view it is opened from (commit
  view, file diff, or the graph's own): an editor opening a file outside the
  project from its excerpts (diff header, gutter line number) hands its own
  semantics provider to the tab, the split's left side handing the right
  side's. Nothing watches the workspace for tabs to adopt.
- A revision's right-click menu disables, as in any read-only editor, Rename,
  Format, Code Actions, Cut and Paste.
- Focusing a dock panel or an editor pane (opening a file, Reveal File in Project
  from a commit, File Finder, …) switches back to Editor mode.
- Revision and file diff tabs have no sidebar: the changed files tree
  navigates the commit, so it belongs to the commit view and the graph only.
  Opening one file is drilling into it; other files are reached by going back
  to the commit tab. The history panes take the full width while such a tab is
  active, and closing the commit tab frees the commit's whole diff.
- The commit details panel (author, refs, email, SHA, message, changed files)
  is a flat, resizable sidebar on the left, like the project panel, with the
  history tabs to its right. Its width is shared by every history tab. It
  shows the active tab's commit: the graph's selected commit or the commit
  view's commit. It has no close button; the graph selects the newest commit
  whenever it has commits and nothing selected, whether they were already
  loaded (graph reopened) or arrive later (unless a specific commit is being
  selected, e.g. "Show in Git History"), so the sidebar is always shown except
  for an empty history. One rule (`select_newest_if_unselected`) serves both.
- Its changed files rows match the git panel's (row height, padding, tree
  indent and guides, icon gap, default-size labels), sharing the git panel's
  constants, so the list reads the same in Editor and Git History mode.
  The rows are built when the files, view mode or expanded folders change,
  not per render or key press.
- The sidebar takes keyboard focus like the project panel and the git panel's
  changes list (key context `CommitDetails`), with one selected row (file or
  folder), outlined while focused. Focusing it with nothing selected selects
  the first row (opening nothing), so its keys always have a target:
  - `cmd-b` (`workspace::CycleLeftDock`, the left dock's key, since the
    sidebar sits where the left dock is) moves focus between the history tab
    and the sidebar; `escape` / `tab` in the sidebar go back to the tab. The
    workspace only owns the sidebar's container, so it lands on the first tab
    stop inside it (the side card's own focus handle).
  - `up` / `down` / `cmd-up` / `cmd-down` move the selection; in a commit
    view the diff follows (as the git panel moves the uncommitted diff; a
    file still being built is scrolled to once ready, if still selected), in
    the graph nothing opens. `left` /
    `right` collapse / expand as in the git panel. `enter` (`menu::Confirm`)
    is "Open Diff" (toggles a folder) and `cmd-enter`
    (`menu::SecondaryConfirm`) is "Open File Diff", the git panel's keys for
    the same entries; both focus the opened tab, and the context menu shows
    them.
  - A click selects and opens but keeps focus in the sidebar, as in the git
    panel, so the menu's shortcuts (Copy Path, Copy Relative Path, Reveal
    File in Project) act on the clicked file. From the graph the focus moves
    to the opened commit view's sidebar. Closing the context menu returns
    focus to the list.
- In a file history graph (Open File History), the sidebar reveals
  that file in each selected commit's changed files (folders expanded, row
  highlighted, scrolled into view once the files load). Opening a commit from
  it opens the commit view at that file.

## Commit view

- The diff card has no header of its own; commit details are in the history
  sidebar. The toolbar row follows the diff views' shared layout
  (`editor.md`): what the diff shows on the left (unified/split, file count,
  +/- line counts), what can be done on the right: the search field,
  previous / next hunk, then "Show in Git History". Staging buttons are left
  out: the diff is read-only. Hunk navigation stays, since stepping between
  hunks is reading.
- The search field is always visible, like the graph's (history is for
  reading): the buffer search pill docked in the toolbar row instead of
  floating (`editor.md`), searching as you type. `cmd-f` focuses it;
  `escape` clears the query and its highlights, and on an empty field hands
  focus back to the diff. The stash diff does the same.
- "Show in Git History" opens the graph of the commit's own repository, not
  the active one, so it works in multi-root projects.
- Clicking a changed file in the sidebar scrolls the diff to it, bringing the
  commit view's tab and pane to the front; focus stays in the sidebar. In the graph,
  it opens the whole commit view and scrolls to that file; there is no "View
  Commit" button, since clicking a file is the way in.
- Opening from the graph reuses the diff the sidebar already loaded instead of
  reading the commit from git again. The commit view builds files
  concurrently, the clicked file first, and inserts each one as soon as it is
  ready, so it scrolls to the clicked file without waiting for the rest of the
  commit. The scroll puts the file's header at the top and is anchored inside
  that file, so files inserted above it while loading don't move it out of view.
  In split style it anchors on the side with no spacer above the file (the old
  side when lines are deleted at its start, e.g. a deleted file), because a
  spacer's height changes once soft wrap settles. The diff shows once the first
  file is inserted, even if that file has no new text (a deleted file).
- Opening a commit from blame (gutter click, the blame tooltip's SHA button,
  "Open Git Blame Commit") scrolls to the blamed file the same way.
- The commit message keeps its line breaks (soft breaks render as hard
  breaks), since commit bodies are hard-wrapped.

## Changed files context menu

Right-clicking a changed file in the commit details sidebar (graph or commit
view) and the commit diff's buffer header menu ("⋮" or right click) share one
layout, grouped like the git panel's file menu: open entries, copy entries,
then reveal.

- Sidebar: "Open Diff" / "Open File Diff" / "Open Revision" | "Copy Path" /
  "Copy Relative Path" | "Reveal File in Project". Clicking a file is "Open
  Diff" (as the git panel's click).
- Buffer header: "Open File Diff" / "Open Revision" | "Copy Path" / "Copy
  Relative Path" | "Reveal File in Project" | "Fold All" / "Unfold All". "Open
  Diff" is left out: the header is already in it. Its filename click is "Open
  Revision".
- "Open Diff": the commit view scrolled to that file (from the graph it opens
  the commit view first).
- "Open Revision": opens the file's revision tab at that commit, at its
  first change (the first hunk's start, not the excerpt's context above it),
  the same from the graph and the commit view. A gutter line click opens it
  at the clicked line.
- The commit view's sidebar lists every file before its diff is built. "Open
  Revision" / "Open File Diff" on a file not built yet builds that file alone,
  as the graph does, rather than waiting or doing nothing.
- From the graph, "Open Revision" and "Open File Diff" open only that one tab,
  with no commit view: only that file is built, from the commit's diff the
  sidebar already loaded. A revision opened this way gets its own go to
  definition provider. The file diff's line counts are computed only when a
  file diff opens.
- A commit never changes, so one commit view tab is kept per commit (same
  repository, stash entry and file filter) and every open reuses it: nothing
  is read from git again. "Load Full Snapshot" past a shallow boundary is the
  exception: it builds a new view, which takes the old tab's place.
- A file's revision or file diff tab is focused rather than duplicated, found
  by repository + commit + path (the revision's file records all three), so
  it is reused whichever commit view or graph opened it, and the existing tab
  is checked before anything is built. Blame at a revision is deduped the
  same way, kept apart from plain revision tabs. The editor's own open path
  (the diff header's filename click) matches tabs the same way through
  `File::is_same_file`, since each commit view builds its own buffers and
  that path otherwise only reuses a tab showing the very same buffer; in Git
  History mode it looks through every history pane, not just the active one.
- Reusing a tab in another history pane reveals that pane as Back / Forward
  do: a zoomed history pane that would hide it is unzoomed, a zoomed pane
  holding it stays zoomed.
- Ownership: a commit view lives as long as its tab; revision and file diff
  tabs don't keep it alive.
- A history tab's repository (kept when switching back into Git History) is
  the graph's, the commit view's, the file diff's, or for a revision (and its
  preview) the one recorded on the revision's file.
- Tabs are opened and activated with neither the commit view nor the
  workspace being updated (both are read to do so): the sidebar's events and
  the open request run at that level, rather than deferring the tab work
  from inside an update.
- "Open Revision" is disabled for a binary file: it has no text to show.
- "Open File Diff": opens the file at that commit as a single-file diff
  against its parent, showing the whole file (the same view as the git
  panel's "Open File Diff", toggle "Show Changes Only" included), as a tab in
  the history pane. It reuses the commit view's buffer and diff, is
  read-only with no staging toolbar, and reopening it focuses the existing
  tab.
- "Copy Relative Path" is relative to the repository in the sidebar (as in
  the git panel) and to the worktree in the header (as in any editor); they
  differ only for a repository nested inside a worktree.
- "Reveal File in Project": opens the file from the project in Editor mode
  (the project panel follows the active file). If the path is no longer a
  file in the project (moved or deleted since the commit), a toast says so
  instead. It is `workspace::RevealInProjectPanel` (cmd-shift-e), the same
  action as the editor's "Reveal In Project Panel": in the commit diff it acts
  on the cursor's file, on either side of a split diff. It replaces the header's "Reveal In Project Panel" and
  "Open in Terminal", which act on the project file, not the revision.
- Both menus name the same actions (`CopyPath`, `CopyRelativePath`,
  `RevealInProjectPanel`), so a key hint shows wherever that binding applies.
  In the sidebar they act on the selected row.
- Changed file rows have no hover tooltip, so it doesn't compete with the
  menu.

## Git graph

- A toolbar row sits above the graph (the commit sidebar only describes the
  selected commit, so controls that change what the graph shows live here):
  the branch filter on the left (it scopes the graph under it), then the
  remote button; the search field on the right. It uses the pane
  toolbar metrics (`ui-layout.md`) and, like pane toolbars, has no bottom
  line: the column headers' line under it is the only rule. A file history has
  neither the branch filter nor the remote button, so its toolbar row holds
  just the search field.
- The remote button does what the git panel's does (Fetch / Push / Pull /
  Publish by how the branch stands against its upstream, the same dropdown,
  actions and toasts), so history never needs a trip to Editor mode to sync.
  Here it is a bordered pill like the branch filter next to it, same height
  and text size, holding the action and the dropdown chevron with no divider;
  the panel's compact filled split button would read as a different toolbar.
  Each half highlights on its own on hover (filling its half of the pill), which
  tells the two targets apart where the branch filter highlights as one. The
  dropdown is aligned to the pill's right edge. It
  acts on the active repository, so it is shown only on that repository's
  graph, and like the panel's it is hidden mid-rebase. Its actions are
  dispatched from the graph (focusing the panel would leave Git History
  mode). There is no Refresh button (`cmd-r` still refreshes). The graph
  repaints the button when a remote operation starts or ends (the panel's
  `RemoteOperationChanged` event) or the active repository changes, not on
  every panel repaint; a history tab restored before the panels load
  subscribes on the workspace's `PanelAdded`.
- Branch filter (repository graph only, not file history): "All Branches" by
  default; it opens the branch picker in select mode (local and remote
  branches, "Select a branch…") and limits the graph to that branch's history
  (`LogSource::Branch` with the full ref). It is a bordered pill like the
  search field (a bare button's label read as a second header, misaligned
  over "Graph"). While filtered it shows the branch name in the accent colour
  with a clear button inside the pill. The tab
  stays the same permanent repository graph; search follows the filter. The
  filter is session-only, is dropped when its branch disappears, and is
  cleared when opening the graph at a specific commit (e.g. "Show in Git
  History"), since that commit may not be on the branch.
- The Graph column puts the lanes on its right edge (at their content width)
  and gives the rest to the ref labels, so refs get the space; without any
  refs the lanes take the whole column. A column narrower than its lanes
  clips the outer lanes and keeps `REF_LABEL_MIN_WIDTH` for the refs. A
  commit shows as many of its refs as fit (the checked-out branch first, the rest in order), then a `+N` badge
  whose tooltip lists only the hidden ones. It has no menu: a wider column shows more refs, and the
  details sidebar's ref chips have each ref's menu. A long ref is
  never skipped to show shorter ones after it; the first ref always shows,
  truncated if needed. Chips are measured at their natural width in device
  pixels, and the fit uses the width the row was laid out at
  (`gpui::container_query`), so a resize refits in the same frame.
- The columns are fixed: all always show (the header has no menu to hide
  them), only their widths change.
- Right-clicking a commit: "Open Diff" | "Copy Short SHA" (the full one is in
  the commit details sidebar), "Copy Tag" (only with tags; "Copy Tag…" opens a
  picker when the commit has several) | "Create Tag…" | "Delete Tag" (only with
  exactly one tag). Groups go open, copy, change, then delete alone at the
  bottom, since it has no prompt; entries that don't apply are hidden, not
  disabled. Menus are flat (no submenus): with several tags, each tag chip's
  menu ("Copy Ref Name" | "Delete Tag") deletes its own.
  Delete Tag removes the local tag only, without a prompt (a toast confirms;
  the tag can be created again), so a tag is moved by deleting it and
  creating it on another commit.
- Reloads (refs, HEAD, tags or stash changed, filter changed, Refresh) keep
  the selected commit by sha, not by row, since new commits shift the rows;
  the details sidebar stays up meanwhile. When it is gone (e.g. not on the
  filtered branch) the newest commit is selected. This holds whether the
  commits are read from git or taken from the repository's cache (switching
  back to a source loaded before sends no load events), so a reload never
  leaves Git History without a selection or sidebar.
- When an automatic reload or Refresh brings in commits above the previous
  newest one, an "N new commits" pill floats over the top of the list; it
  selects the newest commit and goes away when clicked or when a new commit
  is selected.
- The repository's first scan does not reload the graph or drop cached
  commits (it would slow the first load); every head, branch or stash change
  after it does, including a fetch that is the first thing done after opening.
- Refresh (`git_graph::Refresh`, `cmd-r` in the graph) is for changes the
  file watcher misses, e.g. a repository on a network or VM-shared mount
  changed from another machine. It rescans the worktrees (like
  `workspace::ReloadProjectFiles`), then drops the cached commits and reloads
  them. It is local only: fetching is the remote button's job, so on such a
  mount a fetch may need a Refresh after it to show.
- The search field is always visible (history is for reading, so search is
  never a mode to enter): the find-in-file pill's shape, width, text and
  controls (`editor.md`), docked at the right of the toolbar row with a quiet
  border instead of floating, so it and the commit view's pill look the same.
  Idle it shows only the placeholder, "Find in commits" ("Find" like every
  `cmd-f` field that steps through matches in view, plus what it matches;
  "Search" is for fields that build a result list); the match count
  and previous / next appear while there are matches, and a query with no
  match turns red. There is no case toggle: search ignores case.
  - `cmd-f` focuses the field and selects the query. `enter` searches a new
    query (git runs over the whole history, so not as you type) and steps to
    the next match of the one already searched; `shift-enter` steps back.
  - `escape` clears the query, and with it the matches and highlights; on an
    empty field it hands focus back to the graph. Deleting the query by hand
    clears them too. The graph, not the field, takes focus when the tab does.
- Search matches the whole commit message, ignoring case (`git log --grep
  --fixed-strings --regexp-ignore-case`) or, for a 7+ character hex query, a commit hash prefix. Every place that
  shows the matched text highlights it: the subject column, the detail panel's
  commit message (all occurrences) and, for hash queries, the SHA column.
