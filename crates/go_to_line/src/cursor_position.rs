use std::fmt::Write as _;
use std::num::NonZeroU32;
use std::time::Duration;

use editor::Editor;
use editor::EditorEvent;
use editor::actions::ToggleGoToLine;
use gpui::Context;
use gpui::Entity;
use gpui::FluentBuilder as _;
use gpui::FocusHandle;
use gpui::Focusable as _;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::Render;
use gpui::Subscription;
use gpui::Task;
use gpui::WeakEntity;
use gpui::Window;
use gpui::div;
use multi_buffer::MBTextSummary;
use multi_buffer::MultiBufferSnapshot;
use rope::Point;
use text::Selection;
use ui::Button;
use ui::ButtonCommon as _;
use ui::Clickable as _;
use ui::LabelSize;
use ui::Tooltip;
use util::paths::FILE_ROW_COLUMN_DELIMITER;
use workspace::StatusItemView;
use workspace::Workspace;
use workspace::item::ItemHandle;
use workspace::status_item_color;

#[derive(Copy, Clone, Debug, Default, PartialOrd, PartialEq)]
struct SelectionStats {
    lines: usize,
    characters: usize,
    selections: usize,
}

pub struct CursorPosition {
    position: Option<UserCaretPosition>,
    selected_count: SelectionStats,
    context: Option<FocusHandle>,
    workspace: WeakEntity<Workspace>,
    update_position: Task<()>,
    observe_active_editor: Option<Subscription>,
}

/// 1-based: a character of 1 means before the first character, as in other editors.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct UserCaretPosition {
    pub(crate) line: NonZeroU32,
    pub(crate) character: NonZeroU32,
}

impl UserCaretPosition {
    pub(crate) fn at_selection_end(selection: &Selection<Point>, snapshot: &MultiBufferSnapshot) -> Self {
        let selection_end = selection.head();
        let (line, character) = if let Some((buffer_snapshot, point)) = snapshot.point_to_buffer_point(selection_end) {
            let line_start = Point::new(point.row, 0);

            let chars_to_last_position =
                buffer_snapshot.text_summary_for_range::<rope::TextSummary, _>(line_start..point).chars as u32;
            (line_start.row, chars_to_last_position)
        } else {
            let line_start = Point::new(selection_end.row, 0);

            let chars_to_last_position =
                snapshot.text_summary_for_range::<MBTextSummary, _>(line_start..selection_end).chars as u32;
            (selection_end.row, chars_to_last_position)
        };

        Self {
            line: NonZeroU32::new(line + 1).expect("added 1"),
            character: NonZeroU32::new(character + 1).expect("added 1"),
        }
    }
}

impl CursorPosition {
    pub fn new(workspace: &Workspace) -> Self {
        Self {
            position: None,
            context: None,
            selected_count: SelectionStats::default(),
            workspace: workspace.weak_handle(),
            update_position: Task::ready(()),
            observe_active_editor: None,
        }
    }

    fn update_position(
        &mut self,
        editor: &Entity<Editor>,
        debounce: Option<Duration>,
        window: &Window,
        cx: &Context<Self>,
    ) {
        let editor = editor.downgrade();
        self.update_position = cx.spawn_in(window, async move |cursor_position, cx| {
            let is_singleton =
                editor.update(cx, |editor, cx| editor.buffer().read(cx).is_singleton()).ok().unwrap_or(true);

            if !is_singleton && let Some(debounce) = debounce {
                cx.background_executor().timer(debounce).await;
            }

            editor
                .update(cx, |editor, cx| {
                    cursor_position.update(cx, |cursor_position, cx| {
                        cursor_position.selected_count = SelectionStats::default();
                        cursor_position.selected_count.selections = editor.selections.count();
                        match editor.mode() {
                            editor::EditorMode::AutoHeight { .. }
                            | editor::EditorMode::SingleLine
                            | editor::EditorMode::Minimap { .. } => {
                                cursor_position.position = None;
                                cursor_position.context = None;
                            }
                            editor::EditorMode::Full { .. } => {
                                let mut last_selection = None::<Selection<Point>>;
                                let snapshot = editor.display_snapshot(cx);
                                if snapshot.buffer_snapshot().excerpts().count() > 0 {
                                    for selection in editor.selections.all_adjusted(&snapshot) {
                                        let selection_summary = snapshot
                                            .buffer_snapshot()
                                            .text_summary_for_range::<MBTextSummary, _>(selection.start..selection.end);
                                        cursor_position.selected_count.characters += selection_summary.chars;
                                        if selection.end != selection.start {
                                            cursor_position.selected_count.lines +=
                                                (selection.end.row - selection.start.row) as usize;
                                            if selection.end.column != 0 {
                                                cursor_position.selected_count.lines += 1;
                                            }
                                        }
                                        if last_selection
                                            .as_ref()
                                            .is_none_or(|last_selection| selection.id > last_selection.id)
                                        {
                                            last_selection = Some(selection);
                                        }
                                    }
                                }
                                cursor_position.position = last_selection
                                    .map(|s| UserCaretPosition::at_selection_end(&s, snapshot.buffer_snapshot()));
                                cursor_position.context = Some(editor.focus_handle(cx));
                            }
                        }

                        cx.notify();
                    })
                })
                .ok()
                .transpose()
                .ok()
                .flatten();
        });
    }
}

impl Render for CursorPosition {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().when_some(self.position, |el, position| {
            let mut text = format!("{}{FILE_ROW_COLUMN_DELIMITER}{}", position.line, position.character);
            write_selection_stats(self.selected_count, &mut text);

            let context = self.context.clone();
            let open = self
                .workspace
                .upgrade()
                .is_some_and(|workspace| workspace.read(cx).active_modal::<crate::GoToLine>(cx).is_some());

            el.child(
                Button::new("go-to-line-column", text)
                    .label_size(LabelSize::Small)
                    .color(status_item_color(open))
                    .tab_index(0_isize)
                    .on_click(cx.listener(|this, _, window, cx| {
                        if let Some(workspace) = this.workspace.upgrade() {
                            workspace.update(cx, |workspace, cx| {
                                if let Some(editor) =
                                    workspace.active_item(cx).and_then(|item| item.act_as::<Editor>(cx))
                                    && let Some(buffer) = editor.read(cx).active_buffer(cx)
                                {
                                    workspace.toggle_modal(window, cx, |window, cx| {
                                        crate::GoToLine::new(editor, buffer, window, cx)
                                    });
                                }
                            });
                        }
                    }))
                    .tooltip(move |_window, cx| match context.as_ref() {
                        Some(context) => Tooltip::for_action_in("Go to Line/Column", &ToggleGoToLine, context, cx),
                        None => Tooltip::for_action("Go to Line/Column", &ToggleGoToLine, cx),
                    }),
            )
        })
    }
}

const UPDATE_DEBOUNCE: Duration = Duration::from_millis(50);

impl StatusItemView for CursorPosition {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(editor) = active_pane_item.and_then(|item| item.act_as::<Editor>(cx)) {
            self.observe_active_editor =
                Some(cx.subscribe_in(&editor, window, |cursor_position, editor, event, window, cx| {
                    if let EditorEvent::SelectionsChanged { .. } = event {
                        Self::update_position(cursor_position, editor, Some(UPDATE_DEBOUNCE), window, cx);
                    }
                }));
            self.update_position(&editor, None, window, cx);
        } else {
            self.position = None;
            self.observe_active_editor = None;
        }

        cx.notify();
    }
}

fn write_selection_stats(stats: SelectionStats, text: &mut String) {
    if stats <= (SelectionStats { selections: 1, ..Default::default() }) {
        // Do not write out anything if we have just one empty selection.
        return;
    }
    let SelectionStats { lines, characters, selections } = stats;
    let lines = (lines > 1).then_some((lines, "line"));
    let selections = (selections > 1).then_some((selections, "selection"));
    let characters = (characters > 0).then_some((characters, "character"));
    if (None, None, None) == (characters, selections, lines) {
        // Nothing to display.
        return;
    }
    write!(text, " (").expect("writing to a String can't fail");
    let mut wrote_once = false;
    for (count, name) in [selections, lines, characters].into_iter().flatten() {
        if wrote_once {
            write!(text, ", ").expect("writing to a String can't fail");
        }
        let plural_suffix = if count > 1 { "s" } else { "" };
        write!(text, "{count} {name}{plural_suffix}").expect("writing to a String can't fail");
        wrote_once = true;
    }
    text.push(')');
}

#[cfg(test)]
mod tests {
    use super::SelectionStats;
    use super::write_selection_stats;

    fn written(stats: SelectionStats) -> String {
        let mut text = String::new();
        write_selection_stats(stats, &mut text);
        text
    }

    #[test]
    fn write_selection_stats_formats_counts() {
        assert_eq!(written(SelectionStats { lines: 0, characters: 0, selections: 1 }), "");
        assert_eq!(written(SelectionStats { lines: 1, characters: 1, selections: 1 }), " (1 character)");
        assert_eq!(written(SelectionStats { lines: 3, characters: 12, selections: 1 }), " (3 lines, 12 characters)");
        assert_eq!(
            written(SelectionStats { lines: 2, characters: 5, selections: 2 }),
            " (2 selections, 2 lines, 5 characters)"
        );
    }
}
