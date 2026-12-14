use std::collections::BTreeSet;
use std::collections::HashSet;
use std::sync::Arc;

use exception::Exception;
use fs::IoException;
use gpui::Context;
use gpui::CursorStyle;
use gpui::Entity;
use gpui::Modifiers;
use gpui::Task;
use gpui::Window;
use path::rel_path::RelPath;
use path::rel_path::RelPathBuf;
use project::ProjectPath;
use rustc_hash::FxHashMap;
use workspace::DraggedSelection;
use workspace::SelectedEntry;
use workspace::notifications::NotifyResultExt as _;
use worktree::CreatedEntry;
use worktree::Entry;
use worktree::ProjectEntryId;
use worktree::Worktree;

use super::FoldedDirectoryDragTarget;
use super::ProjectPanel;
use super::explain_move_error;
use crate::undo::Change;
use crate::undo::project_path_display;

impl ProjectPanel {
    fn move_worktree_root(&self, entry_to_move: ProjectEntryId, destination: ProjectEntryId, cx: &mut Context<Self>) {
        self.project.update(cx, |project, cx| {
            let Some(worktree_to_move) = project.worktree_for_entry(entry_to_move, cx) else {
                return;
            };
            let Some(destination_worktree) = project.worktree_for_entry(destination, cx) else {
                return;
            };

            let worktree_id = worktree_to_move.read(cx).id();
            let destination_id = destination_worktree.read(cx).id();

            if let Err(error) = project.move_worktree(worktree_id, destination_id, cx) {
                log::error!("{error:#}");
            }
        });
    }

    fn move_worktree_entry(
        &mut self,
        entry_to_move: ProjectEntryId,
        destination_entry: ProjectEntryId,
        destination_is_file: bool,
        cx: &mut Context<Self>,
    ) -> Option<(ProjectPath, Task<Result<CreatedEntry, IoException>>)> {
        if entry_to_move == destination_entry {
            return None;
        }

        let (destination_worktree, rename) = self.project.update(cx, |project, cx| {
            let Some(source_path) = project.path_for_entry(entry_to_move, cx) else {
                return (None, None);
            };
            let Some(destination_path) = project.path_for_entry(destination_entry, cx) else {
                return (None, None);
            };
            let destination_worktree_id = destination_path.worktree_id;

            let destination_dir = if destination_is_file {
                destination_path.path.parent().unwrap_or(RelPath::empty())
            } else {
                destination_path.path.as_ref()
            };

            let Some(source_name) = source_path.path.file_name() else {
                return (None, None);
            };
            let Ok(source_name) = RelPath::from_unix_str(source_name) else {
                return (None, None);
            };

            let mut new_path = destination_dir.to_rel_path_buf();
            new_path.push(source_name);

            let new_project_path: ProjectPath = (destination_worktree_id, new_path).into();
            let rename = (new_project_path.path.as_ref() != source_path.path.as_ref()).then(|| {
                let task = project.rename_entry(entry_to_move, new_project_path.clone(), cx);
                (new_project_path, task)
            });

            (project.worktree_id_for_entry(destination_entry, cx), rename)
        });

        if let Some(destination_worktree) = destination_worktree {
            self.expand_entry(destination_worktree, destination_entry, cx);
        }
        rename
    }

    pub(super) fn refresh_drag_cursor_style(&self, modifiers: Modifiers, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(existing_cursor) = cx.active_drag_cursor_style() {
            let new_cursor =
                if Self::is_copy_modifier_set(modifiers) { CursorStyle::DragCopy } else { CursorStyle::PointingHand };
            if existing_cursor != new_cursor {
                cx.set_active_drag_cursor_style(new_cursor, window);
            }
        }
    }

    pub(super) fn update_folded_directory_drag_target(&mut self, is_hovered: bool, target: FoldedDirectoryDragTarget) {
        if is_hovered {
            self.folded_directory_drag_target = Some(target);
        } else if self.folded_directory_drag_target == Some(target) {
            self.folded_directory_drag_target = None;
        }
    }

    pub(super) fn clear_drag_state(&mut self, cx: &mut Context<Self>) {
        let had_drag_state = self.drag_target_entry.take().is_some()
            | self.folded_directory_drag_target.take().is_some()
            | self.hover_scroll_task.take().is_some()
            | self.hover_expand_task.take().is_some()
            | self.previous_drag_position.take().is_some();
        if had_drag_state {
            cx.notify();
        }
    }

    pub(super) fn drag_onto(
        &mut self,
        selections: &DraggedSelection,
        target_entry_id: ProjectEntryId,
        is_file: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let resolved_selections = selections
            .items()
            .map(|entry| SelectedEntry { entry_id: self.resolve_entry(entry.entry_id), worktree_id: entry.worktree_id })
            .collect::<BTreeSet<SelectedEntry>>();
        let entries = self.disjoint_entries(resolved_selections, cx);

        let root_entries: Vec<ProjectEntryId> = {
            let project = self.project.read(cx);
            entries
                .iter()
                .filter(|entry| project.entry_is_worktree_root(entry.entry_id, cx))
                .map(|entry| entry.entry_id)
                .collect()
        };
        if !root_entries.is_empty() {
            for entry_id in root_entries {
                self.move_worktree_root(entry_id, target_entry_id, cx);
            }
            return;
        }

        if Self::is_copy_modifier_set(window.modifiers()) {
            let _: Option<_> = (|| {
                let project = self.project.read(cx);
                let target_worktree = project.worktree_for_entry(target_entry_id, cx)?;
                let worktree_id = target_worktree.read(cx).id();
                let target_entry = target_worktree.read(cx).entry_for_id(target_entry_id)?.clone();

                let mut copy_tasks = Vec::new();
                let mut disambiguation_range = None;
                for selection in &entries {
                    let (new_path, new_disambiguation_range) =
                        self.create_paste_path(selection, (target_worktree.clone(), &target_entry), cx)?;

                    let task = self.project.update(cx, |project, cx| {
                        project.copy_entry(selection.entry_id, (worktree_id, new_path).into(), cx)
                    });
                    copy_tasks.push(task);
                    disambiguation_range = new_disambiguation_range.or(disambiguation_range);
                }

                let item_count = copy_tasks.len();

                cx.spawn_in(window, async move |project_panel, cx| {
                    let mut last_succeed = None;
                    let mut changes = Vec::new();
                    for task in copy_tasks {
                        match task.await {
                            Ok(Some(entry)) => {
                                last_succeed = Some(entry.id);
                                changes.push(Change::Created((worktree_id, entry.path).into()));
                            }
                            Ok(None) => {}
                            Err(error) => log::error!("{error:#}"),
                        }
                    }
                    // update selection
                    if let Some(entry_id) = last_succeed
                        && let Err(error) = project_panel.update_in(cx, |project_panel, window, cx| {
                            project_panel.selection = Some(SelectedEntry { worktree_id, entry_id });
                            // if only one entry was dragged and it was disambiguated, open the rename editor
                            if item_count == 1 && disambiguation_range.is_some() {
                                project_panel.rename_impl(disambiguation_range, window, cx);
                            }

                            project_panel.undo_manager.record(changes)
                        })?
                    {
                        log::error!("{error:#}");
                    }

                    Ok::<(), Exception>(())
                })
                .detach();
                Some(())
            })();
        } else {
            let update_marks = !self.marked_entries.is_empty();
            let active_selection = selections.active_selection;

            // For folded selections, track the leaf suffix relative to the resolved
            // entry so we can refresh it after the move completes.
            let (folded_selection_info, folded_selection_entries): (
                Vec<(ProjectEntryId, RelPathBuf)>,
                HashSet<SelectedEntry>,
            ) = {
                let project = self.project.read(cx);
                let mut info = Vec::new();
                let mut folded_entries = HashSet::default();

                for selection in selections.items() {
                    let resolved_id = self.resolve_entry(selection.entry_id);
                    if resolved_id == selection.entry_id {
                        continue;
                    }
                    folded_entries.insert(*selection);
                    let Some(source_path) = project.path_for_entry(resolved_id, cx) else {
                        continue;
                    };
                    let Some(leaf_path) = project.path_for_entry(selection.entry_id, cx) else {
                        continue;
                    };
                    let Ok(suffix) = leaf_path.path.strip_prefix(source_path.path.as_ref()) else {
                        continue;
                    };
                    if suffix.as_unix_str().is_empty() {
                        continue;
                    }

                    info.push((resolved_id, suffix.to_rel_path_buf()));
                }
                (info, folded_entries)
            };

            // Capture old paths before moving so we can record undo operations.
            let old_paths: FxHashMap<ProjectEntryId, ProjectPath> = {
                let project = self.project.read(cx);
                entries
                    .iter()
                    .filter_map(|entry| {
                        let path = project.path_for_entry(entry.entry_id, cx)?;
                        Some((entry.entry_id, path))
                    })
                    .collect()
            };
            let destination_worktree_id =
                self.project.read(cx).worktree_for_entry(target_entry_id, cx).map(|wt| wt.read(cx).id());

            // Pair each move with its source entry, to refresh folded selections, and its
            // display name, to explain a failed move.
            let mut move_tasks = Vec::new();
            for entry in entries {
                if let Some((destination, task)) =
                    self.move_worktree_entry(entry.entry_id, target_entry_id, is_file, cx)
                {
                    let names = old_paths.get(&entry.entry_id).map(|from| {
                        let project = self.project.read(cx);
                        (project_path_display(project, from, cx), project_path_display(project, &destination, cx))
                    });
                    move_tasks.push((entry.entry_id, names, task));
                }
            }

            if move_tasks.is_empty() {
                return;
            }

            let workspace = self.workspace.clone();
            if folded_selection_info.is_empty() {
                cx.spawn_in(window, async move |project_panel, cx| {
                    let mut changes = Vec::new();
                    for (entry_id, names, task) in move_tasks {
                        if let Some(CreatedEntry::Included(new_entry)) = task
                            .await
                            .map_err(|err| explain_move_error(err, names.as_ref()))
                            .notify_workspace_async_err(workspace.clone(), cx)
                            && let (Some(old_path), Some(worktree_id)) =
                                (old_paths.get(&entry_id), destination_worktree_id)
                        {
                            changes.push(Change::Renamed(old_path.clone(), (worktree_id, new_entry.path).into()));
                        }
                    }
                    project_panel
                        .update(cx, |this, _| {
                            if let Err(error) = this.undo_manager.record(changes) {
                                log::error!("{error:#}");
                            }
                        })
                        .ok();
                })
                .detach();
            } else {
                cx.spawn_in(window, async move |project_panel, cx| {
                    // Await all move tasks and collect successful results
                    let mut move_results: Vec<(ProjectEntryId, Entry)> = Vec::new();
                    let mut operations = Vec::new();
                    for (entry_id, names, task) in move_tasks {
                        let Some(CreatedEntry::Included(new_entry)) = task
                            .await
                            .map_err(|err| explain_move_error(err, names.as_ref()))
                            .notify_workspace_async_err(workspace.clone(), cx)
                        else {
                            continue;
                        };
                        if let (Some(old_path), Some(worktree_id)) = (old_paths.get(&entry_id), destination_worktree_id)
                        {
                            operations.push(Change::Renamed(
                                old_path.clone(),
                                (worktree_id, Arc::clone(&new_entry.path)).into(),
                            ));
                        }
                        move_results.push((entry_id, new_entry));
                    }

                    if move_results.is_empty() {
                        return;
                    }

                    project_panel
                        .update(cx, |this, _| {
                            if let Err(error) = this.undo_manager.record(operations) {
                                log::error!("{error:#}");
                            }
                        })
                        .ok();

                    // Folded selections' leaf paths may not be indexed yet after the parent
                    // moved, so refresh them.
                    let paths_to_refresh: Vec<(Entity<Worktree>, Arc<RelPath>)> = project_panel
                        .update(cx, |project_panel, cx| {
                            let project = project_panel.project.read(cx);
                            folded_selection_info
                                .iter()
                                .filter_map(|(resolved_id, suffix)| {
                                    let (_, new_entry) = move_results.iter().find(|(id, _)| id == resolved_id)?;
                                    let worktree = project.worktree_for_entry(new_entry.id, cx)?;
                                    let leaf_path = new_entry.path.join(suffix);
                                    Some((worktree, leaf_path.into()))
                                })
                                .collect()
                        })
                        .ok()
                        .unwrap_or_default();

                    let refresh_tasks: Vec<_> = paths_to_refresh
                        .into_iter()
                        .map(|(worktree, leaf_path)| {
                            worktree.update(cx, |worktree, cx| worktree.refresh_entry(leaf_path, None, cx))
                        })
                        .collect();

                    for task in refresh_tasks {
                        if let Err(error) = task.await {
                            log::error!("{error:#}");
                        }
                    }

                    if update_marks && !folded_selection_entries.is_empty() {
                        project_panel
                            .update(cx, |project_panel, cx| {
                                project_panel.marked_entries.retain(|entry| {
                                    !folded_selection_entries.contains(entry) || *entry == active_selection
                                });
                                cx.notify();
                            })
                            .ok();
                    }
                })
                .detach();
            }
        }
    }
}
