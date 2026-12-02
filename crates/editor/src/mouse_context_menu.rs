use std::fmt;
use std::fmt::Debug;
use std::fmt::Formatter;
use std::ops::Range;

use actions::editor::RevealInFileManager;
use gpui::Context;
use gpui::DismissEvent;
use gpui::Entity;
use gpui::FluentBuilder as _;
use gpui::Focusable as _;
use gpui::Pixels;
use gpui::Point;
use gpui::Subscription;
use gpui::Window;
use ui::utils;
use workspace::OpenInTerminal;
use workspace::preview::OpenPreview;

use crate::Copy;
use crate::Cut;
use crate::DisplayPoint;
use crate::DisplaySnapshot;
use crate::Editor;
use crate::ExpandMacroRecursively;
use crate::FindAllReferences;
use crate::GoToDefinition;
use crate::GoToImplementation;
use crate::GoToRelatedTests;
use crate::GoToTypeDefinition;
use crate::Paste;
use crate::Rename;
use crate::SelectMode;
use crate::SelectionEffects;
use crate::SelectionExt as _;
use crate::ToDisplayPoint as _;
use crate::ToggleCodeActions;
use crate::actions::Format;
use crate::actions::FormatSelections;
use crate::actions::ViewHir;
use crate::actions::ViewMemoryLayout;
use crate::actions::ViewMir;
use crate::rust_analyzer_ext;
use crate::selections_collection::SelectionsCollection;

#[derive(Debug)]
pub(crate) enum MenuPosition {
    /// When the editor is scrolled, the context menu stays on the exact
    /// same position on the screen, never disappearing.
    PinnedToScreen(Point<Pixels>),
    /// When the editor is scrolled, the context menu follows the position it is associated with.
    /// Disappears when the position is no longer visible.
    PinnedToEditor { source: multi_buffer::Anchor, offset: Point<Pixels> },
}

pub(crate) struct MouseContextMenu {
    pub(crate) position: MenuPosition,
    pub(crate) context_menu: Entity<ui::ContextMenu>,
    _dismiss_subscription: Subscription,
    _cursor_move_subscription: Subscription,
}

impl Debug for MouseContextMenu {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("MouseContextMenu")
            .field("position", &self.position)
            .field("context_menu", &self.context_menu)
            .finish()
    }
}

impl MouseContextMenu {
    pub(crate) fn pinned_to_editor(
        editor: &mut Editor,
        source: multi_buffer::Anchor,
        position: Point<Pixels>,
        context_menu: Entity<ui::ContextMenu>,
        window: &mut Window,
        cx: &mut Context<Editor>,
    ) -> Option<Self> {
        let editor_snapshot = editor.snapshot(window, cx);
        let content_origin = editor.last_bounds?.origin + Point { x: editor.gutter_dimensions.width, y: Pixels::ZERO };
        let source_position = editor.pixel_point(source, &editor_snapshot, window, cx)?;
        let menu_position =
            MenuPosition::PinnedToEditor { source, offset: position - (source_position + content_origin) };
        Some(MouseContextMenu::new(editor, menu_position, context_menu, window, cx))
    }

    pub(crate) fn new(
        editor: &Editor,
        position: MenuPosition,
        context_menu: Entity<ui::ContextMenu>,
        window: &mut Window,
        cx: &mut Context<Editor>,
    ) -> Self {
        let context_menu_focus = context_menu.focus_handle(cx);

        // Since `ContextMenu` is rendered in a deferred fashion its focus
        // handle is not linked to the Editor's until after the deferred draw
        // callback runs.
        // We need to wait for that to happen before focusing it, so that
        // calling `contains_focused` on the editor's focus handle returns
        // `true` when the `ContextMenu` is focused.
        let focus_handle = context_menu_focus.clone();
        cx.on_next_frame(window, move |_, window, cx| {
            cx.on_next_frame(window, move |_, window, cx| {
                window.focus(&focus_handle, cx);
            });
        });

        let _dismiss_subscription = cx.subscribe_in(&context_menu, window, {
            let context_menu_focus = context_menu_focus.clone();
            move |editor, _, _event: &DismissEvent, window, cx| {
                editor.mouse_context_menu.take();
                if context_menu_focus.contains_focused(window, cx) {
                    window.focus(&editor.focus_handle(cx), cx);
                }
            }
        });

        let selection_init = *editor.selections.newest_anchor();

        let _cursor_move_subscription =
            cx.subscribe_in(&cx.entity(), window, move |editor, _, event: &crate::EditorEvent, window, cx| {
                let crate::EditorEvent::SelectionsChanged { local: true } = event else {
                    return;
                };
                let display_snapshot = &editor.display_snapshot(cx);
                let selection_init_range = selection_init.display_range(display_snapshot);
                let selection_now_range = editor.selections.newest_anchor().display_range(display_snapshot);
                if selection_now_range == selection_init_range {
                    return;
                }
                editor.mouse_context_menu.take();
                if context_menu_focus.contains_focused(window, cx) {
                    window.focus(&editor.focus_handle(cx), cx);
                }
            });

        Self { position, context_menu, _dismiss_subscription, _cursor_move_subscription }
    }
}

fn display_ranges<'a>(
    display_map: &'a DisplaySnapshot,
    selections: &'a SelectionsCollection,
) -> impl Iterator<Item = Range<DisplayPoint>> + 'a {
    let pending = selections.pending_anchor();
    selections
        .disjoint_anchors()
        .iter()
        .chain(pending)
        .map(move |s| s.start.to_display_point(display_map)..s.end.to_display_point(display_map))
}

pub(crate) fn deploy_context_menu(
    editor: &mut Editor,
    position: Option<Point<Pixels>>,
    point: DisplayPoint,
    window: &mut Window,
    cx: &mut Context<Editor>,
) {
    if !editor.is_focused(window) {
        window.focus(&editor.focus_handle(cx), cx);
    }

    let display_map = editor.display_snapshot(cx);
    let source_anchor = display_map.display_point_to_anchor(point, sum_tree::Bias::Right);
    let context_menu = if let Some(custom) = editor.custom_context_menu.take() {
        let menu = custom(editor, point, window, cx);
        editor.custom_context_menu = Some(custom);
        let Some(menu) = menu else {
            return;
        };
        menu
    } else {
        // Don't show context menu for inline editors (only applies to default menu)
        if !editor.mode().is_full() {
            return;
        }

        // Don't show the context menu if there isn't a project associated with this editor
        let Some(project) = editor.project.clone() else {
            return;
        };

        let snapshot = editor.snapshot(window, cx);
        let display_map = editor.display_snapshot(cx);
        let buffer = snapshot.buffer_snapshot();
        let anchor = buffer.anchor_before(point.to_point(&display_map));
        if !display_ranges(&display_map, &editor.selections).any(|r| r.contains(&point)) {
            // Move the cursor to the clicked location so that dispatched actions make sense
            editor.change_selections(SelectionEffects::no_scroll(), window, cx, |s| {
                s.clear_disjoint();
                s.set_pending_anchor_range(anchor..anchor, SelectMode::Character);
            });
        }

        let focus = window.focused(cx);
        let has_reveal_target = editor.target_file(cx).is_some();
        let has_git_repo = buffer.anchor_to_buffer_anchor(anchor).is_some_and(|(buffer_anchor, _)| {
            project
                .read(cx)
                .git_store()
                .read(cx)
                .repository_and_path_for_buffer_id(buffer_anchor.buffer_id, cx)
                .is_some()
        });

        let can_edit = !editor.read_only(cx);
        let format_selections = can_edit && editor.can_format_selections(cx);

        let is_rust = buffer.language_at(anchor).is_some_and(|language| rust_analyzer_ext::is_rust_language(&language));

        let can_preview = window.is_action_available(&OpenPreview, cx);

        ui::ContextMenu::build(window, cx, |menu, _window, _cx| {
            let builder = menu
                .on_blur_subscription(Subscription::new(|| {}))
                .action("Go to Definition", Box::new(GoToDefinition::default()))
                .action("Go to Type Definition", Box::new(GoToTypeDefinition::default()))
                .action("Go to Implementation", Box::new(GoToImplementation::default()))
                .action("Find All References", Box::new(FindAllReferences::default()))
                .when(is_rust, |builder| {
                    builder
                        .separator()
                        .action("Go to Related Tests", Box::new(GoToRelatedTests))
                        .action("Expand Macro", Box::new(ExpandMacroRecursively))
                        .action("View Memory Layout", Box::new(ViewMemoryLayout))
                        .action("View HIR", Box::new(ViewHir))
                        .action("View MIR", Box::new(ViewMir))
                })
                .separator()
                .action_disabled_when(!can_edit, "Rename Symbol", Box::new(Rename))
                .action_disabled_when(!can_edit, "Format Buffer", Box::new(Format))
                .when(format_selections, |cx| {
                    cx.action_disabled_when(!can_edit, "Format Selections", Box::new(FormatSelections))
                })
                .action_disabled_when(
                    !can_edit,
                    "Show Code Actions",
                    Box::new(ToggleCodeActions { deployed_from: None, quick_launch: false }),
                )
                .separator()
                .action_disabled_when(!can_edit, "Cut", Box::new(Cut))
                .action("Copy", Box::new(Copy))
                .action_disabled_when(!can_edit, "Paste", Box::new(Paste))
                .separator()
                .action_disabled_when(
                    !has_reveal_target,
                    utils::reveal_in_file_manager_label(),
                    Box::new(RevealInFileManager),
                )
                .when(can_preview, |builder| builder.action("Open Preview", Box::new(OpenPreview)))
                .action_disabled_when(!has_reveal_target, "Open in Terminal", Box::new(OpenInTerminal))
                .action_disabled_when(!has_git_repo, "Open File History", Box::new(git::FileHistory));
            match focus {
                Some(focus) => builder.context(focus),
                None => builder,
            }
        })
    };

    editor.mouse_context_menu = if let Some(position) = position {
        MouseContextMenu::pinned_to_editor(editor, source_anchor, position, context_menu, window, cx)
    } else {
        let character_size = editor.character_dimensions(window, cx);
        let menu_position = MenuPosition::PinnedToEditor {
            source: source_anchor,
            offset: gpui::point(character_size.em_width, character_size.line_height),
        };
        Some(MouseContextMenu::new(editor, menu_position, context_menu, window, cx))
    };
    cx.notify();
}
