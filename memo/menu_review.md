# Context menu review

## Principles

- Order groups: open → copy → change → destructive, one separator per group.
- Destructive items go last; one without a prompt sits alone behind a separator.
- Hide an entry that never applies to that kind of target; disable one that applies but can't run right now (e.g. Cut in a read-only editor).
- Object names in labels are quoted, no colon: `Copy Tag "2.24.0"`.

Applied to the Git Graph commit and ref chip menus (see `spec/git.md`).

## To fix

1. Git panel file menu (`crates/git_ui/src/git_panel/render.rs`, the entry menu): today Stage | Discard/Delete | Copy | .gitignore | Open Diff/File Diff/File | File History. Open is last and Discard second. Target: Open (incl. File History) | Stage | Copy | .gitignore | Discard/Delete.
2. Git panel changes menu (`git_panel_context_menu`, same file): "Restore All Changes" (top group) and "Discard Tracked Changes" (bottom) dispatch the same `RestoreTrackedFiles`; drop the top one. `include_copy_paths` is never true at any caller: remove it.
3. Project panel (`crates/project_panel/src/project_panel.rs`): Rename/Delete, then "Remove from Project" (no prompt), then Expand/Collapse All after them. Move Expand/Collapse All up next to Fold/Unfold so destructive entries are last.
4. Terminal (`crates/terminal_view/src/terminal_view.rs`): "Clear" (wipes scrollback, no prompt) is inside Copy/Paste/Select All. Give it its own group before Close Terminal Tab.
5. Blame gutter (`crates/git_ui/src/blame_ui.rs`): "Copy Commit SHA" comes before Blame Revision / Blame Previous Revision; put the blame (open-like) entries first. It copies the full SHA, so rename to "Copy SHA" to pair with the graph's "Copy Short SHA".

## Kept as exceptions

- Tab menu: Close entries first. Closing is its main purpose and dirty items prompt (VS Code does the same).
- Project panel: New File / New Folder first, the file-tree convention.

## Already fine

Changed files menus, multibuffer file header, editor right-click, outline panel, markdown preview, LSP button, remote split button, branch filter, LSP log dropdowns.
