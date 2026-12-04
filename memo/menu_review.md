# Context menu review

## Principles

- Lead with the task people came to that surface for: Go to Definition in the editor, New File in the project tree, Close on a tab, Stage All on the changes dropdown. For most targets that is the open group.
- Then group related commands: open → copy → change → lose work, one separator per group.
- Commands that can lose work go last; one without a prompt sits alone behind a separator.
- Same words for the same effect, different words for different effects (Discard vs Restore vs Delete, Show in … vs Open …).
- Hide an entry that never applies to that kind of target; disable one that applies but can't run right now (e.g. Cut in a read-only editor).
- Object names in labels are quoted, no colon: `Copy Tag "2.24.0"`.

Applied to the Git Graph commit and ref chip menus (see `spec/git.md`).

## Shared rules

- **Change verbs**: Discard Changes = modified file back to HEAD; Restore File = bring back a deleted file; Delete File = remove an untracked file. Same in the Git panel and the project panel.
- **Diff verbs**: "Show in Project Diff" / "Show in Commit Diff" scroll an existing multi-file view to the file (never plural). "Open File Diff(s)" opens one tab per file.
- **Ignore eligibility** (both panels): a file gets Add to .gitignore / .git/info/exclude only when every selected file is untracked. Not `is_created()`: that also matches staged additions. A directory in a repo always gets it, since it covers future untracked children.
- **Relative paths**: git surfaces (Git panel, History sidebar, commit diff header) copy the repository-relative path and say so: "Copy Repository-Relative Path". Project panel and editor keep "Copy Relative Path" (worktree-relative). Today the History sidebar and the commit header disagree on the same file.

## Proposed redesign

`|` is a separator, `(disabled)` greys out, `[when …]` shows only in that case. Entries marked `*` moved, were renamed, or are new.

### 1. Git panel file menu

`crates/git_ui/src/git_panel/render.rs`, `build_context_menu`.

Before: Stage | Discard/Delete | Copy | .gitignore | Open Diff/File Diff/File | File History.

Modified file:

```
* Show in Project Diff
* Open File Diff
* Open File
* Open File History
  ─
  Stage File
  ─
  Copy Path
* Copy Repository-Relative Path
  ─
* Discard Changes
```

Untracked file:

```
* Show in Project Diff
* Open File Diff
* Open File
  ─
  Stage File
  ─
  Copy Path
* Copy Repository-Relative Path
  ─
  Add to .gitignore
  Add to .git/info/exclude
  ─
* Delete File
```

- Deleted file: last entry is Restore File (already so).
- Several files: "Show in Project Diff" stays singular (it lands on one row); "Open File Diffs" / "Open Files" / "Discard Changes to N Files".
- Directory: no Open group, so Stage Folder comes first; Ignore always shown.
- The panel's "Open Diff" button opens the whole project diff, not a file, so it keeps its label; its tooltip reads "Open Project Diff".

### 2. Git panel changes menu

`git_panel_context_menu`, same file. Also the Stage All / Unstage All split-button dropdown, so Stage All stays first.

```
  Stage All
  Unstage All
  ─
  Stash All
  Stash Tracked
  Stash Pop
  View Stash
  ─
* Discard Changes to Staged Files
  Delete Untracked Files
```

- Drop "Restore All Changes": same `RestoreTrackedFiles` as the discard entry.
- Rename "Discard Tracked Changes": it only targets tracked files with staged changes. The prompt says it restores whole files from HEAD, unstaged edits included.
- Remove `include_copy_paths`: it is never true at any caller.

### 3. Project panel

`crates/project_panel/src/project_panel.rs`, `deploy_context_menu`.

Before: New | Reveal/Open | Find/Fold | Compare | Cut/Copy/Duplicate/Paste/Undo/Redo | Copy Path | Restore/.gitignore/History | Rename/Delete | Add Folders/Remove | Expand/Collapse.

Folder (not root):

```
  New File
  New Folder
* Find in Folder…
* Open in Terminal
  ─
  Reveal in Finder
  Open in Default App
  [when previewable] Open Preview
* [when has history] Open File History
  ─
  [when marked] Compare Marked Files
  ─
  Cut
  Copy
  Paste (disabled when nothing to paste)
  ─
* Rename
  Duplicate
  ─
  Copy Path
  Copy Relative Path
  ─
  [when git repo] Add to .gitignore
  [when git repo] Add to .git/info/exclude
  ─
  [when foldable] Fold / Unfold Directory
* Expand All
* Collapse All
  ─
  Undo (disabled when nothing to undo)
  Redo (disabled when nothing to redo)
  ─
  Delete
```

File: no Find in Folder… / Expand / Collapse / Fold; Ignore follows the shared rule (untracked only); the last group is

```
* [when modified] Discard Changes
  Delete
```

Root folder differences:

```
  New File
  New Folder
  Find in Folder…
  Open in Terminal
* Add Folders to Project…
  …same groups, no Delete (Expand All / Collapse All act on all entries)…
  ─
* Remove Folder from Project
```

- Rename pairs with Duplicate; Cut / Copy / Paste are consecutive.
- "Restore File" → "Discard Changes": it already prompts "Discard changes to …?". Deleted files aren't in the tree, so Restore File never applies here.
- "Remove Folder from Project" (VS Code: "Remove Folder from Workspace"): the files stay on disk, so no prompt and not grouped with Delete; it is last only because nothing else on a root loses anything.
- Undo / Redo sit just above Delete, the thing they mostly undo. (Open question: keep them up with Cut/Copy/Paste instead.)
- Library menu: same order, ending with `─ Remove Library`.

### 4. Terminal

`crates/terminal_view/src/terminal_view.rs`, `deploy_context_menu`.

```
* Copy (disabled when nothing copyable)
  Paste
  Paste Text
  Select All
  ─
* New Terminal
  ─
* Clear Terminal
  ─
  Close Terminal Tab
```

- Right-click without a selection selects the word under the pointer; keep that. Copy is enabled when the resulting `selection_text` is non-empty. The current `has_selection` is true whenever there was no prior selection, so it must be computed after the word select, not passed through as is.
- Clear wipes the scrollback without a prompt, so it gets its own group.

### 5. Blame gutter

`crates/git_ui/src/blame_ui.rs`, `deploy_blame_entry_context_menu`.

```
* Blame Revision
* Blame Previous Revision
  ─
  Copy Short SHA
```

- The rename to "Copy Short SHA" is already done (66b5ef78).

### 6. Changed files menus (History sidebar, commit diff header)

`spec/git.md` "Changed files". Only labels change:

```
* Show in Commit Diff        (sidebar only)
  Open File Diff
  Open Revision
  ─
  Copy Path
* Copy Repository-Relative Path
  ─
  Reveal File in Project
```

- The header switches from worktree-relative to repository-relative, matching the sidebar.

## Kept as exceptions

- Tab menu: Close entries first. Closing is its main purpose and dirty items prompt (VS Code does the same).

## Already fine

Multibuffer file header, editor right-click, outline panel, markdown preview, LSP button, remote split button, branch filter, LSP log dropdowns.
