use actions::editor::CodeActionSource;
use actions::editor::ConfirmCodeAction;
use actions::editor::ToggleCodeActions;
use exception::Exception;
use exception::exception;
use gpui::FluentBuilder as _;
use gpui::IntoElement as _;
use ui::ButtonCommon as _;
use ui::Clickable as _;
use ui::Toggleable as _;

use super::ActionFetchReady;
use super::AnyElement;
use super::App;
use super::AppContext as _;
use super::AvailableCodeAction;
use super::Buffer;
use super::BufferId;
use super::BufferRow;
use super::CODE_ACTIONS_DEBOUNCE_TIMEOUT;
use super::ClickEvent;
use super::CodeAction;
use super::CodeActionContents;
use super::CodeActionsForSelection;
use super::CodeActionsItem;
use super::CodeActionsMenu;
use super::CodeContextMenu;
use super::Context;
use super::DisplayPoint;
use super::DisplayRow;
use super::Editor;
use super::Entity;
use super::Focusable as _;
use super::FutureExt as _;
use super::IconButton;
use super::Location;
use super::MultiBufferRow;
use super::OffsetRangeExt as _;
use super::Point;
use super::Project;
use super::ProjectTransaction;
use super::Range;
use super::Rc;
use super::ResolvedTasks;
use super::RunnableTaskStatus;
use super::Task;
use super::Tooltip;
use super::UniformListScrollHandle;
use super::Window;
use super::future;
use crate::CodeActionProvider;
use crate::hover_popover;

/// rust-analyzer's "Remove all unused imports" assist, recognised by the assist id in its resolve data.
fn is_remove_unused_imports(action: &CodeAction) -> bool {
    let project::LspAction::Action(action) = &action.lsp_action else {
        return false;
    };
    action
        .data
        .as_ref()
        .and_then(|data| data.get("id")?.as_str())
        .is_some_and(|id| id.starts_with("remove_unused_imports:"))
}

impl Editor {
    /// May show LSP code actions, code lens commands and runnables; closes the previously toggled menu.
    pub(crate) fn toggle_code_actions(
        &mut self,
        action: &ToggleCodeActions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let quick_launch = action.quick_launch;
        let mut context_menu = self.context_menu.borrow_mut();
        if let Some(CodeContextMenu::CodeActions(code_actions)) = context_menu.as_ref() {
            let toggle_off = code_actions.deployed_from == action.deployed_from;
            *context_menu = None;
            cx.notify();
            if toggle_off {
                return;
            }
        }
        drop(context_menu);
        let snapshot = self.snapshot(cx);
        let deployed_from = action.deployed_from.clone();
        let action = action.clone();
        self.completion_tasks.clear();

        let multibuffer_point = match &action.deployed_from {
            Some(CodeActionSource::Indicator(row) | CodeActionSource::RunMenu(row)) => {
                DisplayPoint::new(DisplayRow(*row), 0).to_point(&snapshot)
            }
            _ => self.selections.newest::<Point>(&snapshot.display_snapshot).head(),
        };
        let Some((buffer, buffer_row)) = snapshot
            .buffer_snapshot()
            .buffer_line_for_row(MultiBufferRow(multibuffer_point.row))
            .and_then(|(buffer_snapshot, range)| {
                self.buffer().read(cx).buffer(buffer_snapshot.buffer_id()).map(|buffer| (buffer, range.start.row))
            })
        else {
            return;
        };
        let buffer_id = buffer.read(cx).buffer_id();
        let runnable_task = match (&deployed_from, self.runnables.runnables((buffer_id, buffer_row)), &self.project) {
            (Some(CodeActionSource::Indicator(_)), _, _) | (_, None, _) | (_, _, None) => Task::ready(None),
            (_, Some(tasks), Some(project)) => {
                let spawns = Self::runnable_tasks(project, &buffer, tasks, cx);
                let position =
                    snapshot.buffer_snapshot().anchor_before(Point::new(multibuffer_point.row, tasks.column));
                cx.background_spawn(async move { Some(ResolvedTasks { tasks: spawns.await, position }) })
            }
        };

        let toggle_task = cx.spawn_in(window, async move |editor, cx| {
            let resolved_tasks = runnable_task.await;

            let code_actions = if let Some(CodeActionSource::RunMenu(_)) = &deployed_from {
                None
            } else {
                editor.update(cx, |editor, _cx| match &editor.code_actions_for_selection {
                    CodeActionsForSelection::None => None,
                    CodeActionsForSelection::Fetching(task) => Some(task.clone()),
                    CodeActionsForSelection::Ready(action_fetch_ready) => {
                        Some(Task::ready(Some(action_fetch_ready.clone())).shared())
                    }
                })?
            };
            let code_actions = match code_actions {
                Some(code_actions) => code_actions
                    .await
                    .filter(|ActionFetchReady { location, .. }| {
                        let snapshot = location.buffer.read_with(cx, |buffer, _| buffer.snapshot());
                        let point_range = location.range.to_point(&snapshot);
                        (point_range.start.row..=point_range.end.row).contains(&buffer_row)
                    })
                    .map(|ActionFetchReady { actions, .. }| actions),
                None => None,
            };

            editor.update_in(cx, |editor, window, cx| {
                let spawn_straight_away = quick_launch
                    && resolved_tasks.as_ref().is_some_and(|tasks| tasks.tasks.len() == 1)
                    && code_actions.as_ref().is_none_or(|actions| actions.is_empty());

                hover_popover::hide_hover(editor, cx);
                let actions = CodeActionContents::new(resolved_tasks, code_actions);

                // Don't show the menu if there are no actions available
                if actions.is_empty() {
                    cx.notify();
                    return Task::ready(Ok(()));
                }

                *editor.context_menu.borrow_mut() = Some(CodeContextMenu::CodeActions(CodeActionsMenu {
                    buffer,
                    actions,
                    selected_item: Default::default(),
                    scroll_handle: UniformListScrollHandle::default(),
                    deployed_from,
                }));
                cx.notify();
                if spawn_straight_away
                    && let Some(task) = editor.confirm_code_action(&ConfirmCodeAction { item_ix: Some(0) }, window, cx)
                {
                    return task;
                }

                Task::ready(Ok(()))
            })
        });
        self.runnables_for_selection_toggle = cx.background_spawn(async move {
            match toggle_task.await {
                Ok(code_action_spawn) => match code_action_spawn.await {
                    Ok(()) => {}
                    Err(e) => log::error!("failed to spawn a toggled code action: {e:#}"),
                },
                Err(e) => log::error!("failed to toggle code actions: {e:#}"),
            }
        });
    }

    pub(crate) fn confirm_code_action(
        &mut self,
        action: &ConfirmCodeAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Task<Result<(), Exception>>> {
        if self.read_only(cx) {
            return None;
        }

        let CodeContextMenu::CodeActions(actions_menu) = self.hide_context_menu(cx)? else {
            return None;
        };

        let action_ix = action.item_ix.unwrap_or(actions_menu.selected_item);
        let action = actions_menu.actions.get(action_ix)?;
        let title = action.label();
        let runnable_task_key = self.runnable_task_key_for_source(actions_menu.deployed_from.as_ref(), cx);
        let buffer = actions_menu.buffer;
        // Editors outside a workspace (e.g. the commit message) can still apply
        // in-buffer actions such as spell check suggestions.
        let workspace = self.workspace();

        match action {
            CodeActionsItem::Task(task) => {
                let workspace = workspace?;
                if let Some((buffer_id, buffer_row)) = runnable_task_key {
                    self.set_runnable_task_status(buffer_id, buffer_row, RunnableTaskStatus::Running, cx);
                }
                let editor = cx.weak_entity();
                workspace.update(cx, |workspace, cx| {
                    if let Some((buffer_id, buffer_row)) = runnable_task_key {
                        workspace.schedule_task_with_completion(
                            task,
                            move |result, cx| {
                                editor
                                    .update(cx, |editor, cx| {
                                        editor.set_runnable_task_status(
                                            buffer_id,
                                            buffer_row,
                                            RunnableTaskStatus::from(result),
                                            cx,
                                        );
                                    })
                                    .ok();
                            },
                            window,
                            cx,
                        );
                    } else {
                        workspace.schedule_task(task, window, cx);
                    }

                    Some(Task::ready(Ok(())))
                })
            }
            CodeActionsItem::CodeAction { action, provider } => {
                // rust-analyzer only cleans the imports inside the requested range, so ask again for the whole file.
                let whole_file = is_remove_unused_imports(&action).then(|| {
                    let range = text::Anchor::min_max_range_for_buffer(buffer.read(cx).buffer_id());
                    provider.code_actions(&buffer, range, window, cx)
                });
                let workspace = workspace.map(|workspace| workspace.downgrade());
                Some(cx.spawn_in(window, async move |editor, cx| {
                    let action = match whole_file {
                        Some(actions) => match actions.await {
                            Ok(actions) => actions.into_iter().find(is_remove_unused_imports).unwrap_or(action),
                            Err(error) => {
                                log::error!("{error:#}");
                                action
                            }
                        },
                        None => action,
                    };
                    let project_transaction = editor
                        .update_in(cx, |_, window, cx| provider.apply_code_action(buffer, action, true, window, cx))?
                        .await?;
                    let Some(workspace) = workspace else {
                        return Ok(());
                    };
                    Self::open_project_transaction(&editor, workspace, project_transaction, title, cx)
                }))
            }
        }
    }

    fn runnable_task_key_for_source(
        &self,
        source: Option<&CodeActionSource>,
        cx: &mut Context<Self>,
    ) -> Option<(BufferId, BufferRow)> {
        let display_row = match source {
            Some(CodeActionSource::RunMenu(row)) => DisplayRow(*row),
            _ => return None,
        };
        let snapshot = self.snapshot(cx);
        let multibuffer_row = MultiBufferRow(DisplayPoint::new(display_row, 0).to_point(&snapshot).row);
        let (buffer_snapshot, range) = snapshot.buffer_snapshot().buffer_line_for_row(multibuffer_row)?;
        Some((buffer_snapshot.buffer_id(), range.start.row))
    }

    pub(crate) fn has_available_code_actions_for_selection(&self) -> bool {
        if let CodeActionsForSelection::Ready(ready) = &self.code_actions_for_selection {
            !ready.actions.is_empty()
        } else {
            false
        }
    }

    pub(super) fn render_inline_code_actions(
        &self,
        icon_size: ui::IconSize,
        display_row: DisplayRow,
        is_active: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let show_tooltip = !self.context_menu_visible();
        IconButton::new("inline_code_actions", icons::BOLT_FILLED)
            .icon_size(icon_size)
            .shape(ui::IconButtonShape::Square)
            .icon_color(ui::Color::Hidden)
            .toggle_state(is_active)
            .when(show_tooltip, |this| {
                this.tooltip({
                    let focus_handle = self.focus_handle.clone();
                    move |_window, cx| {
                        Tooltip::for_action_in(
                            "Toggle Code Actions",
                            &ToggleCodeActions { deployed_from: None, quick_launch: false },
                            &focus_handle,
                            cx,
                        )
                    }
                })
            })
            .on_click(cx.listener(move |editor, _: &ClickEvent, window, cx| {
                window.focus(&editor.focus_handle(cx), cx);
                editor.toggle_code_actions(
                    &ToggleCodeActions {
                        deployed_from: Some(CodeActionSource::Indicator(display_row.0)),
                        quick_launch: false,
                    },
                    window,
                    cx,
                );
            }))
            .into_any_element()
    }

    pub(super) fn refresh_code_actions_for_selection(&mut self, window: &Window, cx: &Context<Self>) {
        self.code_actions_for_selection = CodeActionsForSelection::Fetching(
            cx.spawn_in(window, async move |editor, cx| {
                cx.background_executor().timer(CODE_ACTIONS_DEBOUNCE_TIMEOUT).await;

                let (start_buffer, start, _, end, _newest_selection) = editor
                    .update(cx, |editor, cx| {
                        let newest_selection = *editor.selections.newest_anchor();
                        if newest_selection.head().diff_base_anchor().is_some() {
                            return None;
                        }
                        let display_snapshot = editor.display_snapshot(cx);
                        let newest_selection_adjusted = editor.selections.newest_adjusted(&display_snapshot);
                        let buffer = editor.buffer.read(cx);

                        let (start_buffer, start) =
                            buffer.text_anchor_for_position(newest_selection_adjusted.start, cx)?;
                        let (end_buffer, end) = buffer.text_anchor_for_position(newest_selection_adjusted.end, cx)?;

                        Some((start_buffer, start, end_buffer, end, newest_selection))
                    })
                    .ok()
                    .flatten()
                    .filter(|(start_buffer, _, end_buffer, _, _)| start_buffer == end_buffer)?;

                let (providers, tasks) = editor
                    .update_in(cx, |editor, window, cx| {
                        let providers = editor.code_action_providers.clone();
                        let tasks = editor
                            .code_action_providers
                            .iter()
                            .map(|provider| provider.code_actions(&start_buffer, start..end, window, cx))
                            .collect::<Vec<_>>();
                        (providers, tasks)
                    })
                    .ok()?;

                let mut actions = Vec::new();
                for (provider, provider_actions) in providers.into_iter().zip(future::join_all(tasks).await) {
                    match provider_actions {
                        Ok(provider_actions) => {
                            actions.extend(
                                provider_actions
                                    .into_iter()
                                    .map(|action| AvailableCodeAction { action, provider: Rc::clone(&provider) }),
                            );
                        }
                        Err(error) => log::error!("{error:#}"),
                    }
                }

                editor
                    .update(cx, |editor, cx| {
                        let new_actions = if actions.is_empty() {
                            editor.code_actions_for_selection = CodeActionsForSelection::None;
                            None
                        } else {
                            let new_actions = ActionFetchReady {
                                location: Location { buffer: start_buffer, range: start..end },
                                actions: Rc::from(actions),
                            };
                            editor.code_actions_for_selection = CodeActionsForSelection::Ready(new_actions.clone());
                            Some(new_actions)
                        };
                        cx.notify();
                        new_actions
                    })
                    .ok()
                    .flatten()
            })
            .shared(),
        );
    }
}

impl CodeActionProvider for Entity<Project> {
    fn code_actions(
        &self,
        buffer: &Entity<Buffer>,
        range: Range<text::Anchor>,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<CodeAction>, Exception>> {
        self.update(cx, |project, cx| {
            let code_actions = project.code_actions(buffer, range, None, cx);
            cx.background_spawn(async move {
                let code_actions = code_actions
                    .await
                    .map_err(|error| exception!(source = error, "code action fetch"))?
                    .unwrap_or_default();
                Ok(code_actions)
            })
        })
    }

    fn apply_code_action(
        &self,
        buffer_handle: Entity<Buffer>,
        action: CodeAction,
        push_to_history: bool,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<ProjectTransaction, Exception>> {
        self.update(cx, |project, cx| project.apply_code_action(buffer_handle, action, push_to_history, cx))
    }
}

#[cfg(test)]
mod tests {
    use lsp::LanguageServerId;
    use project::CodeAction;
    use project::LspAction;

    use super::is_remove_unused_imports;

    #[test]
    fn remove_unused_imports_is_matched_by_assist_id() {
        let action = |lsp_action| CodeAction {
            server_id: LanguageServerId(0),
            range: text::Anchor::min_min_range_for_buffer(text::BufferId::new(1).unwrap()),
            lsp_action,
            resolved: false,
        };
        let assist = |data| {
            action(LspAction::Action(Box::new(lsp_types::CodeAction {
                title: "Remove all unused imports".to_owned(),
                data,
                ..lsp_types::CodeAction::default()
            })))
        };

        assert!(is_remove_unused_imports(&assist(Some(
            serde_json::json!({ "id": "remove_unused_imports:QuickFix:3:" })
        ))));
        assert!(!is_remove_unused_imports(&assist(Some(
            serde_json::json!({ "id": "merge_imports:RefactorRewrite:4:" })
        ))));
        assert!(!is_remove_unused_imports(&assist(Some(serde_json::json!({ "id": 1 })))));
        // The rustc quick fix has the same title but no assist id.
        assert!(!is_remove_unused_imports(&assist(None)));
        assert!(!is_remove_unused_imports(&action(LspAction::Command(lsp_types::Command::default()))));
    }
}
